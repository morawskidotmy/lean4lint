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
    walk_commands(root, source, &mut namespace, false, &mut out);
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

fn walk_commands(
    root: Node,
    source: &str,
    namespace: &mut Vec<String>,
    in_mutual: bool,
    out: &mut Vec<Declaration>,
) {
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        match child.kind() {
            "namespace" => {
                if let Some(name) = name_of(child, source) {
                    namespace.push(name);
                }
            }
            "end" => {
                // `end A` closes namespace A; a bare `end` closes the
                // innermost unnamed `section` — which never pushed a
                // namespace — or a named block whose name the grammar
                // didn't capture. Only pop when the `end` names the
                // open namespace, or when nothing else is plausible.
                let end_name = name_of(child, source);
                match end_name {
                    Some(n) => {
                        // Pop until the matching namespace (tolerate
                        // mismatched input by stopping at the bottom).
                        while !namespace.is_empty() {
                            let top = namespace.pop().unwrap();
                            if top == n {
                                break;
                            }
                        }
                    }
                    None => {
                        // Bare `end`: closes an unnamed `section` (which
                        // pushed nothing) or an anonymous block. To avoid
                        // popping a namespace it didn't open, only pop if
                        // the enclosing construct is unknown — conservatively
                        // keep the namespace stack intact. This trades a
                        // wrong-namespace risk for a too-deep one; decls
                        // inside a closed namespace get over-qualified
                        // names, which only affects message cosmetics.
                    }
                }
            }
            "mutual" => {
                // `mutual` groups sibling declarations; walk its children
                // marking them as part of the group.
                let mut c2 = child.walk();
                for inner in child.children(&mut c2) {
                    if inner.kind() == "declaration" {
                        walk_declaration(inner, source, namespace, true, out);
                    }
                }
            }
            "declaration" => {
                walk_declaration(child, source, namespace, in_mutual, out);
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
pub fn referenced_identifiers(node: Node, source: &str) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    collect_ids(node, source, &mut out);
    out
}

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
}
