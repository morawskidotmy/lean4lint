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

use crate::ast::{collect_declarations, parse, Declaration};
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
                    let trimmed_len = source[start..end].trim_end().len();
                    edits.push((start + trimmed_len, end, String::new()));
                }
            }
            "W292" => {
                edits.push((source.len(), source.len(), "\n".into()));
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
                    // Delete the whole import line including its newline.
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

    // Group mutual-block members: when EVERY member of a `mutual` block
    // is being deleted, remove the whole `mutual ... end` block instead
    // of leaving an unparsable `mutual end` skeleton.
    let mut mutual_all: Vec<(usize, usize)> = Vec::new(); // (start,end) of fully-deleted mutual blocks
    let mut member_rows: HashMap<usize, Vec<usize>> = HashMap::new(); // mutual block start -> member rows
    {
        collect_mutual_blocks(root, &mut mutual_all);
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
        if hit {
            let mut end = decl.end_byte;
            // Swallow exactly one following newline.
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
            if source.as_bytes().get(end) == Some(&b'\n') {
                end += 1;
            }
            edits.push((*mstart, end));
        }
    }
    // Also remove mutual skeletons left empty by earlier rounds
    // (`mutual` marker immediately followed by `end` with no members).
    {
        let mut cursor = root.walk();
        for child in root.children(&mut cursor) {
            if child.kind() == "mutual" {
                let start = child.end_byte(); // end of the `mutual` keyword
                // Look ahead: next non-whitespace content should be `end`.
                let rest = &source[start..];
                let trimmed = rest.trim_start();
                let gap = &source[start..start + (rest.len() - trimmed.len())];
                // Empty skeleton: nothing but whitespace between the
                // `mutual` keyword and the `end`. Match the whole word
                // `end` (not a prefix of e.g. `endowment`).
                let first_word = trimmed.split_whitespace().next().unwrap_or("");
                if first_word == "end" && gap.trim().is_empty() {
                    // Remove from the `mutual` keyword through the `end`
                    // plus one newline.
                    let word_start = rest.len() - trimmed.len();
                    let end_pos = start + word_start + first_word.len();
                    let mut end_pos = end_pos.min(source.len());
                    if source.as_bytes().get(end_pos) == Some(&b'\n') {
                        end_pos += 1;
                    }
                    edits.push((child.start_byte(), end_pos));
                }
            }
        }
    }
    if edits.is_empty() {
        return None;
    }
    // Overlap-safe single pass in ORIGINAL coordinates (same discipline
    // as apply_edits): sort by start; an edit is skipped if it overlaps
    // the previous one (earliest/first-come wins).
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
    // A file reduced to pure whitespace is better as an empty file
    // (avoids a lone "\n" after deleting every declaration).
    if out.trim().is_empty() {
        return Some(String::new());
    }
    Some(out)
}

/// Byte ranges of every ERROR/MISSING node in the tree. Used to refuse
/// deleting through regions the parser did not understand: a decl whose
/// range overlaps an error node may actually extend to EOF in the
/// parser's view, so deleting it would sweep away unrelated code.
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

/// Find `mutual ... end` blocks: their byte ranges. The grammar's
/// `mutual` node is a FLAT MARKER (spans only the keyword, like
/// `section`/`namespace`); the block extends from the marker to the
/// next top-level `end` node, paired in document order.
fn collect_mutual_blocks(
    root: Node,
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
                if let Some(start) = open.pop() {
                    blocks.push((start, child.end_byte()));
                }
            }
            _ => {}
        }
    }
}

fn line_range(source: &str, line_no: usize) -> Option<(usize, usize)> {
    let mut start = 0usize;
    for (i, line) in source.lines().enumerate() {
        let end = start + line.len();
        if i + 1 == line_no {
            return Some((start, end));
        }
        start = end + 1; // +1 for '\n'
    }
    None
}

fn collapse_blank_runs(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut blank = 0usize;
    for line in source.lines() {
        if line.trim().is_empty() {
            blank += 1;
            if blank <= 2 {
                out.push('\n');
            }
        } else {
            blank = 0;
            out.push_str(line);
            out.push('\n');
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
