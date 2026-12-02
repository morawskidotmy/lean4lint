//! Shared AST utilities: parsing Lean 4 with tree-sitter and walking
//! declarations with their enclosing namespace context.

use tree_sitter::{Node, Parser, Tree};

/// Parse Lean 4 source into a tree-sitter tree. Returns `None` if the
/// parser cannot be created (never happens with the vendored grammar).
pub fn parse(source: &str) -> Option<Tree> {
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_lean::LANGUAGE.into()).ok()?;
    parser.parse(source, None)
}

/// A top-level declaration with its fully-qualified name and metadata.
#[derive(Debug, Clone)]
pub struct Declaration {
    /// 1-based line of the declaration's first byte (the kind keyword or
    /// its attributes). Captured at collection time — the tree-sitter
    /// `Tree` is not stored, so `Declaration` cannot outlive a freed tree.
    pub line: usize,
    /// 1-based column of the declaration's first byte.
    pub column: usize,
    /// Simple name as written (e.g. `foo` for `def foo`).
    pub name: String,
    /// Enclosing namespace path (e.g. `["Mathlib", "Order"]`).
    pub namespace: Vec<String>,
    /// Declaration kind keyword: `def`, `theorem`, `lemma`, ...
    pub kind: String,
    /// Whether the declaration carries `private`.
    pub is_private: bool,
    /// Whether the declaration is inside a `mutual` block.
    pub in_mutual: bool,
    /// Byte offset of the declaration's name identifier.
    pub name_pos: usize,
    /// Byte range of the full declaration node.
    pub start_byte: usize,
    pub end_byte: usize,
}

/// Walk top-level commands, returning every named declaration with its
/// namespace context. Handles `namespace ... end` scoping and `mutual`
/// blocks (which group sibling declarations).
pub fn collect_declarations(root: Node, source: &str) -> Vec<Declaration> {
    let mut out = Vec::new();
    let mut namespace: Vec<String> = Vec::new();
    let mut scopes: Vec<i32> = Vec::new();
    walk_commands(root, source, &mut namespace, &mut scopes, false, &mut out);
    out
}

fn node_text<'a>(node: Node, source: &'a str) -> &'a str {
    &source[node.start_byte()..node.end_byte()]
}

/// Extract the simple name from an `identifier` child (joined with dots
/// for dotted idents — the grammar emits dotted names as a single
/// `_scanned_ident` token, so this is normally one component).
fn name_of(node: Node, source: &str) -> Option<String> {
    let f = node.child_by_field_name("name")?;
    Some(node_text(f, source).trim().to_string())
}

fn kind_of(node: Node) -> Option<&'static str> {
    let k = node.kind();
    const KINDS: &[&str] = &[
        "def", "theorem", "lemma", "example", "abbrev", "instance", "axiom", "opaque",
        "constant", "structure", "class", "inductive",
    ];
    KINDS
        .iter()
        .find(|&&k2| k2 == k || (k == "class_inductive" && k2 == "inductive"))
        .copied()
}

fn has_private(node: Node, source: &str) -> bool {
    // Look for a `private` keyword among the declaration's leading tokens.
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        let t = node_text(child, source);
        match t {
            "private" => return true,
            "def" | "theorem" | "lemma" | "example" | "abbrev" | "instance" | "axiom"
            | "opaque" | "constant" | "structure" | "class" | "inductive" => break,
            _ => {}
        }
        if child.kind() == "decl_modifiers" {
            let mut c2 = child.walk();
            for m in child.children(&mut c2) {
                if node_text(m, source) == "private" {
                    return true;
                }
            }
        }
        if child.kind() == "_visibility_mods" {
            let mut c2 = child.walk();
            for m in child.children(&mut c2) {
                if node_text(m, source) == "private" {
                    return true;
                }
            }
        }
    }
    false
}

const SCOPE_NAMESPACE: i32 = 1;
const SCOPE_SECTION: i32 = 2;
const SCOPE_MUTUAL: i32 = 3;

/// True when a SCOPE_MUTUAL is currently open (marker seen, `end` not
/// yet reached). Mutual blocks don't nest inside non-mutual decls in a
/// way that matters here; innermost-open wins.
fn in_mutual_current(scopes: &[i32]) -> bool {
    scopes.contains(&SCOPE_MUTUAL)
}

fn walk_commands(
    root: Node,
    source: &str,
    namespace: &mut Vec<String>,
    scopes: &mut Vec<i32>, // SCOPE_* constants
    in_mutual: bool,
    out: &mut Vec<Declaration>,
) {
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        match child.kind() {
            "namespace" => {
                if let Some(name) = name_of(child, source) {
                    namespace.push(name);
                    scopes.push(SCOPE_NAMESPACE);
                }
            }
            "section" | "public_section" => {
                // `section` (named or not) never contributes namespace
                // prefix, but it DOES own an `end`.
                scopes.push(SCOPE_SECTION);
            }
            "mutual" => {
                // The grammar's `mutual` node is a flat marker; members
                // are the sibling declarations up to the matching `end`.
                scopes.push(SCOPE_MUTUAL);
            }
            "end" => {
                // Pop the innermost scoped construct; if it's a
                // namespace, drop its name. `end N` pops until (and
                // including) the namespace named N.
                let end_name = name_of(child, source);
                match end_name {
                    Some(n) => {
                        while !scopes.is_empty() {
                            let kind = scopes.pop().unwrap();
                            if kind == SCOPE_NAMESPACE {
                                let top = namespace.pop();
                                if top.as_deref() == Some(n.as_str()) {
                                    break;
                                }
                            }
                        }
                    }
                    None => {
                        if let Some(kind) = scopes.pop() {
                            if kind == SCOPE_NAMESPACE {
                                namespace.pop();
                            }
                        }
                    }
                }
            }
            "declaration" => {
                // In-mutual iff a SCOPE_MUTUAL is open (mutual marker
                // seen, matching `end` not yet reached).
                let in_mut = in_mutual_current(scopes);
                walk_declaration(child, source, namespace, in_mut, out);
            }
            // def/theorem/etc. may appear bare (without the `declaration`
            // wrapper) in some grammar paths.
            "def" | "theorem" | "lemma" | "abbrev" | "instance" | "axiom" | "opaque"
            | "constant" | "structure" | "class" | "inductive" | "class_inductive" => {
                walk_decl_kind(child, source, namespace, in_mutual, out);
            }
            _ => {}
        }
    }
}

fn walk_declaration(
    node: Node,
    source: &str,
    namespace: &mut Vec<String>,
    in_mutual: bool,
    out: &mut Vec<Declaration>,
) {
    // `declaration` wraps exactly one declaration-kind child.
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_decl_kind(child, source, namespace, in_mutual, out);
    }
}

fn walk_decl_kind(
    node: Node,
    source: &str,
    namespace: &mut Vec<String>,
    in_mutual: bool,
    out: &mut Vec<Declaration>,
) {
    let Some(kind) = kind_of(node) else { return };
    // Anonymous declarations (`example`, nameless `instance`) can't be
    // referenced by name; keep them but with an empty name.
    let (name, name_pos) = match node.child_by_field_name("name") {
        Some(f) => (
            source[f.start_byte()..f.end_byte()].trim().to_string(),
            f.start_byte(),
        ),
        None => (String::new(), node.start_byte()),
    };
    let start = node.start_byte();
    // Find the enclosing `declaration` node for the full byte range.
    // Visibility modifiers (`private`) are children of the `declaration`
    // wrapper, siblings of the kind node — check the wrapper.
    let owner = match node.parent() {
        Some(p) if p.kind() == "declaration" => p,
        _ => node,
    };
    let (start, end) = if owner.kind() == "declaration" {
        (owner.start_byte(), owner.end_byte())
    } else {
        (start, node.end_byte())
    };
    let pos = node.start_position();
    out.push(Declaration {
        line: pos.row + 1,
        column: pos.column + 1,
        name,
        namespace: namespace.clone(),
        kind: kind.to_string(),
        is_private: has_private(owner, source),
        in_mutual,
        name_pos,
        start_byte: start,
        end_byte: end,
    });
}

/// All `identifier` nodes inside `node`, except those that are the
/// declaration's own name field or part of its signature binders.
#[allow(dead_code)] // kept for grammar debugging / future rules
pub fn referenced_identifiers(node: Node, source: &str) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    collect_ids(node, source, &mut out);
    out
}

#[allow(dead_code)] // only reachable from referenced_identifiers
fn collect_ids(node: Node, source: &str, out: &mut Vec<(String, usize)>) {
    let kind = node.kind();
    if kind == "identifier" {
        let text = node_text(node, source).trim().to_string();
        if !text.is_empty() {
            out.push((text, node.start_byte()));
        }
        return;
    }
    // Don't descend into nested declarations (they define their own names).
    if kind == "declaration" || kind == "mutual" {
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_ids(child, source, out);
    }
}

/// Fully-qualified name of a declaration.
pub fn qualified_name(d: &Declaration) -> String {
    if d.namespace.is_empty() {
        d.name.clone()
    } else {
        format!("{}.{}", d.namespace.join("."), d.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_simple() {
        let src = "def foo : Nat := 1\n";
        let tree = parse(src).unwrap();
        let decls = collect_declarations(tree.root_node(), src);
        assert_eq!(decls.len(), 1);
        assert_eq!(decls[0].name, "foo");
        assert_eq!(decls[0].kind, "def");
    }

    #[test]
    fn namespace_scoping() {
        let src = "namespace A\nnamespace B\ndef foo : Nat := 1\nend B\nend A\n";
        let tree = parse(src).unwrap();
        let decls = collect_declarations(tree.root_node(), src);
        assert_eq!(decls.len(), 1);
        assert_eq!(decls[0].namespace, vec!["A", "B"]);
    }

    #[test]
    fn section_does_not_pop_namespace() {
        // Regression: a bare `end` closing an unnamed `section` used to
        // pop the enclosing namespace, mis-attributing later decls.
        let src = "namespace A\nsection\ndef x : Nat := 1\nend\ndef y : Nat := 2\nend\n";
        let tree = parse(src).unwrap();
        let decls = collect_declarations(tree.root_node(), src);
        assert_eq!(decls.len(), 2);
        assert_eq!(decls[0].namespace, vec!["A"]);
        assert_eq!(decls[1].namespace, vec!["A"], "y lost namespace A: {:?}", decls[1].namespace);
    }

    #[test]
    fn mutual_members_collected() {
        let src = "mutual\ndef ev : Bool := true\ndef od : Bool := false\nend\n";
        let tree = parse(src).unwrap();
        let decls = collect_declarations(tree.root_node(), src);
        assert_eq!(decls.len(), 2, "mutual members not collected: {:?}", decls);
        assert!(decls.iter().all(|d| d.in_mutual));
    }

    #[test]
    fn private_def_detected() {
        let src = "import Foo\nprivate def hidden : Nat := 1\ndef visible : Nat := 2\n";
        let tree = parse(src).unwrap();
        let decls = collect_declarations(tree.root_node(), src);
        assert_eq!(decls.len(), 2);
        assert!(decls[0].is_private, "hidden not marked private");
        assert!(!decls[1].is_private, "visible marked private");
    }
}
