//! Autofix: remove flagged imports and declarations, strip trailing
//! whitespace, collapse blank runs, ensure trailing newline.
//!
//! Safety invariants:
//! 1. Declaration deletion is driven exclusively by the vetted
//!    diagnostic list (the exact diagnostics shown to the user).
//! 2. All edits are computed against the ORIGINAL source coordinates
//!    and applied in a single left-to-right pass; overlapping edits are
//!    detected and resolved (longest/earliest wins) so no edit can
//!    corrupt another's offsets.

use crate::ast::{collect_declarations, name_of, parse, Declaration};
use crate::lint::Diagnostic;
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

/// Apply fixes for the given diagnostics to the source text.
pub fn apply_fixes(path: &str, source: &str, diags: &[Diagnostic]) -> String {
    let mut edits: Vec<(usize, usize, String)> = Vec::new();

    for d in diags {
        if !d.fixable || d.file != path {
            continue;
        }
        match d.code.as_str() {
            "W291" | "W293" => {
                if let Some((start, end)) = line_range(source, d.line) {
                    // line_range's end includes a CRLF's '\r'. Trim
                    // spaces/tabs BEFORE the '\r' (a trim_end over the
                    // raw slice stops at '\r' and makes the edit a
                    // no-op), splice out just the spaces, and keep the
                    // '\r' so the line's CR terminator survives.
                    let line = &source[start..end];
                    let no_cr = line.strip_suffix('\r').unwrap_or(line);
                    let content_end = no_cr.trim_end_matches([' ', '\t']).len();
                    if content_end < no_cr.len() {
                        edits.push((start + content_end, start + no_cr.len(), String::new()));
                    }
                }
            }
            "W292" => {
                // The file may have been emptied by decl removal (W292
                // is computed against the current text); an empty file
                // needs no trailing newline.
                if !source.trim().is_empty() {
                    edits.push((source.len(), source.len(), "\n".into()));
                }
            }
            "F401" => {
                if let Some((start, end)) = line_range(source, d.line) {
                    let line_text = &source[start..end];
                    // `public import` is API: downstream packages rely on
                    // the transitive re-export. Never auto-remove.
                    if line_text.trim_start().contains("public import")
                        || line_text.trim_start().starts_with("public")
                    {
                        continue;
                    }
                    // Delete the whole import line including its line
                    // break (CRLF-aware: swallow a trailing '\r' too,
                    // or the next line starts with an orphaned '\r').
                    let mut end = end;
                    if source.as_bytes().get(end) == Some(&b'\r') {
                        end += 1;
                    }
                    let end = (end + 1).min(source.len());
                    edits.push((start, end, String::new()));
                }
            }
            _ => {}
        }
    }

    // No direct edits: only run the blank-collapse when a W303 was
    // flagged for this file (its fix IS the collapse). Otherwise return
    // the source unchanged — this avoids silent CRLF→LF normalization
    // via lines() and wasted fixed-point rounds.
    let needs_collapse = diags
        .iter()
        .any(|d| d.fixable && d.file == path && d.code == "W303");
    if edits.is_empty() && !needs_collapse {
        return source.to_string();
    }

    let out = apply_edits(source, &edits);
    collapse_blank_runs(&out)
}

/// Apply non-overlapping edits in a single pass. Overlaps are resolved
/// by keeping the edit that starts earlier and discarding any edit that
/// would overlap it (first-come-wins in sorted order). All positions
/// refer to the ORIGINAL text, so no offset staleness is possible.
fn apply_edits(source: &str, edits: &[(usize, usize, String)]) -> String {
    let mut sorted: Vec<&(usize, usize, String)> = edits.iter().collect();
    // Sort by start; zero-width insertions (start == end) before
    // deletions at the same position.
    sorted.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));

    let mut out = String::with_capacity(source.len());
    let mut pos = 0usize; // current byte in the original source
    for (start, end, text) in sorted {
        if *start < pos {
            // Overlaps an already-applied edit: skip (first wins).
            continue;
        }
        if *end > source.len() {
            continue;
        }
        // Copy unchanged text up to this edit.
        out.push_str(&source[pos..*start]);
        out.push_str(text);
        pos = (*end).max(*start);
    }
    out.push_str(&source[pos.min(source.len())..]);
    out
}

/// Delete the declarations flagged by `flagged` (U001/U002 diagnostics
/// for exactly this file) from `source`.
pub fn remove_flagged_decls(path: &str, source: &str, flagged: &[Diagnostic]) -> Option<String> {
    // Match by the declaration's exact start byte (recorded when the
    // diagnostic was created), falling back to the line number only for
    // diagnostics that predate the byte field. Byte matching is immune
    // to line shifts from earlier edits in the same run.
    let target_bytes: HashSet<usize> = flagged
        .iter()
        .filter(|d| d.file == path && (d.code == "U001" || d.code == "U002"))
        .filter_map(|d| d.decl_start_byte)
        .collect();
    let target_rows: HashSet<usize> = flagged
        .iter()
        .filter(|d| {
            d.file == path
                && (d.code == "U001" || d.code == "U002")
                && d.decl_start_byte.is_none()
        })
        .map(|d| d.line - 1)
        .collect();
    // Nothing targets this file: skip the (expensive) parse entirely —
    // UNLESS the file contains a `mutual` skeleton left by an earlier
    // round (rare), which must be cleaned even with no targets.
    if target_bytes.is_empty() && target_rows.is_empty() {
        // Cheap pre-check: a real `mutual` skeleton starts a line with
        // the keyword (substring match would also hit comments, strings,
        // and identifiers like `myMutualHelper`).
        let maybe_skeleton = source.lines().any(|l| l.trim_start().starts_with("mutual"));
        if !maybe_skeleton {
            return None;
        }
        let tree = parse(source)?;
        let mut edits: Vec<(usize, usize)> = Vec::new();
        collect_mutual_skeletons(tree.root_node(), source, &mut edits);
        return apply_decl_edits(source, edits);
    }
    let tree = parse(source)?;
    let root = tree.root_node();
    let decls = collect_declarations(root, source);

    // Deletion safety: refuse to delete through a region containing a
    // parse error. When the parser recovers badly (e.g. an unbalanced
    // bracket), the error region can extend to EOF; deleting a flagged
    // decl "inside" it would sweep away unrelated declarations. Skip
    // the decl instead — the E-PARSE diagnostic already tells the user
    // the region needs manual attention.
    let error_ranges: Vec<(usize, usize)> = collect_error_ranges(root);

    // Deletion safety (proof hygiene): refuse to delete a declaration
    // whose range contains a `sorry`/`admit` token. Deleting an
    // unfinished proof silently hides the incompleteness — the F-sorry
    // diagnostic must stay visible until the user resolves it.
    let sorry_positions: Vec<usize> = collect_sorry_positions(root);

    // Group mutual-block members: when EVERY member of a `mutual` block
    // is being deleted, remove the whole `mutual ... end` block instead
    // of leaving an unparsable `mutual end` skeleton.
    let mut mutual_all: Vec<(usize, usize)> = Vec::new(); // (start,end) of fully-deleted mutual blocks
    let mut member_rows: HashMap<usize, Vec<usize>> = HashMap::new(); // mutual block start -> member rows
    {
        collect_mutual_blocks(root, source, &mut mutual_all);
        for (mstart, mend) in &mutual_all {
            let entry = member_rows.entry(*mstart).or_default();
            for decl in &decls {
                if decl.start_byte >= *mstart && decl.end_byte <= *mend {
                    entry.push(decl.line - 1);
                }
            }
        }
    }
    let mut whole_block: HashSet<usize> = HashSet::new(); // mutual block start bytes fully deleted
    for (mstart, mend) in &mutual_all {
        // A block is fully deleted when every member is targeted — by
        // byte (preferred) or by row.
        let members: Vec<&Declaration> = decls
            .iter()
            .filter(|d| d.start_byte >= *mstart && d.end_byte <= *mend)
            .collect();
        if members.is_empty() {
            continue;
        }
        let all_targeted = members.iter().all(|d| {
            target_bytes.contains(&d.start_byte) || target_rows.contains(&(d.line - 1))
        });
        if all_targeted {
            whole_block.insert(*mstart);
        }
    }
    // Nested blocks (parse-recovery artifact): drop any whole-block
    // range fully contained in another kept whole-block range, so the
    // splice below never sees overlapping edits.
    let mut block_edits: Vec<(usize, usize)> = Vec::new();
    for (mstart, mend) in &mutual_all {
        if !whole_block.contains(mstart) {
            continue;
        }
        let contained = mutual_all.iter().any(|(s2, e2)| {
            *s2 != *mstart && whole_block.contains(s2) && *mstart >= *s2 && *mend <= *e2
        });
        if !contained {
            block_edits.push((*mstart, *mend));
        }
    }

    let mut edits: Vec<(usize, usize)> = Vec::new();
    // A decl overlaps an error region when its byte range intersects one.
    // (start < err_end && end > err_start) is the standard interval test.
    let in_error: HashSet<usize> = error_ranges
        .iter()
        .flat_map(|&(es, ee)| {
            decls.iter().enumerate().filter_map(move |(i, d)| {
                if d.start_byte < ee && d.end_byte > es { Some(i) } else { None }
            })
        })
        .collect();
    for (di, decl) in decls.iter().enumerate() {
        // Skip members of mutual blocks being removed whole.
        if member_rows
            .iter()
            .any(|(mstart, rows)| whole_block.contains(mstart) && rows.contains(&(decl.line - 1)))
        {
            continue;
        }
        let hit = target_bytes.contains(&decl.start_byte)
            || target_rows.contains(&(decl.line - 1));
        if hit && in_error.contains(&di) {
            // Refuse: deleting through this region could sweep away
            // unrelated code (error recovery is untrustworthy).
            continue;
        }
        if hit
            && sorry_positions
                .iter()
                .any(|&sp| sp >= decl.start_byte && sp < decl.end_byte)
        {
            // Refuse: deleting hides the unfinished proof (F-sorry).
            continue;
        }
        if hit && sweeps_top_level_command(source, decl.start_byte, decl.end_byte) {
            // Tree-sitter error recovery can absorb a following
            // top-level command into this decl's node (e.g. trailing
            // garbage parsed as an application argument, with no ERROR
            // node produced). Deleting the node's full range would
            // silently remove that command. Refuse; manual deletion.
            continue;
        }
        if hit {
            let mut end = decl.end_byte;
            // Swallow exactly one following line break (CRLF-aware:
            // the byte at `end` is '\r' on Windows-line-ending files).
            if source.as_bytes().get(end) == Some(&b'\r') {
                end += 1;
            }
            if source.as_bytes().get(end) == Some(&b'\n') {
                end += 1;
            }
            edits.push((decl.start_byte, end));
        }
    }
    // Whole mutual blocks: replace the full span (plus one newline) —
    // but only when the span itself is error-free (same safety rule
    // as single declarations above).
    for (mstart, mend) in &block_edits {
        if !error_ranges
            .iter()
            .any(|&(es, ee)| *mstart < ee && *mend > es)
        {
            let mut end = *mend;
            if source.as_bytes().get(end) == Some(&b'\r') {
                end += 1;
            }
            if source.as_bytes().get(end) == Some(&b'\n') {
                end += 1;
            }
            edits.push((*mstart, end));
        }
    }
    // Also remove mutual skeletons left empty by earlier rounds.
    collect_mutual_skeletons(root, source, &mut edits);
    if edits.is_empty() {
        return None;
    }
    apply_decl_edits(source, edits)
}

/// Byte ranges of every ERROR/MISSING node in the tree. Used to refuse
/// deleting through regions the parser did not understand: a decl whose
/// range overlaps an error node may actually extend to EOF in the
/// parser's view, so deleting it would sweep away unrelated code.
/// True when deleting byte range [start, end) would also remove a
/// line-starting top-level command other than the declaration's own
/// first line. Happens when tree-sitter error recovery absorbs a
/// following command into the decl's node without producing an ERROR
/// node — the range then covers more than the user was told would go.
fn sweeps_top_level_command(source: &str, start: usize, end: usize) -> bool {
    const COMMANDS: &[&str] = &[
        "import", "open", "set_option", "def", "theorem", "lemma", "abbrev",
        "instance", "axiom", "opaque", "structure", "class", "inductive",
        "namespace", "section", "mutual", "end", "example",
    ];
    // Skip the decl's own first line — only LATER lines matter.
    let region = &source[start..end.min(source.len())];
    region.lines().skip(1).any(|l| {
        let t = l.trim_start();
        COMMANDS.iter().any(|c| {
            t.starts_with(c)
                && t[c.len()..]
                    .chars()
                    .next()
                    .is_none_or(|n| n.is_whitespace() || n == '.' || n == '_')
        })
    })
}

fn collect_error_ranges(root: Node) -> Vec<(usize, usize)> {
    fn walk(node: Node, out: &mut Vec<(usize, usize)>) {
        if node.is_error() || node.is_missing() {
            out.push((node.start_byte(), node.end_byte()));
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk(child, out);
        }
    }
    let mut out = Vec::new();
    walk(root, &mut out);
    out
}

/// Byte positions of every `sorry`/`admit` token in the tree. Both
/// parse as a `sorry` node (the grammar folds `admit` into `sorry`),
/// so one node-kind check covers both. Used by the deletion guard: a
/// declaration whose range contains one must never be auto-deleted —
/// the F-sorry diagnostic must stay visible until the proof is real.
fn collect_sorry_positions(root: Node) -> Vec<usize> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "sorry" {
            out.push(node.start_byte());
            continue; // nested same-kind children: no second emission
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            stack.push(child);
        }
    }
    out
}

/// Find `mutual ... end` blocks: their byte ranges. The grammar's
/// `mutual` node is a FLAT MARKER (spans only the keyword, like
/// `section`/`namespace`); the block extends from the marker to the
/// next top-level `end` node, paired in document order.
fn collect_mutual_blocks(
    root: Node,
    source: &str,
    blocks: &mut Vec<(usize, usize)>,
) {
    // The grammar's `mutual` node is a FLAT MARKER (spans only the
    // keyword, like `section`/`namespace`); the block extends from the
    // marker to the next top-level `end` node. Pair them by document
    // order.
    let mut open: Vec<usize> = Vec::new(); // start bytes of open blocks
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        match child.kind() {
            "mutual" => open.push(child.start_byte()),
            "end" => {
                // A `mutual` always closes with a BARE `end`; a named
                // `end Foo` belongs to a namespace/section and must not
                // be consumed here (deleting it would eat structure
                // the mutual doesn't own).
                if name_of(child, source).is_none() {
                    if let Some(start) = open.pop() {
                        blocks.push((start, child.end_byte()));
                    }
                }
            }
            _ => {}
        }
    }
}

/// Detect mutual skeletons left by earlier rounds: a `mutual` marker
/// with nothing but whitespace before the next token, when that token
/// is the whole word `end`. Bare `end` → remove marker + end; named
/// `end Foo` (invalid-input recovery) → remove only the marker line,
/// keeping the named end for namespace balance.
fn collect_mutual_skeletons(root: Node, source: &str, edits: &mut Vec<(usize, usize)>) {
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        if child.kind() != "mutual" {
            continue;
        }
        let start = child.end_byte(); // end of the `mutual` keyword
        let rest = &source[start..];
        let trimmed = rest.trim_start();
        let gap = &source[start..start + (rest.len() - trimmed.len())];
        let first_word = trimmed.split_whitespace().next().unwrap_or("");
        if first_word != "end" || !gap.trim().is_empty() {
            continue;
        }
        let word_start = rest.len() - trimmed.len();
        let after_word = start + word_start + first_word.len();
        let next_char = source[after_word..].trim_start().chars().next();
        let bare_end = !matches!(next_char, Some(c) if c.is_alphanumeric() || c == '_');
        if bare_end {
            // Bare `end`: the skeleton is marker + end. Remove both,
            // through the trailing newline.
            let mut end_pos = after_word.min(source.len());
            if source.as_bytes().get(end_pos) == Some(&b'\r') {
                end_pos += 1;
            }
            if source.as_bytes().get(end_pos) == Some(&b'\n') {
                end_pos += 1;
            }
            edits.push((child.start_byte(), end_pos));
        } else {
            // Named `end Foo` (invalid-input recovery): remove ONLY
            // the `mutual` keyword line — the named end stays for
            // namespace balance.
            let mut end_pos = start + (rest.len() - trimmed.len());
            if source.as_bytes().get(end_pos) == Some(&b'\r') {
                end_pos += 1;
            }
            if source.as_bytes().get(end_pos) == Some(&b'\n') {
                end_pos += 1;
            }
            edits.push((child.start_byte(), end_pos));
        }
    }
}

/// Apply deletion edits overlap-safely; None when nothing to do.
fn apply_decl_edits(source: &str, mut edits: Vec<(usize, usize)>) -> Option<String> {
    if edits.is_empty() {
        return None;
    }
    edits.sort_unstable();
    edits.dedup();
    let mut out = String::with_capacity(source.len());
    let mut pos = 0usize;
    for (start, end) in edits {
        if start < pos {
            continue; // overlap: first-come wins
        }
        out.push_str(&source[pos..start]);
        pos = end.max(pos);
    }
    out.push_str(&source[pos..]);
    if out.trim().is_empty() {
        return Some(String::new());
    }
    Some(out)
}

fn line_range(source: &str, line_no: usize) -> Option<(usize, usize)> {
    // Byte offsets by scanning for '\n' directly: source.lines() drops
    // the '\r' of CRLF breaks, which desyncs every line's start offset
    // by 1 per preceding line (corrupting edits on line >= 2).
    let mut start = 0usize;
    for (i, line) in source.split('\n').enumerate() {
        let end = start + line.len();
        if i + 1 == line_no {
            return Some((start, end));
        }
        start = end + 1; // +1 for '\n'
    }
    None
}

fn collapse_blank_runs(source: &str) -> String {
    // CRLF-aware: split on '\n' (not lines(), which strips '\r') so
    // each line's original terminator is preserved — a whitespace fix
    // on one line must never silently convert the whole file to LF.
    let mut out = String::with_capacity(source.len());
    let mut blank = 0usize;
    for part in source.split('\n') {
        let had_cr = part.ends_with('\r');
        let line = if had_cr { &part[..part.len() - 1] } else { part };
        if line.trim().is_empty() {
            blank += 1;
            if blank <= 2 {
                if had_cr {
                    out.push('\r');
                }
                out.push('\n');
            }
        } else {
            blank = 0;
            out.push_str(line);
            if had_cr {
                out.push('\r');
            }
            out.push('\n');
        }
    }
    // split('\n') on "a\n" yields ["a", ""] — the trailing empty part
    // would have added a spurious final newline. Strip one if the
    // source ended with '\n' (or "\r\n").
    if source.ends_with('\n') {
        out.truncate(out.len() - 1);
        if source.ends_with("\r\n") && out.ends_with('\r') {
            out.truncate(out.len() - 1);
        }
    }
    if source.is_empty() {
        String::new()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_w291_f401_edits() {
        // The corruption case: trailing-whitespace trim + whole-line
        // delete on the same line must yield the line fully removed.
        let src = "import Foo   \ndef x := 1\n";
        let diags = vec![
            Diagnostic {
                file: "t.lean".into(),
                line: 1,
                column: 11,
                code: "F401".into(),
                message: String::new(),
                fixable: true,
                decl_start_byte: None,
            },
            Diagnostic {
                file: "t.lean".into(),
                line: 1,
                column: 11,
                code: "W291".into(),
                message: String::new(),
                fixable: true,
                decl_start_byte: None,
            },
        ];
        let fixed = apply_fixes("t.lean", src, &diags);
        assert_eq!(fixed, "def x := 1\n", "overlap corrupted the file");
    }

    #[test]
    fn stale_diag_line_deletes_nothing() {
        // A stale diagnostic whose byte position and line match no
        // declaration must delete nothing. The byte (9999) and line (99)
        // both point past/away from real decls; in particular the line
        // must not be re-matched against a DIFFERENT live declaration.
        let src = "def a : Nat := 1\ndef b : Nat := 2\n";
        let diag = Diagnostic {
            file: "x.lean".into(),
            line: 99,
            column: 1,
            code: "U001".into(),
            message: String::new(),
            fixable: true,
            decl_start_byte: Some(9999), // matches nothing
        };
        assert_eq!(remove_flagged_decls("x.lean", src, &[diag]), None);

        // A diagnostic whose stale line points at a DIFFERENT live decl
        // must not delete that decl (byte mismatch wins).
        let stale = Diagnostic {
            file: "x.lean".into(),
            line: 2, // points at `b` by line...
            column: 1,
            code: "U001".into(),
            message: String::new(),
            fixable: true,
            decl_start_byte: Some(9999), // ...but bytes say otherwise
        };
        assert_eq!(remove_flagged_decls("x.lean", src, &[stale]), None);
    }

    #[test]
    fn edits_at_eof() {
        let src = "def a := 1";
        let diags = vec![Diagnostic {
            file: "t.lean".into(),
            line: 1,
            column: 1,
            code: "W292".into(),
            message: String::new(),
            fixable: true,
            decl_start_byte: None,
        }];
        assert_eq!(apply_fixes("t.lean", src, &diags), "def a := 1\n");
    }
}
