// Probe the real mathlib context that false-positives E402.
use tree_sitter::Parser;

fn dump(node: tree_sitter::Node, src: &str, depth: usize) {
    let ind = "  ".repeat(depth);
    let txt: String = src[node.start_byte()..node.end_byte().min(src.len())]
        .chars()
        .take(70)
        .collect::<String>()
        .replace('\n', "\\n");
    println!("{}{} {}..{} {:?}", ind, node.kind(), node.start_byte(), node.end_byte(), txt);
    if depth >= 4 { return; }
    let mut c = node.walk();
    for ch in node.children(&mut c) { dump(ch, src, depth + 1); }
}

fn main() {
    // Reproduce Congruence.lean lines ~100-112
    let src = "\
theorem compat : True := by
  simpa [sup_comm w] using compatible_left_sup h2

variable [FunLike F \u{3b1} \u{3b2}]

open Function

/-- doc -/
def ker : Nat := 1
";
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_lean::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    dump(tree.root_node(), src, 0);
}
