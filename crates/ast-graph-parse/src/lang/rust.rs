use ast_graph_core::*;
use crate::extractor::*;
use std::path::Path;

pub struct RustExtractor;

impl LanguageExtractor for RustExtractor {
    fn language(&self) -> Language {
        Language::Rust
    }

    fn file_extensions(&self) -> &[&str] {
        &["rs"]
    }

    fn tree_sitter_language(&self) -> tree_sitter::Language {
        tree_sitter_rust::LANGUAGE.into()
    }

    fn extract(&self, source: &[u8], tree: &tree_sitter::Tree, file_path: &Path) -> ExtractResult {
        let mut symbols = Vec::new();
        let mut raw_edges = Vec::new();
        let file_str = file_path.to_string_lossy();

        let file_node_id = NodeId::new(&file_str, &file_str, SymbolKind::File, 0);
        symbols.push(SymbolNode {
            id: file_node_id,
            name: file_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string(),
            kind: SymbolKind::File,
            file_path: file_path.to_path_buf(),
            line_range: (0, source.iter().filter(|&&b| b == b'\n').count() as u32),
            signature: None,
            doc_comment: None,
            visibility: Visibility::Public,
            language: Language::Rust,
            parent: None,
        });

        walk_node(
            source,
            &tree.root_node(),
            file_path,
            file_node_id,
            &mut symbols,
            &mut raw_edges,
        );

        ExtractResult { symbols, raw_edges }
    }
}

fn walk_node(
    source: &[u8],
    node: &tree_sitter::Node,
    file_path: &Path,
    parent_id: NodeId,
    symbols: &mut Vec<SymbolNode>,
    raw_edges: &mut Vec<RawEdge>,
) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "function_item" => {
                if let Some(sym) = extract_function(source, &child, file_path, parent_id) {
                    let id = sym.id;
                    let line = child.start_position().row as u32;
                    symbols.push(sym);
                    raw_edges.push(RawEdge {
                        source: parent_id,
                        kind: EdgeKind::Contains,
                        target_name: id.to_string(),
                        target_module: None,
                        source_line: line,
                    });
                    extract_calls(source, &child, id, raw_edges);
                }
            }
            "struct_item" => {
                if let Some(sym) = extract_struct(source, &child, file_path, parent_id) {
                    let id = sym.id;
                    let line = child.start_position().row as u32;
                    symbols.push(sym);
                    raw_edges.push(RawEdge {
                        source: parent_id,
                        kind: EdgeKind::Contains,
                        target_name: id.to_string(),
                        target_module: None,
                        source_line: line,
                    });
                    extract_fields(source, &child, file_path, id, symbols, raw_edges);
                }
            }
            "enum_item" => {
                if let Some(sym) = extract_enum(source, &child, file_path, parent_id) {
                    symbols.push(sym);
                }
            }
            "trait_item" => {
                if let Some(sym) = extract_trait(source, &child, file_path, parent_id) {
                    let id = sym.id;
                    symbols.push(sym);
                    walk_node(source, &child, file_path, id, symbols, raw_edges);
                }
            }
            "impl_item" => {
                extract_impl(source, &child, file_path, parent_id, symbols, raw_edges);
            }
            "use_declaration" => {
                extract_use(source, &child, file_path, parent_id, symbols, raw_edges);
            }
            "mod_item" => {
                if let Some(sym) = extract_module(source, &child, file_path, parent_id) {
                    let id = sym.id;
                    symbols.push(sym);
                    walk_node(source, &child, file_path, id, symbols, raw_edges);
                }
            }
            "const_item" | "static_item" => {
                if let Some(name_node) = child_by_field(&child, "name") {
                    let name = node_text(source, &name_node);
                    let kind = if child.kind() == "const_item" {
                        SymbolKind::Constant
                    } else {
                        SymbolKind::Static
                    };
                    let id = NodeId::new(
                        &file_path.to_string_lossy(),
                        name,
                        kind,
                        child.start_position().row as u32,
                    );
                    symbols.push(SymbolNode {
                        id,
                        name: name.to_string(),
                        kind,
                        file_path: file_path.to_path_buf(),
                        line_range: (
                            child.start_position().row as u32,
                            child.end_position().row as u32,
                        ),
                        signature: Some(get_line_text(source, child.start_position().row)),
                        doc_comment: extract_preceding_doc_comment(source, &child),
                        visibility: extract_visibility(&child, source),
                        language: Language::Rust,
                        parent: Some(parent_id),
                    });
                }
            }
            "type_item" => {
                if let Some(name_node) = child_by_field(&child, "name") {
                    let name = node_text(source, &name_node);
                    let id = NodeId::new(
                        &file_path.to_string_lossy(),
                        name,
                        SymbolKind::TypeAlias,
                        child.start_position().row as u32,
                    );
                    symbols.push(SymbolNode {
                        id,
                        name: name.to_string(),
                        kind: SymbolKind::TypeAlias,
                        file_path: file_path.to_path_buf(),
                        line_range: (
                            child.start_position().row as u32,
                            child.end_position().row as u32,
                        ),
                        signature: Some(get_line_text(source, child.start_position().row)),
                        doc_comment: extract_preceding_doc_comment(source, &child),
                        visibility: extract_visibility(&child, source),
                        language: Language::Rust,
                        parent: Some(parent_id),
                    });
                }
            }
            _ => {
                // Recurse into other nodes to find nested items
                walk_node(source, &child, file_path, parent_id, symbols, raw_edges);
            }
        }
    }
}

fn extract_function(
    source: &[u8],
    node: &tree_sitter::Node,
    file_path: &Path,
    parent_id: NodeId,
) -> Option<SymbolNode> {
    let name_node = child_by_field(node, "name")?;
    let name = node_text(source, &name_node);
    let file_str = file_path.to_string_lossy();

    let signature = build_fn_signature(source, node, name);

    Some(SymbolNode {
        id: NodeId::new(&file_str, name, SymbolKind::Function, node.start_position().row as u32),
        name: name.to_string(),
        kind: SymbolKind::Function,
        file_path: file_path.to_path_buf(),
        line_range: (
            node.start_position().row as u32,
            node.end_position().row as u32,
        ),
        signature: Some(signature),
        doc_comment: extract_preceding_doc_comment(source, node),
        visibility: extract_visibility(node, source),
        language: Language::Rust,
        parent: Some(parent_id),
    })
}

fn extract_struct(
    source: &[u8],
    node: &tree_sitter::Node,
    file_path: &Path,
    parent_id: NodeId,
) -> Option<SymbolNode> {
    let name_node = child_by_field(node, "name")?;
    let name = node_text(source, &name_node);

    Some(SymbolNode {
        id: NodeId::new(
            &file_path.to_string_lossy(),
            name,
            SymbolKind::Struct,
            node.start_position().row as u32,
        ),
        name: name.to_string(),
        kind: SymbolKind::Struct,
        file_path: file_path.to_path_buf(),
        line_range: (
            node.start_position().row as u32,
            node.end_position().row as u32,
        ),
        signature: Some(format!("struct {name}")),
        doc_comment: extract_preceding_doc_comment(source, node),
        visibility: extract_visibility(node, source),
        language: Language::Rust,
        parent: Some(parent_id),
    })
}

fn extract_enum(
    source: &[u8],
    node: &tree_sitter::Node,
    file_path: &Path,
    parent_id: NodeId,
) -> Option<SymbolNode> {
    let name_node = child_by_field(node, "name")?;
    let name = node_text(source, &name_node);

    Some(SymbolNode {
        id: NodeId::new(
            &file_path.to_string_lossy(),
            name,
            SymbolKind::Enum,
            node.start_position().row as u32,
        ),
        name: name.to_string(),
        kind: SymbolKind::Enum,
        file_path: file_path.to_path_buf(),
        line_range: (
            node.start_position().row as u32,
            node.end_position().row as u32,
        ),
        signature: Some(format!("enum {name}")),
        doc_comment: extract_preceding_doc_comment(source, node),
        visibility: extract_visibility(node, source),
        language: Language::Rust,
        parent: Some(parent_id),
    })
}

fn extract_trait(
    source: &[u8],
    node: &tree_sitter::Node,
    file_path: &Path,
    parent_id: NodeId,
) -> Option<SymbolNode> {
    let name_node = child_by_field(node, "name")?;
    let name = node_text(source, &name_node);

    Some(SymbolNode {
        id: NodeId::new(
            &file_path.to_string_lossy(),
            name,
            SymbolKind::Trait,
            node.start_position().row as u32,
        ),
        name: name.to_string(),
        kind: SymbolKind::Trait,
        file_path: file_path.to_path_buf(),
        line_range: (
            node.start_position().row as u32,
            node.end_position().row as u32,
        ),
        signature: Some(format!("trait {name}")),
        doc_comment: extract_preceding_doc_comment(source, node),
        visibility: extract_visibility(node, source),
        language: Language::Rust,
        parent: Some(parent_id),
    })
}

fn extract_module(
    source: &[u8],
    node: &tree_sitter::Node,
    file_path: &Path,
    parent_id: NodeId,
) -> Option<SymbolNode> {
    let name_node = child_by_field(node, "name")?;
    let name = node_text(source, &name_node);

    Some(SymbolNode {
        id: NodeId::new(
            &file_path.to_string_lossy(),
            name,
            SymbolKind::Module,
            node.start_position().row as u32,
        ),
        name: name.to_string(),
        kind: SymbolKind::Module,
        file_path: file_path.to_path_buf(),
        line_range: (
            node.start_position().row as u32,
            node.end_position().row as u32,
        ),
        signature: Some(format!("mod {name}")),
        doc_comment: extract_preceding_doc_comment(source, node),
        visibility: extract_visibility(node, source),
        language: Language::Rust,
        parent: Some(parent_id),
    })
}

fn extract_impl(
    source: &[u8],
    node: &tree_sitter::Node,
    file_path: &Path,
    parent_id: NodeId,
    symbols: &mut Vec<SymbolNode>,
    raw_edges: &mut Vec<RawEdge>,
) {
    // Get the type being implemented
    let type_node = match child_by_field(node, "type") {
        Some(n) => n,
        None => return,
    };
    let type_name = node_text(source, &type_node);

    // Check if this is a trait impl
    let trait_name = child_by_field(node, "trait").map(|n| node_text(source, &n).to_string());

    if let Some(ref trait_name) = trait_name {
        raw_edges.push(RawEdge {
            source: NodeId::new(
                &file_path.to_string_lossy(),
                type_name,
                SymbolKind::Struct,
                0,
            ),
            kind: EdgeKind::Implements,
            target_name: trait_name.clone(),
            target_module: None,
            source_line: node.start_position().row as u32,
        });
    }

    // Extract methods inside the impl block
    if let Some(body) = find_child_by_kind(node, "declaration_list") {
        let mut cursor = body.walk();
        for child in body.children(&mut cursor) {
            if child.kind() == "function_item" {
                if let Some(name_node) = child_by_field(&child, "name") {
                    let name = node_text(source, &name_node);
                    let method_id = NodeId::new(
                        &file_path.to_string_lossy(),
                        &format!("{type_name}::{name}"),
                        SymbolKind::Method,
                        child.start_position().row as u32,
                    );

                    let signature = build_fn_signature(source, &child, name);

                    symbols.push(SymbolNode {
                        id: method_id,
                        name: format!("{type_name}::{name}"),
                        kind: SymbolKind::Method,
                        file_path: file_path.to_path_buf(),
                        line_range: (
                            child.start_position().row as u32,
                            child.end_position().row as u32,
                        ),
                        signature: Some(signature),
                        doc_comment: extract_preceding_doc_comment(source, &child),
                        visibility: extract_visibility(&child, source),
                        language: Language::Rust,
                        parent: Some(parent_id),
                    });

                    extract_calls(source, &child, method_id, raw_edges);
                }
            }
        }
    }
}

fn extract_use(
    source: &[u8],
    node: &tree_sitter::Node,
    file_path: &Path,
    parent_id: NodeId,
    symbols: &mut Vec<SymbolNode>,
    raw_edges: &mut Vec<RawEdge>,
) {
    let use_text = node_text(source, node).trim().to_string();
    // Extract the path from "use foo::bar::Baz;"
    let import_path = use_text
        .strip_prefix("pub ")
        .unwrap_or(&use_text)
        .strip_prefix("use ")
        .unwrap_or(&use_text)
        .trim_end_matches(';')
        .to_string();

    let id = NodeId::new(
        &file_path.to_string_lossy(),
        &import_path,
        SymbolKind::Import,
        node.start_position().row as u32,
    );

    symbols.push(SymbolNode {
        id,
        name: import_path.clone(),
        kind: SymbolKind::Import,
        file_path: file_path.to_path_buf(),
        line_range: (
            node.start_position().row as u32,
            node.end_position().row as u32,
        ),
        signature: Some(use_text),
        doc_comment: None,
        visibility: extract_visibility(node, source),
        language: Language::Rust,
        parent: Some(parent_id),
    });

    // Target this file's own Import node by hex NodeId — see the note in
    // java.rs: name-based resolution fans a shared `use` path out to every
    // file's Import node, which is quadratic in file count.
    raw_edges.push(RawEdge {
        source: parent_id,
        kind: EdgeKind::Imports,
        target_name: id.to_string(),
        target_module: None,
        source_line: node.start_position().row as u32,
    });
}

fn extract_fields(
    source: &[u8],
    node: &tree_sitter::Node,
    file_path: &Path,
    parent_id: NodeId,
    symbols: &mut Vec<SymbolNode>,
    raw_edges: &mut Vec<RawEdge>,
) {
    if let Some(body) = find_child_by_kind(node, "field_declaration_list") {
        let mut cursor = body.walk();
        for child in body.children(&mut cursor) {
            if child.kind() == "field_declaration" {
                if let Some(name_node) = child_by_field(&child, "name") {
                    let name = node_text(source, &name_node);
                    let type_text = child_by_field(&child, "type")
                        .map(|t| node_text(source, &t).to_string());

                    let id = NodeId::new(
                        &file_path.to_string_lossy(),
                        &format!("{}.{name}", parent_id),
                        SymbolKind::Field,
                        child.start_position().row as u32,
                    );

                    symbols.push(SymbolNode {
                        id,
                        name: name.to_string(),
                        kind: SymbolKind::Field,
                        file_path: file_path.to_path_buf(),
                        line_range: (
                            child.start_position().row as u32,
                            child.end_position().row as u32,
                        ),
                        signature: type_text.clone(),
                        doc_comment: None,
                        visibility: extract_visibility(&child, source),
                        language: Language::Rust,
                        parent: Some(parent_id),
                    });

                    // Add type reference edge
                    if let Some(type_name) = type_text {
                        raw_edges.push(RawEdge {
                            source: id,
                            kind: EdgeKind::References,
                            target_name: type_name,
                            target_module: None,
                            source_line: child.start_position().row as u32,
                        });
                    }
                }
            }
        }
    }
}

fn extract_calls(
    source: &[u8],
    node: &tree_sitter::Node,
    parent_id: NodeId,
    raw_edges: &mut Vec<RawEdge>,
) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "call_expression" {
            if let Some(func) = child_by_field(&child, "function") {
                let call_target = node_text(source, &func);
                raw_edges.push(RawEdge {
                    source: parent_id,
                    kind: EdgeKind::Calls,
                    target_name: call_target.to_string(),
                    target_module: None,
                    source_line: child.start_position().row as u32,
                });
            }
        }
        // Recurse to find nested calls
        extract_calls(source, &child, parent_id, raw_edges);
    }
}

fn extract_visibility(node: &tree_sitter::Node, source: &[u8]) -> Visibility {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "visibility_modifier" {
            let text = node_text(source, &child);
            if text.starts_with("pub") {
                return Visibility::Public;
            }
        }
    }
    Visibility::Private
}

fn build_fn_signature(source: &[u8], node: &tree_sitter::Node, name: &str) -> String {
    let params = child_by_field(node, "parameters")
        .map(|p| node_text(source, &p).to_string())
        .unwrap_or_else(|| "()".to_string());

    let return_type = child_by_field(node, "return_type")
        .map(|r| format!(" -> {}", node_text(source, &r)))
        .unwrap_or_default();

    let vis = if extract_visibility(node, source) == Visibility::Public {
        "pub "
    } else {
        ""
    };

    format!("{vis}fn {name}{params}{return_type}")
}

fn get_line_text(source: &[u8], line: usize) -> String {
    let text = String::from_utf8_lossy(source);
    text.lines()
        .nth(line)
        .unwrap_or("")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extractor::LanguageExtractor;

    fn extract(src: &str) -> (Vec<SymbolNode>, Vec<RawEdge>) {
        let extractor = RustExtractor;
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&extractor.tree_sitter_language()).unwrap();
        let tree = parser.parse(src.as_bytes(), None).unwrap();
        let r = extractor.extract(src.as_bytes(), &tree, Path::new("test.rs"));
        (r.symbols, r.raw_edges)
    }

    fn find<'a>(syms: &'a [SymbolNode], name: &str) -> Option<&'a SymbolNode> {
        syms.iter().find(|s| s.name == name)
    }

    fn extract_at(src: &str, path: &str) -> (Vec<SymbolNode>, Vec<RawEdge>) {
        let extractor = RustExtractor;
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&extractor.tree_sitter_language()).unwrap();
        let tree = parser.parse(src.as_bytes(), None).unwrap();
        let r = extractor.extract(src.as_bytes(), &tree, Path::new(path));
        (r.symbols, r.raw_edges)
    }

    /// Regression: identical `use` paths in different files must not be able to
    /// resolve to each other (was quadratic in file count).
    #[test]
    fn import_edge_targets_own_node_not_shared_text() {
        let src = "use std::collections::HashMap;\npub fn f() {}\n";
        let (syms_a, edges_a) = extract_at(src, "a.rs");
        let (syms_b, edges_b) = extract_at(src, "b.rs");

        let imp = |s: &[SymbolNode]| {
            s.iter().find(|n| n.kind == SymbolKind::Import).cloned().expect("import node")
        };
        let edge = |e: &[RawEdge]| {
            e.iter().find(|x| x.kind == EdgeKind::Imports).cloned().expect("import edge")
        };
        let (imp_a, imp_b) = (imp(&syms_a), imp(&syms_b));
        let (edge_a, edge_b) = (edge(&edges_a), edge(&edges_b));

        assert_eq!(edge_a.target_name, imp_a.id.to_string());
        assert_eq!(edge_b.target_name, imp_b.id.to_string());
        assert_ne!(edge_a.target_name, edge_b.target_name);
        assert_eq!(imp_a.name, "std::collections::HashMap");
    }

    #[test]
    fn extracts_function() {
        let (syms, _) = extract("pub fn add(a: i32, b: i32) -> i32 { a + b }\n");
        let f = find(&syms, "add").expect("add missing");
        assert_eq!(f.kind, SymbolKind::Function);
        assert_eq!(f.visibility, Visibility::Public);
        assert_eq!(f.language, Language::Rust);
    }

    #[test]
    fn private_function_visibility() {
        let (syms, _) = extract("fn helper() {}\n");
        let f = find(&syms, "helper").expect("helper missing");
        assert_eq!(f.visibility, Visibility::Private);
    }

    #[test]
    fn extracts_struct_and_impl_method() {
        let src = "pub struct Point { x: f64, y: f64 }\nimpl Point { pub fn new() -> Self { Point { x: 0.0, y: 0.0 } } }\n";
        let (syms, _) = extract(src);
        assert!(find(&syms, "Point").map(|s| s.kind) == Some(SymbolKind::Struct));
        let m = find(&syms, "Point::new").expect("Point::new missing");
        assert_eq!(m.kind, SymbolKind::Method);
    }

    #[test]
    fn extracts_trait_with_implements_edge() {
        let src = "trait Greet { fn hello(&self); }\nstruct Dog;\nimpl Greet for Dog { fn hello(&self) {} }\n";
        let (syms, edges) = extract(src);
        assert!(find(&syms, "Greet").map(|s| s.kind) == Some(SymbolKind::Trait));
        let impl_edges: Vec<_> = edges.iter().filter(|e| e.kind == EdgeKind::Implements).collect();
        assert!(!impl_edges.is_empty(), "expected an IMPLEMENTS edge for Dog: Greet");
    }

    #[test]
    fn extracts_enum() {
        let (syms, _) = extract("pub enum Color { Red, Green, Blue }\n");
        assert_eq!(find(&syms, "Color").map(|s| s.kind), Some(SymbolKind::Enum));
    }

    #[test]
    fn emits_calls_edge() {
        let src = "fn helper() {}\nfn run() { helper(); }\n";
        let (syms, edges) = extract(src);
        let run = find(&syms, "run").expect("run missing");
        let calls: Vec<&str> = edges
            .iter()
            .filter(|e| e.source == run.id && e.kind == EdgeKind::Calls)
            .map(|e| e.target_name.as_str())
            .collect();
        assert!(calls.iter().any(|t| t.contains("helper")), "expected CALLS to helper, got: {:?}", calls);
    }

    #[test]
    fn extracts_doc_comment_on_function() {
        let src = "/// Adds two numbers together.\n/// Returns the sum.\nfn add(a: i32, b: i32) -> i32 { a + b }\n";
        let (syms, _) = extract(src);
        let f = find(&syms, "add").expect("add missing");
        let doc = f.doc_comment.as_deref().unwrap_or("");
        assert!(doc.contains("Adds two numbers"), "doc was: {doc:?}");
        assert!(doc.contains("Returns the sum"), "doc was: {doc:?}");
    }

    #[test]
    fn extracts_doc_comment_on_struct() {
        let src = "/// A point in 2D space.\npub struct Point { x: f64, y: f64 }\n";
        let (syms, _) = extract(src);
        let s = find(&syms, "Point").expect("Point missing");
        assert_eq!(s.doc_comment.as_deref(), Some("A point in 2D space."));
    }

    #[test]
    fn no_doc_comment_when_blank_line_separates() {
        let src = "/// Stale comment.\n\nfn add() {}\n";
        let (syms, _) = extract(src);
        let f = find(&syms, "add").expect("add missing");
        assert!(f.doc_comment.is_none(), "blank line should break the doc-comment chain, got: {:?}", f.doc_comment);
    }
}
