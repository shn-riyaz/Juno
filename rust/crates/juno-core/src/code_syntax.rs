//! Functions, classes and calls of Rust, TypeScript, JavaScript, Go and C# files, from their syntax trees (tree-sitter),
//! in the same shape code_index.rs gives Python's: search_code then finds whole functions by name, and says what calls
//! them. A file whose syntax is too broken to hold a definition is indexed in windows of lines, like any other language.

use tree_sitter::{Language, Node, Parser};

use crate::code_index::{join, leftover, window_chunks, windows, Chunk, MAX_FUNCTION_LINES};
use crate::code_search::split_lines;
use crate::extract::suffix;

/// Goes into a file's signature: a new number has these files read again.
pub const VERSION: &str = "syntax1";

#[derive(Clone, Copy, PartialEq)]
enum Lang {
    Rust,
    Script,
    Go,
    CSharp,
}

fn language(path: &str) -> Option<(Lang, Language)> {
    Some(match suffix(path).as_str() {
        ".rs" => (Lang::Rust, tree_sitter_rust::LANGUAGE.into()),
        ".ts" => (Lang::Script, tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
        ".tsx" => (Lang::Script, tree_sitter_typescript::LANGUAGE_TSX.into()),
        ".js" | ".jsx" | ".mjs" | ".cjs" => (Lang::Script, tree_sitter_javascript::LANGUAGE.into()),
        ".go" => (Lang::Go, tree_sitter_go::LANGUAGE.into()),
        ".cs" => (Lang::CSharp, tree_sitter_c_sharp::LANGUAGE.into()),
        _ => return None,
    })
}

/// The languages whose calls may reach each other: a call in Python never means a function in Go.
pub fn family(path: &str) -> &'static str {
    match suffix(path).as_str() {
        ".py" | ".pyw" => "python",
        ".rs" => "rust",
        ".ts" | ".tsx" | ".js" | ".jsx" | ".mjs" | ".cjs" => "script",
        ".go" => "go",
        ".cs" => "csharp",
        _ => "",
    }
}

pub fn supported(path: &str) -> bool {
    language(path).is_some()
}

struct Walk<'a> {
    lang: Lang,
    source: &'a str,
    lines: Vec<&'a str>,
    out: Vec<Chunk>,
    covered: Vec<(usize, usize)>,
}

enum Def<'t> {
    Function(String, Node<'t>),
    /// its name, and where its members are
    Class(String, Node<'t>),
    /// not a symbol itself: its name goes before its members' (a Rust impl)
    Owner(String, Node<'t>),
}

impl<'a> Walk<'a> {
    fn text(&self, node: Node) -> &'a str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    fn field(&self, node: Node, name: &str) -> String {
        node.child_by_field_name(name).map(|n| self.text(n).to_string()).unwrap_or_default()
    }

    /// A type's own name: 'Store' of '&mut store::Store<T>'.
    fn type_name(&self, node: Node) -> String {
        let text = self.text(node);
        let text = text.split(['<', '[']).next().unwrap_or(text);
        text.rsplit([':', '.', ' ', '&', '*', '(']).find(|p| !p.is_empty()).unwrap_or("").trim_matches(')').to_string()
    }

    fn definition<'t>(&self, node: Node<'t>) -> Option<Def<'t>> {
        let name = self.field(node, "name");
        let class = |name: String| (!name.is_empty()).then_some(Def::Class(name, node));
        let function = |name: String| (!name.is_empty()).then_some(Def::Function(name, node));
        match (self.lang, node.kind()) {
            (Lang::Rust, "function_item") => function(name),
            (Lang::Rust, "struct_item" | "enum_item" | "trait_item" | "union_item") => class(name),
            (Lang::Rust, "impl_item") => node.child_by_field_name("type").map(|t| Def::Owner(self.type_name(t), node)),
            (Lang::Script, "function_declaration" | "generator_function_declaration" | "method_definition") => function(name),
            (Lang::Script, "class_declaration" | "abstract_class_declaration" | "interface_declaration") => class(name),
            // const load = async () => {…}
            (Lang::Script, "variable_declarator" | "public_field_definition" | "field_definition") => {
                let value = node.child_by_field_name("value")?;
                let name = if name.is_empty() { self.field(node, "property") } else { name };
                matches!(value.kind(), "arrow_function" | "function_expression" | "generator_function").then(|| function(name)).flatten()
            }
            (Lang::Go, "function_declaration") => function(name),
            (Lang::Go, "method_declaration") => {
                let owner = node
                    .child_by_field_name("receiver")
                    .and_then(|r| r.named_child(0))
                    .and_then(|p| p.child_by_field_name("type"))
                    .map(|t| self.type_name(t))
                    .filter(|t| !t.is_empty());
                function(owner.map(|o| format!("{o}.{name}")).unwrap_or(name))
            }
            (Lang::Go, "type_spec") => class(name),
            (Lang::CSharp, "method_declaration" | "constructor_declaration" | "local_function_statement") => function(name),
            (Lang::CSharp, "class_declaration" | "struct_declaration" | "interface_declaration" | "record_declaration" | "enum_declaration") => class(name),
            _ => None,
        }
    }

    /// First and last line of a definition, with the comments and attributes right above it; and its own first line.
    fn place(&self, node: Node) -> (usize, usize, usize) {
        // 'export' and 'const' belong to what they introduce
        let mut outer = node;
        while let Some(parent) = outer.parent() {
            if matches!(parent.kind(), "export_statement" | "lexical_declaration" | "variable_declaration" | "type_declaration") && parent.start_position().row == outer.start_position().row {
                outer = parent;
            } else {
                break;
            }
        }
        let def_line = node.start_position().row + 1;
        let mut first = outer.start_position().row + 1;
        let mut above = outer.prev_sibling();
        while let Some(n) = above {
            let ends = n.end_position();
            let last_row = if ends.column == 0 && ends.row > n.start_position().row { ends.row } else { ends.row + 1 };
            if !(n.kind().contains("comment") || n.kind() == "attribute_item" || n.kind() == "decorator") || last_row + 1 < first {
                break;
            }
            first = first.min(n.start_position().row + 1);
            above = n.prev_sibling();
        }
        (first, node.end_position().row + 1, def_line)
    }

    fn visit(&mut self, node: Node, prefix: &str) {
        let mut cursor = node.walk();
        let children: Vec<Node> = node.named_children(&mut cursor).collect();
        for child in children {
            match self.definition(child) {
                Some(Def::Function(name, at)) => {
                    let (first, last, def_line) = self.place(at);
                    self.covered.push((first, last));
                    let symbol = format!("{prefix}{name}");
                    let (mut names, mut lines) = (vec![], vec![]);
                    self.calls(at, &mut names, &mut lines);
                    let mut parts = if last + 1 - first > MAX_FUNCTION_LINES {
                        let header = self.lines.get(def_line - 1).map(|l| l.trim_end()).unwrap_or("");
                        windows(&self.lines, first, last, &symbol, "function", Some(header), def_line)
                    } else {
                        let text = join(&self.lines, first, last);
                        vec![Chunk { start: first, end: last, symbol, kind: "function", text, def_line, calls: vec![], call_lines: vec![] }]
                    };
                    for part in &mut parts {
                        part.calls = names.clone();
                        part.call_lines = lines.clone();
                    }
                    self.out.extend(parts);
                }
                Some(Def::Class(name, at)) => {
                    let (first, last, def_line) = self.place(at);
                    self.covered.push((first, last));
                    let symbol = format!("{prefix}{name}");
                    let before = self.out.len();
                    self.visit(at, &format!("{symbol}."));
                    let members: Vec<(usize, String)> = self.out[before..].iter().map(|c| (c.start, c.symbol.clone())).collect();
                    let head = members.iter().map(|(start, _)| start.saturating_sub(1)).min().unwrap_or(last);
                    let end = head.min(first + MAX_FUNCTION_LINES - 1).max(first).min(last);
                    let mut text = join(&self.lines, first, end).trim_end().to_string();
                    let mut short: Vec<&str> = members.iter().map(|(_, s)| s.rsplit('.').next().unwrap_or(s)).collect();
                    short.dedup();
                    if !short.is_empty() {
                        text += &format!("\n    // members: {}", short.join(", "));
                    }
                    self.out.push(Chunk { start: first, end, symbol, kind: "class", text, def_line, calls: vec![], call_lines: vec![] });
                }
                Some(Def::Owner(name, at)) => {
                    let inner = if name.is_empty() { prefix.to_string() } else { format!("{prefix}{name}.") };
                    self.visit(at, &inner);
                }
                None => self.visit(child, prefix),
            }
        }
    }

    /// The calls inside ``node`` as 'name' or 'receiver.name' (the receiver's last part; 'self' for this object), each
    /// once, with the line of the first.
    fn calls(&self, node: Node, names: &mut Vec<String>, lines: &mut Vec<usize>) {
        let called = match node.kind() {
            "call_expression" | "invocation_expression" => node.child_by_field_name("function"),
            "new_expression" => node.child_by_field_name("constructor"),
            "object_creation_expression" => node.child_by_field_name("type"),
            _ => None,
        };
        if let Some(name) = called.and_then(|c| self.call_name(c)) {
            if !names.contains(&name) {
                names.push(name);
                lines.push(node.start_position().row + 1);
            }
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            self.calls(child, names, lines);
        }
    }

    fn call_name(&self, node: Node) -> Option<String> {
        let (receiver, name) = match node.kind() {
            "identifier" | "type_identifier" => return Some(self.text(node).to_string()),
            "generic_function" => return self.call_name(node.child_by_field_name("function")?),
            "generic_name" => return Some(self.type_name(node)),
            "scoped_identifier" => (node.child_by_field_name("path"), self.field(node, "name")),
            "field_expression" => (node.child_by_field_name("value"), self.field(node, "field")),
            "member_expression" => (node.child_by_field_name("object"), self.field(node, "property")),
            "selector_expression" => (node.child_by_field_name("operand"), self.field(node, "field")),
            "member_access_expression" => (node.child_by_field_name("expression"), self.field(node, "name")),
            _ => return None,
        };
        let name = name.split('<').next().unwrap_or("").to_string();
        if name.is_empty() {
            return None;
        }
        let receiver = match receiver {
            None => "?".to_string(),
            Some(r) => match r.kind() {
                "self" | "this" | "this_expression" => "self".to_string(),
                "identifier" | "type_identifier" | "scoped_identifier" | "crate" | "super" | "generic_type" => match self.type_name(r).as_str() {
                    "Self" | "this" => "self".to_string(),
                    "" => "?".to_string(),
                    other => other.to_string(),
                },
                "field_expression" | "member_expression" | "selector_expression" | "member_access_expression" => {
                    ["field", "property", "name"].iter().map(|f| self.field(r, f)).find(|t| !t.is_empty()).unwrap_or("?".into())
                }
                _ => "?".to_string(),
            },
        };
        Some(format!("{receiver}.{name}"))
    }
}

/// Code written by a build step: whole programs on a few endless lines. Its thousands of one-letter functions help nobody.
fn minified(source: &str) -> bool {
    let (mut long, mut all) = (0usize, 0usize);
    for line in source.lines() {
        all += line.len();
        if line.len() > 500 {
            long += line.len();
        }
    }
    all > 2000 && long * 2 > all
}

pub fn chunks(path: &str, source: &str) -> Vec<Chunk> {
    let Some((lang, grammar)) = language(path).filter(|_| !minified(source)) else { return window_chunks(source) };
    let mut parser = Parser::new();
    if parser.set_language(&grammar).is_err() {
        return window_chunks(source);
    }
    let Some(tree) = parser.parse(source, None) else { return window_chunks(source) };
    // tree-sitter counts '\n' only; a file with other line breaks would be off by lines
    let lines: Vec<&str> = source.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    if split_lines(source).len().abs_diff(lines.len()) > 1 {
        return window_chunks(source);
    }
    let mut walk = Walk { lang, source, lines, out: vec![], covered: vec![] };
    if too_deep(tree.root_node()) {
        return window_chunks(source);
    }
    walk.visit(tree.root_node(), "");
    if walk.out.is_empty() {
        return window_chunks(source);
    }
    let Walk { lines, mut out, covered, .. } = walk;
    let before = out.len();
    leftover(&lines, covered, &mut out);
    // what is left between definitions is often only 'impl X {' and '}'
    let mut at = 0;
    out.retain(|c| {
        at += 1;
        at <= before || c.text.chars().filter(|c| c.is_alphanumeric()).count() >= 24
    });
    out.sort_by_key(|c| (c.start, c.end));
    out
}

/// Generated files can nest thousands of levels; walking one by recursion could overflow the stack.
fn too_deep(root: Node) -> bool {
    const LIMIT: u32 = 400;
    let mut cursor = root.walk();
    loop {
        if cursor.depth() > LIMIT {
            return true;
        }
        if cursor.goto_first_child() || cursor.goto_next_sibling() {
            continue;
        }
        loop {
            if !cursor.goto_parent() {
                return false;
            }
            if cursor.goto_next_sibling() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(path: &str, source: &str) -> Vec<(String, &'static str, usize, usize, Vec<String>)> {
        chunks(path, source).into_iter().filter(|c| c.def_line > 0).map(|c| (c.symbol, c.kind, c.start, c.end, c.calls)).collect()
    }

    fn strings(calls: &[&str]) -> Vec<String> {
        calls.iter().map(|c| c.to_string()).collect()
    }

    #[test]
    fn rust_functions_methods_and_calls() {
        let source = "use std::io;\n\n/// Opens it.\n#[inline]\npub fn open(path: &str) -> Store {\n    let s = Store::new(path);\n    s.load();\n    helper::<u8>(1);\n    s\n}\n\npub struct Store {\n    size: u32,\n}\n\nimpl<T> Store {\n    fn new(p: &str) -> Self { Self::check(p) }\n    fn load(&self) { self.index.refresh(); self.check2() }\n}\n";
        assert_eq!(
            found("a.rs", source),
            [
                ("open".to_string(), "function", 3, 10, strings(&["Store.new", "s.load", "helper"])),
                ("Store".to_string(), "class", 12, 14, vec![]),
                ("Store.new".to_string(), "function", 17, 17, strings(&["self.check"])),
                ("Store.load".to_string(), "function", 18, 18, strings(&["index.refresh", "self.check2"])),
            ]
        );
    }

    #[test]
    fn scripts_go_and_csharp() {
        let ts = "export class Api {\n  private base = '';\n  async get(url: string) { return this.send(new Request(url)); }\n}\nexport const load = async () => {\n  const api = new Api();\n  await api.get('/x');\n};\nfunction plain() { load(); }\n";
        assert_eq!(
            found("a.ts", ts),
            [
                ("Api".to_string(), "class", 1, 2, vec![]),
                ("Api.get".to_string(), "function", 3, 3, strings(&["self.send", "Request"])),
                ("load".to_string(), "function", 5, 8, strings(&["Api", "api.get"])),
                ("plain".to_string(), "function", 9, 9, strings(&["load"])),
            ]
        );
        assert_eq!(found("a.jsx", "const App = () => <div>{draw()}</div>;\n")[0].4, strings(&["draw"]));
        let go = "package a\n\ntype Cache struct {\n\tn int\n}\n\n// Get finds it.\nfunc (c *Cache) Get(k string) int {\n\treturn lookup(c.store, k) + fmt.Sprint(k)\n}\n";
        assert_eq!(
            found("a.go", go),
            [("Cache".to_string(), "class", 3, 5, vec![]), ("Cache.Get".to_string(), "function", 7, 10, strings(&["lookup", "fmt.Sprint"]))]
        );
        let cs = "namespace A {\n  public class Mail {\n    public void Send(string to) {\n      this.Check(to);\n      var c = new Client();\n      c.Post<int>(to);\n    }\n  }\n}\n";
        assert_eq!(
            found("a.cs", cs),
            [("Mail".to_string(), "class", 2, 2, vec![]), ("Mail.Send".to_string(), "function", 3, 7, strings(&["self.Check", "Client", "c.Post"]))]
        );
    }

    #[test]
    fn broken_and_endless_files_fall_back() {
        assert!(chunks("a.rs", "%%% not rust at all %%%").iter().all(|c| c.kind == "block"));
        let deep = format!("const x = {}1{};", "[".repeat(5000), "]".repeat(5000));
        assert!(chunks("a.js", &deep).iter().all(|c| c.kind == "block"));
        assert!(chunks("a.go", "").is_empty());
        let bundle = "function a(b){return b+1}".repeat(400);
        assert!(chunks("a.js", &bundle).iter().all(|c| c.kind == "block"), "a minified bundle");
    }
}
