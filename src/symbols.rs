//! Heuristic, language-agnostic "go to definition" / "find usages".
//!
//! All whole-word occurrences are collected with `git grep -w`; each hit is
//! then classified as a definition using a set of patterns covering the
//! common declaration syntaxes (Rust, Go, Python, JS/TS, Java/Kotlin/C#,
//! C/C++, Swift, Ruby, PHP, Lua, Elixir, Scala, shell, ...).

use regex::Regex;
use std::sync::OnceLock;

static IDENT: OnceLock<Regex> = OnceLock::new();

fn ident_re() -> &'static Regex {
    IDENT.get_or_init(|| Regex::new(r"[A-Za-z_$][A-Za-z0-9_$]*").unwrap())
}

/// Identifiers on a line as byte ranges, skipping obvious language keywords.
pub fn identifiers(line: &str) -> Vec<(usize, usize)> {
    ident_re()
        .find_iter(line)
        .filter(|m| m.as_str().len() > 1 && !is_keyword(m.as_str()))
        .map(|m| (m.start(), m.end()))
        .collect()
}

/// Index of the identifier most likely to be interesting on a line: the first
/// one that is called or declared (`foo(`, `foo!(`, `fn foo`, `class Foo`),
/// otherwise the first one.
pub fn preferred(line: &str, ids: &[(usize, usize)]) -> usize {
    for (i, &(_, b)) in ids.iter().enumerate() {
        let rest = line[b..].trim_start();
        if rest.starts_with('(') || rest.starts_with("!(") || rest.starts_with('<') && i > 0 {
            return i;
        }
    }
    0
}

fn is_keyword(w: &str) -> bool {
    matches!(
        w,
        "fn" | "let"
            | "mut"
            | "pub"
            | "use"
            | "mod"
            | "impl"
            | "struct"
            | "enum"
            | "trait"
            | "type"
            | "const"
            | "static"
            | "return"
            | "if"
            | "else"
            | "for"
            | "while"
            | "loop"
            | "match"
            | "in"
            | "as"
            | "def"
            | "class"
            | "import"
            | "from"
            | "func"
            | "function"
            | "var"
            | "val"
            | "new"
            | "this"
            | "self"
            | "Self"
            | "true"
            | "false"
            | "null"
            | "nil"
            | "None"
            | "True"
            | "False"
            | "public"
            | "private"
            | "protected"
            | "void"
            | "int"
            | "async"
            | "await"
            | "where"
            | "crate"
            | "super"
            | "package"
            | "interface"
            | "export"
            | "default"
            | "case"
            | "switch"
            | "break"
            | "continue"
            | "try"
            | "catch"
            | "throw"
            | "throws"
            | "extends"
            | "implements"
            | "do"
            | "end"
            | "then"
            | "elif"
            | "not"
            | "and"
            | "or"
            | "is"
            | "with"
            | "yield"
            | "lambda"
            | "pass"
            | "go"
            | "defer"
            | "chan"
            | "map"
            | "string"
            | "bool"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "isize"
            | "f32"
            | "f64"
            | "char"
            | "str"
            | "dyn"
            | "ref"
            | "move"
            | "unsafe"
            | "extern"
            | "override"
            | "virtual"
            | "final"
            | "abstract"
            | "readonly"
            | "undefined"
            | "typeof"
            | "of"
    )
}

pub struct Classifier {
    keyword: Regex,
    go_method: Regex,
    c_like: Regex,
    js_method: Regex,
    assign_fn: Regex,
    shell_fn: Regex,
}

impl Classifier {
    pub fn new(name: &str) -> Self {
        let n = regex::escape(name);
        let kw = r"fn|def|defp|defmodule|defmacro|func|function|fun|class|struct|enum|trait|interface|type|typedef|union|module|mod|impl(?:<[^>]*>)?|macro_rules!|protocol|object|record|const|let|var|val|static|package|namespace|sub|proc|alias|extension|actor|data|newtype|signature";
        Classifier {
            // `fn foo`, `class Foo`, `impl Trait for Foo`, `local function foo`, `case class Foo`, `pub(crate) struct Foo`
            keyword: Regex::new(&format!(
                r"(?:^|[^A-Za-z0-9_$.])(?:{kw})\s+(?:mut\s+|[A-Za-z0-9_:<>, ]+\s+for\s+|\*\s*|&\s*)?{n}(?:[^A-Za-z0-9_$]|$)"
            ))
            .unwrap(),
            // Go: `func (r *Recv) Name(`
            go_method: Regex::new(&format!(r"^\s*func\s*\([^)]*\)\s*{n}\s*[\[(]")).unwrap(),
            // C/C++/Java/C#/Kotlin-ish: `static int name(` / `public Foo<Bar> name(` / `Foo::name(`
            c_like: Regex::new(&format!(
                r"^\s*(?:[A-Za-z_][A-Za-z0-9_:<>,\[\]]*[\s\*&]+)+(?:[A-Za-z_][A-Za-z0-9_]*::)*[\*&]*{n}\s*\("
            ))
            .unwrap(),
            // JS/TS class methods: `async name(a, b) {`
            js_method: Regex::new(&format!(
                r"^\s*(?:(?:public|private|protected|static|async|get|set|override|readonly)\s+)*{n}\s*(?:<[^>]*>)?\s*\([^)]*\)\s*(?::[^={{]*)?\{{"
            ))
            .unwrap(),
            // `name = function`, `name: (a) =>`, `exports.name = `, `self.name = lambda`
            assign_fn: Regex::new(&format!(
                r"(?:^|[\s.]){n}\s*(?:=|:)\s*(?:async\s+)?(?:function\b|\([^)]*\)\s*=>|[A-Za-z_$][A-Za-z0-9_$]*\s*=>|lambda\b)"
            ))
            .unwrap(),
            // shell: `name() {`
            shell_fn: Regex::new(&format!(r"^\s*{n}\s*\(\)\s*\{{")).unwrap(),
        }
    }

    pub fn is_definition(&self, line: &str) -> bool {
        if self.keyword.is_match(line)
            || self.go_method.is_match(line)
            || self.assign_fn.is_match(line)
            || self.shell_fn.is_match(line)
        {
            return true;
        }
        if self.js_method.is_match(line) && !starts_with_control(line) {
            return true;
        }
        if self.c_like.is_match(line) && !starts_with_control(line) {
            let t = line.trim_end();
            // Calls and prototypes end with ';'; definitions open a body (or continue on the next line).
            return !t.ends_with(';');
        }
        false
    }
}

fn starts_with_control(line: &str) -> bool {
    let first = line.trim_start().split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("");
    matches!(
        first,
        "return"
            | "if"
            | "else"
            | "while"
            | "for"
            | "switch"
            | "case"
            | "new"
            | "throw"
            | "await"
            | "yield"
            | "delete"
            | "sizeof"
            | "do"
            | "catch"
            | "echo"
            | "print"
            | "printf"
            | "assert"
            | "not"
            | "and"
            | "or"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(name: &str, line: &str) -> bool {
        Classifier::new(name).is_definition(line)
    }

    #[test]
    fn definitions() {
        assert!(def("parse", "pub fn parse(output: &[u8]) -> Vec<FileDiff> {"));
        assert!(def("parse", "    pub(crate) async fn parse<T>(x: T) {"));
        assert!(def("Repo", "pub struct Repo {"));
        assert!(def("Repo", "impl Repo {"));
        assert!(def("Repo", "impl<'a> Display for Repo {"));
        assert!(def("load", "def load(self, path):"));
        assert!(def("Load", "func (r *Repo) Load(ctx context.Context) error {"));
        assert!(def("Load", "func Load() {"));
        assert!(def("render", "  async render(props) {"));
        assert!(def("render", "export const render = (x) => {"));
        assert!(def("handler", "module.exports.handler = async function(ev) {"));
        assert!(def("compute", "static int compute(int a, int b)"));
        assert!(def("compute", "public List<String> compute(Map<String, Integer> m) {"));
        assert!(def("compute", "void Foo::compute(int a) {"));
        assert!(def("build", "build() {"));
        assert!(def("Thing", "export interface Thing {"));
    }

    #[test]
    fn usages_are_not_definitions() {
        assert!(!def("parse", "    let files = parse(&out);"));
        assert!(!def("parse", "    return parse(x)"));
        assert!(!def("compute", "  int r = compute(1, 2);"));
        assert!(!def("compute", "  if (compute(1, 2)) {"));
        assert!(!def("Repo", "use crate::git::Repo;"));
        assert!(!def("load", "obj.load(path)"));
        assert!(!def("compute", "int compute(int a);"));
    }

    #[test]
    fn idents() {
        let l = "let files = diff::parse(&out);";
        let words: Vec<&str> = identifiers(l).iter().map(|(a, b)| &l[*a..*b]).collect();
        assert_eq!(words, vec!["files", "diff", "parse", "out"]);
    }
}
