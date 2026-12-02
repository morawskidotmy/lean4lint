//! Autofix: remove flagged imports and declarations, strip trailing
//! whitespace, collapse blank runs, ensure trailing newline.
//!
//! Safety invariant: declaration deletion is driven exclusively by the
//! vetted diagnostic list (the exact diagnostics shown to the user).

use crate::ast::{collect_declarations, parse};
use crate::lint::Diagnostic;

/// Apply fixes for the given diagnostics to the source text.
pub fn apply_fixes(path: &str, source: &str, diags: &[Diagnostic]) -> String {
    let mut edits: Vec<(usize, usize, String)> = Vec::new();

    for d in diags {
        if !d.fixable || d.file != path {
            continue;
        }
        match d.code.as_str() {
            "W291" | "W293" => {
                if let Some(line_range) = line_range(source, d.line) {
                    let line = &source[line_range.0..line_range.1];
                    let trimmed = line.trim_end();
                    edits.push((line_range.0 + trimmed.len(), line_range.1, String::new()));
                }
            }
            "W292" => {
                edits.push((source.len(), source.len(), "\n".into()));
            }
            "F401" => {
                if let Some(line_range) = line_range(source, d.line) {
                    // Delete the whole import line including its newline.
                    let end = (line_range.1 + 1).min(source.len());
                    edits.push((line_range.0, end, String::new()));
                }
            }
            _ => {}
        }
    }

    let mut out = splice(source, &mut edits);
    out = collapse_blank_runs(&out);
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
    let mut edits: Vec<(usize, usize)> = Vec::new();
    for decl in &decls {
        if target_rows.contains(&decl.node.start_position().row) {
            let mut end = decl.end_byte;
            // Swallow exactly one following newline.
            if source.as_bytes().get(end) == Some(&b'\n') {
                end += 1;
            }
            edits.push((decl.start_byte, end));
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

use std::collections::HashSet;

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
    edits.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out = source.to_string();
    for (start, end, text) in edits.iter() {
        if start <= end && *end <= out.len() {
            out.replace_range(start..end, text);
        }
    }
    out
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
