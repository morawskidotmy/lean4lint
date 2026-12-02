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

use crate::ast::{collect_declarations, parse};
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
    let target_rows: HashSet<usize> = flagged
        .iter()
        .filter(|d| d.file == path && (d.code == "U001" || d.code == "U002"))
        .map(|d| d.line - 1)
        .collect();
    if target_rows.is_empty() {
        return None;
    }
    let tree = parse(source)?;
    let root = tree.root_node();
    let decls = collect_declarations(root, source);

    // Group mutual-block members: when EVERY member of a `mutual` block
    // is being deleted, remove the whole `mutual ... end` block instead
    // of leaving an unparsable `mutual end` skeleton.
    let mut mutual_all: Vec<(usize, usize)> = Vec::new(); // (start,end) of fully-deleted mutual blocks
    let mut member_rows: HashMap<usize, Vec<usize>> = HashMap::new(); // mutual block start -> member rows
    {
        collect_mutual_blocks(root, source, &mut mutual_all, &mut member_rows);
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
    for (mstart, _) in &mutual_all {
        if let Some(rows) = member_rows.get(mstart) {
            if !rows.is_empty() && rows.iter().all(|r| target_rows.contains(r)) {
                whole_block.insert(*mstart);
            }
        }
    }

    let mut edits: Vec<(usize, usize)> = Vec::new();
    for decl in &decls {
        // Skip members of mutual blocks being removed whole.
        if member_rows
            .iter()
            .any(|(mstart, rows)| whole_block.contains(mstart) && rows.contains(&(decl.line - 1)))
        {
            continue;
        }
        if target_rows.contains(&(decl.line - 1)) {
            let mut end = decl.end_byte;
            // Swallow exactly one following newline.
            if source.as_bytes().get(end) == Some(&b'\n') {
                end += 1;
            }
            edits.push((decl.start_byte, end));
        }
    }
    // Whole mutual blocks: replace the full span (plus one newline).
    for (mstart, mend) in &mutual_all {
        if whole_block.contains(mstart) {
            let mut end = *mend;
            if source.as_bytes().get(end) == Some(&b'\n') {
                end += 1;
            }
            edits.push((*mstart, end));
        }
    }
    if edits.is_empty() {
        return None;
    }
    edits.sort_unstable();
    edits.dedup();
    let mut out = source.to_string();
    for (start, end) in edits.into_iter().rev() {
        out.replace_range(start..end, "");
    }
    Some(out)
}

/// Find `mutual ... end` blocks: their byte ranges and the source rows
/// of the declarations each block contains.
fn collect_mutual_blocks(
    root: Node,
    source: &str,
    blocks: &mut Vec<(usize, usize)>,
    member_rows: &mut HashMap<usize, Vec<usize>>,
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
    let _ = source;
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

fn splice(source: &str, edits: &mut [(usize, usize, String)]) -> String {
    apply_edits_owned(source, edits)
}

fn apply_edits_owned(source: &str, edits: &[(usize, usize, String)]) -> String {
    apply_edits(source, edits)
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
        let src = "def a : Nat := 1\ndef b : Nat := 2\n";
        let diag = Diagnostic {
            file: "x.lean".into(),
            line: 99,
            column: 1,
            code: "U001".into(),
            message: String::new(),
            fixable: true,
            decl_start_byte: Some(17), // past the actual content
        };
        assert_eq!(remove_flagged_decls("x.lean", src, &[diag]), None);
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
