//! Lint rules: unused declarations, unused imports, whitespace issues.
//!
//! Unused-declaration analysis is project-wide: every declaration
//! contributes its name at a byte position; every identifier occurrence
//! is a reference at a byte position. A declaration is *used* when its
//! name is referenced anywhere except its own definition site. Dotted
//! references (`Ns.name`) count for every dotted component.
//!
//! Modes:
//!   - *project* (default, multi-file): unreferenced private decls are
//!     flagged (U002); unreferenced public decls in files with no
//!     imports (script files) are flagged (U001); public decls in
//!     imported files are public API and not flagged.
//!   - *aggressive* (`--strip-unused`): every unreferenced declaration
//!     is flagged (U001), public or not.
//!   - *isolated* (single file, no project): same as aggressive for
//!     declarations; imports use a file-local heuristic.

use crate::ast::{collect_declarations, parse, qualified_name, Declaration};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub file: String,
    pub line: usize,   // 1-based
    pub column: usize, // 1-based
    pub code: String,
    pub message: String,
    pub fixable: bool,
    /// Byte offset of the flagged declaration's first byte in its file
    /// (U001/U002 only). The fixer matches on this instead of the line
    /// number, so whitespace fixes applied earlier cannot shift lines and
    /// cause the wrong declaration to be deleted.
    pub decl_start_byte: Option<usize>,
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}:{}:{}: {} {}",
            self.file, self.line, self.column, self.code, self.message
        )
    }
}

/// Lint a single file (no cross-file knowledge).
pub fn lint_file(path: &str, source: &str, line_length: usize) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    let Some(tree) = parse(source) else {
        return diags;
    };
    let root = tree.root_node();

    // Parse errors: the analyzer sees only what the grammar understands.
    for (row, col) in collect_error_nodes(root) {
        diags.push(Diagnostic {
            file: path.to_string(),
            line: row + 1,
            column: col + 1,
            code: "E-PARSE".into(),
            message: "syntax not understood by the grammar; analysis may be incomplete".into(),
            fixable: false,
            decl_start_byte: None,
        });
    }

    whitespace_lint(path, source, line_length, &mut diags);
    diags
}

/// Whitespace-only lint (no parse) — used inside fix iteration rounds.
pub fn lint_file_ws(path: &str, source: &str, line_length: usize) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    whitespace_lint(path, source, line_length, &mut diags);
    diags
}

/// Project-wide analysis: unused declarations and (in project mode)
/// unused imports with cross-file resolution.
///
/// `aggressive` = flag every unreferenced declaration (used by
/// `--strip-unused`); otherwise only private ones and ones in
/// import-free script files.
pub fn project_analysis(
    files: &[(String, String)],
    aggressive: bool,
) -> Vec<(usize, Diagnostic)> {
    let mut decls: Vec<(usize, Declaration)> = Vec::new();
    // name -> Vec<(file_idx, byte_pos)>
    let mut refs: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
    // file_idx -> Vec<(module_name, line)>
    let mut imports: Vec<Vec<(String, usize)>> = vec![Vec::new(); files.len()];
    // file_idx -> set of defined simple names
    let mut defs_per_file: Vec<HashSet<String>> = vec![HashSet::new(); files.len()];
    let mut entry_names: HashSet<String> = HashSet::new();

    let mut file_has_entry: HashSet<usize> = HashSet::new();
    for (idx, (_path, source)) in files.iter().enumerate() {
        let Some(tree) = parse(source) else { continue };
        let root = tree.root_node();
        for d in collect_declarations(root, source) {
            defs_per_file[idx].insert(d.name.clone());
            decls.push((idx, d));
        }
        collect_imports(root, source, idx, &mut imports);
        collect_refs(root, source, idx, &mut imports, &mut refs);
        // Entry-point detection on the same parse (no second pass).
        if collect_body_ids_entry(root, source, &mut entry_names)
            || source.lines().any(|l| l.trim_start().starts_with("def main"))
        {
            file_has_entry.insert(idx);
            entry_names.insert("main".into());
        }
    }

    // Map module name ("A.B.C") to project file index by path.
    // Both the raw path stem ("Mathlib/Order/Basic") and the dotted
    // form ("Mathlib.Order.Basic") are registered — `import A.B.C`
    // uses dots, while the file tree uses slashes.
    let mut module_to_file: HashMap<String, usize> = HashMap::new();
    for (idx, (path, _)) in files.iter().enumerate() {
        let p = path.replace('\\', "/");
        let stem = p.strip_suffix(".lean").unwrap_or(&p);
        module_to_file.insert(stem.to_string(), idx);
        // Dotted module path: "Mathlib/Order/Basic" -> "Mathlib.Order.Basic"
        module_to_file.insert(stem.replace('/', "."), idx);
        // Also register the bare file stem for flat layouts.
        let base = std::path::Path::new(stem)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(stem);
        module_to_file.entry(base.to_string()).or_insert(idx);
    }

    let mut out: Vec<(usize, Diagnostic)> = Vec::new();

    // --- Unused imports (project mode) --------------------------------
    // import M is used when M resolves to a project file and some
    // declaration of that file is referenced in the importing file, or
    // when M's last component is referenced as an identifier.
    for (fidx, imps) in imports.iter().enumerate() {
        for (module, line) in imps {
            // Resolve `import M` to a project file by exact path match
            // (slash and dotted forms). The suffix fallback applies
            // ONLY when exactly one file matches — with two candidates
            // (`A/Order/Basic.lean` vs `B/Order/Basic.lean` for
            // `import Order.Basic`) picking either would be a guess,
            // and a wrong guess makes --fix delete the wrong file's
            // declarations.
            let resolved = module_to_file.get(module).copied().or_else(|| {
                let norm_stem = |p: &String| {
                    let norm = p.replace('\\', "/");
                    norm.strip_suffix(".lean").unwrap_or(&norm).to_string()
                };
                let candidates: Vec<usize> = files
                    .iter()
                    .enumerate()
                    .filter(|(_, (p, _))| {
                        let s = norm_stem(p);
                        s == *module
                            || s.replace('/', ".") == *module
                            || s.ends_with(&format!("/{module}"))
                            || s.replace('/', ".").ends_with(&format!(".{module}"))
                    })
                    .map(|(i, _)| i)
                    .collect();
                if candidates.len() == 1 {
                    Some(candidates[0])
                } else {
                    None // zero or ambiguous: treat as unresolved
                }
            });
            let used = match resolved {
                Some(def_file) if def_file != fidx => defs_per_file[def_file]
                    .iter()
                    .any(|name| {
                        refs.get(name).is_some_and(|occs| {
                            occs.iter().any(|&(rf, _)| rf == fidx)
                        })
                    }),
                Some(_) => true, // self-import or unresolved weirdness
                None => {
                    // Not a project file: it's an external/library import
                    // (e.g. `import Mathlib.Order.ModularLattice` without
                    // that module's source in the analyzed tree). Name
                    // heuristics can't prove disuse here — Mathlib usage
                    // like `IsModularLattice` never contains the bare
                    // component. Report only when NO component appears in
                    // any reference, and never auto-fix.
                    let components: Vec<&str> = module.split('.').collect();
                    let referenced = components.iter().any(|c| refs.contains_key(*c));
                    referenced
                }
            };
            if !used {
                // Unresolved external imports are never fixable: the
                // module's source is not in the analyzed tree, so "unused"
                // is a heuristic, not a fact.
                let fixable = resolved.is_some();
                out.push((
                    fidx,
                    Diagnostic {
                        file: files[fidx].0.clone(),
                        line: *line,
                        column: 1,
                        code: "F401".into(),
                        message: if fixable {
                            format!("`import {module}` appears unused")
                        } else {
                            format!(
                                "`import {module}` appears unused (module source not in project; verify manually)"
                            )
                        },
                        fixable,
                        decl_start_byte: None,
                    },
                ));
            }
        }
    }

    // --- Unused declarations -------------------------------------------
    // A declaration is used when its name is referenced at any position
    // other than its own name site.
    let mut used: HashSet<usize> = HashSet::new();
    for (i, (fidx, d)) in decls.iter().enumerate() {
        if d.name.is_empty() {
            continue; // `example`, anonymous instances: never flagged
        }
        let Some(occurrences) = refs.get(&d.name) else {
            continue; // no occurrences at all: not referenced
        };
        let external = occurrences.iter().any(|&(rf, _)| rf != *fidx);
        let same_file_others = occurrences
            .iter()
            .any(|&(rf, pos)| rf == *fidx && pos != d.name_pos);
        if external || same_file_others {
            used.insert(i);
        }
    }

    // Conservative roots: files with entry points (`#eval`, `#check`,
    // `def main`) root ALL their declarations — scratch files exercise
    // everything they define. (file_has_entry was filled in the parse
    // loop above — single pass.)
    let mut queue: std::collections::VecDeque<usize> = (0..decls.len())
        .filter(|&i| {
            !decls[i].1.name.is_empty()
                && !used.contains(&i)
                && (file_has_entry.contains(&decls[i].0)
                    || entry_names.contains(&decls[i].1.name)
                    || entry_names.contains(&qualified_name(&decls[i].1)))
        })
        .collect();
    // name -> decl indices sharing that simple name: the worklist's
    // inner loop is O(1) per referenced name instead of O(|decls|).
    let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, (_fidx, d)) in decls.iter().enumerate() {
        if !d.name.is_empty() {
            by_name.entry(d.name.as_str()).or_default().push(i);
        }
    }
    // file -> referenced names occurring in it: avoids rescanning all
    // of `refs` for each popped deque entry.
    let mut refs_by_file: Vec<Vec<&str>> = vec![Vec::new(); files.len()];
    for (name, occs) in &refs {
        let mut seen = std::collections::HashSet::new();
        for &(rf, _) in occs {
            if seen.insert(rf) {
                refs_by_file[rf].push(name);
            }
        }
    }
    while let Some(i) = queue.pop_front() {
        if !used.insert(i) {
            continue;
        }
        let fidx = decls[i].0;
        for name in &refs_by_file[fidx] {
            if let Some(idxs) = by_name.get(*name) {
                for &j in idxs {
                    if !used.contains(&j) {
                        queue.push_back(j);
                    }
                }
            }
        }
    }

    for (i, (fidx, d)) in decls.iter().enumerate() {
        let fidx = *fidx;
        if d.name.is_empty() || used.contains(&i) {
            continue;
        }
        // Named instances are referenced through typeclass resolution,
        // not by name — flagging them produces deletions that silently
        // change elaboration. Never flag.
        if d.kind == "instance" {
            continue;
        }
        // Same hazard class: `@[simp]`/`@[ext]`/... users are referenced
        // through elaboration (simp sets, ext lemmas), invisible to
        // syntax-level analysis. Never flag.
        if d.has_attributes {
            continue;
        }
        let no_imports = imports[fidx].is_empty();
        let (code, message) = if !aggressive && !d.is_private && !no_imports {
            continue; // public API in an imported file: not flagged
        } else if d.is_private && !aggressive {
            ("U002", format!("private declaration `{}` is never used", qualified_name(d)))
        } else {
            ("U001", format!("declaration `{}` ({}) is never referenced", qualified_name(d), d.kind))
        };
        out.push((
            i,
            Diagnostic {
                file: files[fidx].0.clone(),
                line: d.line,
                column: d.column,
                code: code.into(),
                message,
                fixable: true,
                decl_start_byte: Some(d.start_byte),
            },
        ));
    }
    out
}

fn collect_imports(root: Node, source: &str, idx: usize, out: &mut Vec<Vec<(String, usize)>>) {
    let mut cursor = root.walk();
    for node in root.children(&mut cursor) {
        if node.kind() == "import" {
            if let Some(name) = node.child_by_field_name("name") {
                let module = source[name.start_byte()..name.end_byte()].trim().to_string();
                out[idx].push((module, node.start_position().row + 1));
            }
        }
    }
}

/// Rules W291/W293 (trailing whitespace), E501 (line too long),
/// W191 (tab indentation), W292 (no newline at EOF), W303 (blank runs).
fn whitespace_lint(path: &str, source: &str, line_length: usize, diags: &mut Vec<Diagnostic>) {
    let mut blank_run = 0;
    for (i, line) in source.lines().enumerate() {
        let line_no = i + 1;
        // A CRLF line's '\r' is not visible content: strip it before
        // the trailing-whitespace/length checks (a CRLF blank line
        // "  \r\n" must still fire W293; a \r must not inflate E501).
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.ends_with([' ', '\t']) {
            let code = if line.trim().is_empty() { "W293" } else { "W291" };
            diags.push(Diagnostic {
                file: path.into(),
                line: line_no,
                column: line.trim_end().len() + 1,
                code: code.into(),
                message: "trailing whitespace".into(),
                fixable: true,
            decl_start_byte: None,
            });
        }
        if line.starts_with('\t') {
            diags.push(Diagnostic {
                file: path.into(),
                line: line_no,
                column: 1,
                code: "W191".into(),
                message: "tab character in indentation (use fmt to fix)".into(),
                // Not fixed by `check --fix` (apply_fixes handles only
                // line-level trims; tab-to-space rewriting is fmt's job).
                fixable: false,
            decl_start_byte: None,
            });
        }
        // Visible length: a CRLF line's '\r' is not a visible char.
        let vis = line.chars().count();
        if vis > line_length {
            diags.push(Diagnostic {
                file: path.into(),
                line: line_no,
                column: line_length + 1,
                code: "E501".into(),
                message: format!("line too long ({vis} > {line_length})"),
                fixable: false,
            decl_start_byte: None,
            });
        }
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run >= 3 {
                diags.push(Diagnostic {
                    file: path.into(),
                    line: line_no,
                    column: 1,
                    code: "W303".into(),
                    message: "more than 2 consecutive blank lines".into(),
                    fixable: true,
                decl_start_byte: None,
                });
            }
        } else {
            blank_run = 0;
        }
    }
    if !source.is_empty() && !source.ends_with('\n') {
        let line_no = source.lines().count();
        diags.push(Diagnostic {
            file: path.into(),
            line: line_no,
            column: source.lines().last().map(|l| l.len()).unwrap_or(0) + 1,
            code: "W292".into(),
            message: "no newline at end of file".into(),
            fixable: true,
        decl_start_byte: None,
        });
    }
}

/// Collect positions of ERROR/MISSING nodes (up to 5) for reporting.
/// Returns (row, col) pairs captured while the tree is alive — no nodes
/// are stored, so nothing can outlive the tree.
fn collect_error_nodes(root: Node) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if out.len() >= 5 {
            break;
        }
        if node.is_error() || node.is_missing() {
            let pos = node.start_position();
            out.push((pos.row, pos.column));
            continue;
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            stack.push(child);
        }
    }
    out
}

/// Collect identifier occurrences with byte positions. Dotted references
/// (`Order.zorn0`) contribute every dotted component at the same
/// position, so `Namespace.lemma` counts as a use of `lemma`.
fn collect_refs(
    node: Node,
    source: &str,
    idx: usize,
    imports: &[Vec<(String, usize)>],
    refs: &mut HashMap<String, Vec<(usize, usize)>>,
) {
    if node.kind() == "identifier" {
        // Skip identifiers on import lines — importing a module is not
        // "using" its name components in the code.
        let pos = node.start_position();
        let in_import = imports[idx]
            .iter()
            .any(|(_m, line)| *line == pos.row + 1);
        if !in_import {
            let text = source[node.start_byte()..node.end_byte()].trim().to_string();
            if !text.is_empty() {
                for part in text.split('.') {
                    if !part.is_empty() {
                        refs
                            .entry(part.to_string())
                            .or_default()
                            .push((idx, node.start_byte()));
                    }
                }
            }
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_refs(child, source, idx, imports, refs);
    }
}

/// Collect idents appearing in `#eval`/`#check`/`#print` commands.
/// Returns whether any such command was found.
fn collect_body_ids_entry(node: Node, source: &str, entry: &mut HashSet<String>) -> bool {
    let mut found = false;
    walk_entry(node, source, entry, &mut found);
    found
}

fn walk_entry(node: Node, source: &str, entry: &mut HashSet<String>, found: &mut bool) {
    let kind = node.kind();
    if matches!(kind, "check" | "eval" | "print" | "reduce") {
        *found = true;
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            collect_ids_flat(child, source, entry);
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_entry(child, source, entry, found);
    }
}

fn collect_ids_flat(node: Node, source: &str, out: &mut HashSet<String>) {
    if node.kind() == "identifier" {
        out.insert(source[node.start_byte()..node.end_byte()].trim().to_string());
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_ids_flat(child, source, out);
    }
}
