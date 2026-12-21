//! The subset of Go's text/template the prompt files use: {{.Field}},
//! {{if}}/{{else}}/{{end}}, {{range .List}}, has "tool" .Tools, and, not,
//! gt, and the {{- -}} trim markers. Values are inserted as text and never
//! parsed, so a stray {{ inside an instruction survives.

use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Str(String),
    Bool(bool),
    Int(i64),
    List(Vec<String>),
    StructList(Vec<Vec<(String, Val)>>),
}

impl Val {
    pub fn row(fields: Vec<(&str, Val)>) -> Val {
        Val::StructList(vec![fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect()])
    }
    pub fn push(&mut self, row: Val) {
        if let (Val::StructList(rows), Val::StructList(new)) = (self, row) {
            rows.extend(new);
        }
    }
}

impl Val {
    fn truthy(&self) -> bool {
        match self {
            Val::Str(s) => !s.is_empty(),
            Val::Bool(b) => *b,
            Val::Int(n) => *n != 0,
            Val::List(l) => !l.is_empty(),
            Val::StructList(rows) => !rows.is_empty(),
        }
    }

    fn text(&self) -> String {
        match self {
            Val::Str(s) => s.clone(),
            Val::Bool(b) => b.to_string(),
            Val::Int(n) => n.to_string(),
            Val::List(l) => l.join(", "),
            Val::StructList(_) => String::new(),
        }
    }
}

pub struct Context {
    vars: HashMap<String, Val>,
}

impl Context {
    pub fn new() -> Context {
        Context {
            vars: HashMap::new(),
        }
    }
    pub fn set(mut self, key: &str, v: Val) -> Context {
        self.vars.insert(key.to_string(), v);
        self
    }
    pub fn s(mut self, key: &str, v: impl Into<String>) -> Context {
        self.vars.insert(key.to_string(), Val::Str(v.into()));
        self
    }
    pub fn b(mut self, key: &str, v: bool) -> Context {
        self.vars.insert(key.to_string(), Val::Bool(v));
        self
    }
    pub fn n(mut self, key: &str, v: i64) -> Context {
        self.vars.insert(key.to_string(), Val::Int(v));
        self
    }
    pub fn list(mut self, key: &str, v: Vec<String>) -> Context {
        self.vars.insert(key.to_string(), Val::List(v));
        self
    }
    pub fn rows(mut self, key: &str, v: Vec<(String, String, usize)>) -> Context {
        let rows = v
            .into_iter()
            .map(|(name, role, slots)| {
                vec![
                    ("Name".to_string(), Val::Str(name)),
                    ("Role".to_string(), Val::Str(role)),
                    ("Slots".to_string(), Val::Int(slots as i64)),
                ]
            })
            .collect();
        self.vars.insert(key.to_string(), Val::StructList(rows));
        self
    }
}

#[derive(Debug)]
enum Node {
    Text(String),
    Var(String),
    If(Cond, Vec<Node>, Vec<Node>),
    Range(String, Vec<Node>),
}

#[derive(Debug, Clone)]
enum Cond {
    Field(String),
    Has(String, String),
    Not(Box<Cond>),
    And(Box<Cond>, Box<Cond>),
    Or(Box<Cond>, Box<Cond>),
    Gt(String, i64),
}

pub struct Template {
    nodes: Vec<Node>,
}

impl Template {
    pub fn parse(src: &str) -> Result<Template, String> {
        let mut p = Parser {
            src: src.as_bytes(),
            pos: 0,
        };
        let (nodes, marker) = p.nodes(false)?;
        if let Some(m) = marker {
            return Err(format!("unexpected {{{{{}}}}}", m));
        }
        Ok(Template { nodes })
    }

    pub fn render(&self, ctx: &Context) -> String {
        let mut out = String::new();
        render_nodes(&self.nodes, ctx, None, &mut out);
        out
    }
}

fn render_nodes(nodes: &[Node], ctx: &Context, dot: Option<&Dot>, out: &mut String) {
    for node in nodes {
        match node {
            Node::Text(t) => out.push_str(t),
            Node::Var(name) => {
                if name == "." {
                    if let Some(d) = dot {
                        match d {
                            Dot::Str(s) => out.push_str(s),
                            Dot::Fields(_) => {}
                        }
                    }
                } else {
                    let key = name.strip_prefix('.').unwrap_or(name);
                    if let Some(Dot::Fields(fields)) = dot {
                        if let Some(v) = fields.iter().find(|(k, _)| k == key).map(|(_, v)| v) {
                            out.push_str(&v.text());
                            continue;
                        }
                    }
                    if let Some(v) = ctx.vars.get(key) {
                        out.push_str(&v.text());
                    }
                }
            }
            Node::If(cond, yes, no) => {
                if eval_cond(cond, ctx) {
                    render_nodes(yes, ctx, dot, out);
                } else {
                    render_nodes(no, ctx, dot, out);
                }
            }
            Node::Range(field, body) => match ctx.vars.get(field) {
                Some(Val::List(items)) => {
                    for item in items {
                        render_nodes(body, ctx, Some(&Dot::Str(item.clone())), out);
                    }
                }
                Some(Val::StructList(rows)) => {
                    for row in rows {
                        let d = Dot::Fields(row.clone());
                        render_nodes(body, ctx, Some(&d), out);
                    }
                }
                _ => {}
            },
        }
    }
}

enum Dot {
    Str(String),
    Fields(Vec<(String, Val)>),
}

impl<'a> Dot {
    fn as_str(&'a self) -> &'a str {
        match self {
            Dot::Str(s) => s,
            Dot::Fields(_) => "",
        }
    }
}

impl Clone for Dot {
    fn clone(&self) -> Self {
        match self {
            Dot::Str(s) => Dot::Str(s.clone()),
            Dot::Fields(f) => Dot::Fields(f.clone()),
        }
    }
}

fn eval_cond(cond: &Cond, ctx: &Context) -> bool {
    match cond {
        Cond::Field(name) => ctx.vars.get(name).map(|v| v.truthy()).unwrap_or(false),
        Cond::Has(tool, field) => match ctx.vars.get(field) {
            Some(Val::List(items)) => items.iter().any(|n| n == tool),
            _ => false,
        },
        Cond::Not(inner) => !eval_cond(inner, ctx),
        Cond::And(a, b) => eval_cond(a, ctx) && eval_cond(b, ctx),
        Cond::Or(a, b) => eval_cond(a, ctx) || eval_cond(b, ctx),
        Cond::Gt(field, n) => match ctx.vars.get(field) {
            Some(Val::Int(v)) => v > n,
            _ => false,
        },
    }
}

struct Parser<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    /// Parse nodes until the closing marker when `in_block`; the marker name
    /// (else, end) is returned when one stopped the block.
    fn nodes(&mut self, in_block: bool) -> Result<(Vec<Node>, Option<String>), String> {
        let mut out: Vec<Node> = Vec::new();
        let mut text = String::new();
        while self.pos < self.src.len() {
            if self.src[self.pos..].starts_with(b"{{") {
                let open = self.pos;
                let mut end = open + 2;
                let trim_left = self.src.get(end) == Some(&b'-');
                if trim_left {
                    end += 1;
                }
                let close = find_close(&self.src[end..])
                    .ok_or_else(|| "unterminated template action".to_string())?
                    + end;
                let raw_action = String::from_utf8_lossy(&self.src[end..close]).to_string();
                let trim_right = raw_action.trim_end().ends_with('-');
                let mut action = raw_action.trim().to_string();
                if trim_right {
                    let cut = action.trim_end_matches('-');
                    action = cut.trim().to_string();
                }
                self.pos = close + 2;

                if action == "else" || action == "end" {
                    if trim_left {
                        trim_end(&mut text);
                    }
                    if !text.is_empty() {
                        out.push(Node::Text(std::mem::take(&mut text)));
                    }
                    if in_block {
                        return Ok((out, Some(action)));
                    }
                    return Err(format!("unexpected {{{{{}}}}}", action));
                }
                if trim_left {
                    trim_end(&mut text);
                }
                if !text.is_empty() {
                    out.push(Node::Text(std::mem::take(&mut text)));
                }
                if trim_right {
                    self.skip_ws();
                }
                if action.starts_with("if ") {
                    let cond = parse_cond(&action[3..])?;
                    let (yes, marker) = self.nodes(true)?;
                    let mut no = Vec::new();
                    match marker.as_deref() {
                        Some("else") => {
                            let (body, marker2) = self.nodes(true)?;
                            if marker2.as_deref() != Some("end") {
                                return Err("missing {{end}} for if".into());
                            }
                            no = body;
                        }
                        Some("end") => {}
                        _ => return Err("missing {{end}} for if".into()),
                    }
                    out.push(Node::If(cond, yes, no));
                } else if action.starts_with("range ") {
                    let field = action[6..].trim().trim_start_matches('.').to_string();
                    let (body, marker) = self.nodes(true)?;
                    if marker.as_deref() != Some("end") {
                        return Err("missing {{end}} for range".into());
                    }
                    out.push(Node::Range(field, body));
                } else if action.starts_with('.') {
                    out.push(Node::Var(action));
                } else {
                    return Err(format!("unsupported template action {{{{{}}}}}", action));
                }
            } else {
                text.push(self.src[self.pos] as char);
                self.pos += 1;
            }
        }
        if in_block {
            return Err("missing {{end}}".into());
        }
        if !text.is_empty() {
            out.push(Node::Text(text));
        }
        Ok((out, None))
    }

    fn skip_ws(&mut self) {
        while self.pos < self.src.len() && (self.src[self.pos] as char).is_whitespace() {
            self.pos += 1;
        }
    }
}

fn trim_end(text: &mut String) {
    let trimmed = text.trim_end().to_string();
    *text = trimmed;
}

fn find_close(src: &[u8]) -> Option<usize> {
    let mut i = 0;
    let mut quote = None;
    while i + 1 < src.len() {
        let b = src[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'}' && src[i + 1] == b'}' {
            return Some(i);
        } else if b == b'{' && src[i + 1] == b'{' && false {
            // Actions are a single level; nested braces do not occur.
        }
        i += 1;
    }
    None
}

fn parse_cond(text: &str) -> Result<Cond, String> {
    let mut tokens = tokenize(text)?;
    let cond = parse_or(&mut tokens)?;
    if !tokens.is_empty() {
        return Err(format!("trailing tokens in condition: {}", text));
    }
    Ok(cond)
}

fn tokenize(text: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '(' | ')' => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                out.push(c.to_string());
            }
            '"' => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                let mut val = String::new();
                for d in chars.by_ref() {
                    if d == '"' {
                        break;
                    }
                    val.push(d);
                }
                out.push(format!("\"{}\"", val));
            }
            c if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    if out.is_empty() {
        return Err("empty condition".into());
    }
    Ok(out)
}

fn parse_or(tokens: &mut Vec<String>) -> Result<Cond, String> {
    let mut left = parse_and(tokens)?;
    while tokens.first().map(|s| s.as_str()) == Some("or") {
        tokens.remove(0);
        let right = parse_and(tokens)?;
        left = Cond::Or(Box::new(left), Box::new(right));
    }
    Ok(left)
}

fn parse_and(tokens: &mut Vec<String>) -> Result<Cond, String> {
    let mut left = parse_atom(tokens)?;
    while tokens.first().map(|s| s.as_str()) == Some("and") {
        tokens.remove(0);
        let right = parse_atom(tokens)?;
        left = Cond::And(Box::new(left), Box::new(right));
    }
    Ok(left)
}

fn parse_atom(tokens: &mut Vec<String>) -> Result<Cond, String> {
    if tokens.is_empty() {
        return Err("condition ended early".into());
    }
    let tok = tokens.remove(0);
    match tok.as_str() {
        "(" => {
            let inner = parse_or(tokens)?;
            if tokens.first().map(|s| s.as_str()) != Some(")") {
                return Err("missing ) in condition".into());
            }
            tokens.remove(0);
            Ok(inner)
        }
        "not" => Ok(Cond::Not(Box::new(parse_atom(tokens)?))),
        "and" => {
            let a = parse_atom(tokens)?;
            let b = parse_atom(tokens)?;
            Ok(Cond::And(Box::new(a), Box::new(b)))
        }
        "or" => {
            let a = parse_atom(tokens)?;
            let b = parse_atom(tokens)?;
            Ok(Cond::Or(Box::new(a), Box::new(b)))
        }
        "has" => {
            if tokens.is_empty() {
                return Err("has needs a tool name".into());
            }
            let tool = tokens.remove(0).trim_matches('"').to_string();
            if tokens.is_empty() {
                return Err("has needs a tool list".into());
            }
            let field = tokens.remove(0).trim_start_matches('.').to_string();
            Ok(Cond::Has(tool, field))
        }
        "gt" => {
            if tokens.len() < 2 {
                return Err("gt needs two arguments".into());
            }
            let field = tokens.remove(0).trim_start_matches('.').to_string();
            let n = tokens
                .remove(0)
                .parse::<i64>()
                .map_err(|_| "gt needs a number".to_string())?;
            Ok(Cond::Gt(field, n))
        }
        other if other.starts_with('.') => Ok(Cond::Field(other[1..].to_string())),
        other => Err(format!("unknown condition token {}", other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_vars_and_if() {
        let t = Template::parse("Hi {{.Name}}{{if .More}}!{{else}}.{{end}}").unwrap();
        let ctx = Context::new().s("Name", "Ana").b("More", true);
        assert_eq!(t.render(&ctx), "Hi Ana!");
        let ctx = Context::new().s("Name", "Ana").b("More", false);
        assert_eq!(t.render(&ctx), "Hi Ana.");
    }

    #[test]
    fn renders_ranges_and_has() {
        let src = "{{if has \"write\" .Tools}}W{{end}}{{range .Recent}}- {{.}}\n{{end}}";
        let t = Template::parse(src).unwrap();
        let ctx = Context::new()
            .list("Tools", vec!["write".into()])
            .list("Recent", vec!["a".into(), "b".into()]);
        assert_eq!(t.render(&ctx), "W- a\n- b\n");
    }

    #[test]
    fn handles_and_not_gt_and_trim() {
        let t = Template::parse("{{- if and (not .Launcher) (gt .Slots 1)}}x{{end}}").unwrap();
        let ctx = Context::new().b("Launcher", false).n("Slots", 2);
        assert_eq!(t.render(&ctx), "x");
        let t = Template::parse("a\n{{- if .X }}b{{ end }}\n").unwrap();
        let ctx = Context::new().b("X", true);
        assert_eq!(t.render(&ctx), "ab\n");
    }

    #[test]
    fn values_are_not_parsed() {
        let t = Template::parse("{{.Inst}}\n").unwrap();
        let ctx = Context::new().s("Inst", "keep {{.X}} literal");
        assert_eq!(t.render(&ctx), "keep {{.X}} literal\n");
    }

    #[test]
    fn renders_dot_inside_range_only() {
        let t = Template::parse("{{range .Items}}[{{.}}]{{end}}").unwrap();
        let ctx = Context::new().list("Items", vec!["x".into()]);
        assert_eq!(t.render(&ctx), "[x]");
    }
}
