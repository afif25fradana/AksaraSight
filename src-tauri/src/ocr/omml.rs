use std::borrow::Cow;

use quick_xml::Writer;
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event as XmlEvent};

pub const MAX_OMML_INPUT_BYTES: usize = 8192;
pub const MAX_OMML_DEPTH: usize = 32;

#[derive(Debug)]
pub enum OmmlWriteError {
    Fallback,
    Io(std::io::Error),
}

impl From<std::io::Error> for OmmlWriteError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

/// Two-phase atomic converter: parses and validates `latex` before writing any bytes to `w`.
/// Returns `Err(OmmlWriteError::Fallback)` with zero bytes written on unsupported macros,
/// malformed syntax, empty input, or depth/size cap violations.
pub fn write_omml(
    w: &mut Writer<Vec<u8>>,
    latex: &str,
    display: bool,
) -> Result<(), OmmlWriteError> {
    if latex.len() > MAX_OMML_INPUT_BYTES || latex.trim().is_empty() {
        return Err(OmmlWriteError::Fallback);
    }

    let mut parser = Parser::new(latex);
    let nodes = parser.parse_all().map_err(|_| OmmlWriteError::Fallback)?;
    if nodes.is_empty() {
        return Err(OmmlWriteError::Fallback);
    }

    if display {
        w.write_event(XmlEvent::Start(BytesStart::new("m:oMathPara")))?;
        w.write_event(XmlEvent::Start(BytesStart::new("m:oMathParaPr")))?;
        let mut jc = BytesStart::new("m:jc");
        jc.push_attribute(("m:val", "center"));
        w.write_event(XmlEvent::Empty(jc))?;
        w.write_event(XmlEvent::End(BytesEnd::new("m:oMathParaPr")))?;
    }

    w.write_event(XmlEvent::Start(BytesStart::new("m:oMath")))?;
    write_nodes(w, &nodes)?;
    w.write_event(XmlEvent::End(BytesEnd::new("m:oMath")))?;

    if display {
        w.write_event(XmlEvent::End(BytesEnd::new("m:oMathPara")))?;
    }

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunStyle {
    Default,
    Plain,
    Bold,
    Italic,
    Normal,
    Script,
    DoubleStruck,
}

#[derive(Debug, Clone)]
enum Node {
    Run(String, RunStyle),
    Frac {
        num: Vec<Node>,
        den: Vec<Node>,
        no_bar: bool,
    },
    Rad {
        deg: Option<Vec<Node>>,
        base: Vec<Node>,
    },
    Sup {
        base: Vec<Node>,
        sup: Vec<Node>,
    },
    Sub {
        base: Vec<Node>,
        sub: Vec<Node>,
    },
    SubSup {
        base: Vec<Node>,
        sub: Vec<Node>,
        sup: Vec<Node>,
    },
    Nary {
        chr: &'static str,
        lim_loc: &'static str,
        sub: Option<Vec<Node>>,
        sup: Option<Vec<Node>>,
        expr: Vec<Node>,
    },
    Delim {
        beg: String,
        end: String,
        body: Vec<Node>,
    },
    Acc {
        chr: &'static str,
        base: Vec<Node>,
    },
    Bar {
        pos: &'static str,
        base: Vec<Node>,
    },
    Matrix {
        rows: Vec<Vec<Vec<Node>>>,
    },
    LimLow {
        base: Vec<Node>,
        lim: Vec<Node>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopAt {
    Eof,
    CloseBrace,
    RightDelim,
    EndEnv,
    SubstackRow,
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
    depth: usize,
    style_override: Option<RunStyle>,
}

type Scripts = (Option<Vec<Node>>, Option<Vec<Node>>);

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            depth: 0,
            style_override: None,
        }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn skip_ws(&mut self) {
        while let Some(c) = self.peek() {
            if c.is_whitespace() {
                self.pos += c.len_utf8();
            } else {
                break;
            }
        }
    }

    fn enter_depth(&mut self) -> Result<(), ()> {
        if self.depth >= MAX_OMML_DEPTH {
            return Err(());
        }
        self.depth += 1;
        Ok(())
    }

    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn parse_all(&mut self) -> Result<Vec<Node>, ()> {
        let nodes = self.parse_seq(StopAt::Eof)?;
        self.skip_ws();
        if self.pos != self.src.len() {
            return Err(());
        }
        Ok(nodes)
    }

    fn parse_seq(&mut self, stop: StopAt) -> Result<Vec<Node>, ()> {
        self.enter_depth()?;
        let result = self.parse_seq_inner(stop);
        self.leave_depth();
        result
    }

    fn parse_seq_inner(&mut self, stop: StopAt) -> Result<Vec<Node>, ()> {
        let mut nodes = Vec::new();
        loop {
            self.skip_ws();
            let Some(c) = self.peek() else {
                return match stop {
                    StopAt::Eof => Ok(nodes),
                    _ => Err(()),
                };
            };

            match c {
                '}' => {
                    return match stop {
                        StopAt::CloseBrace => {
                            self.bump();
                            Ok(nodes)
                        }
                        StopAt::SubstackRow => Ok(nodes),
                        _ => Err(()),
                    };
                }
                '&' if stop == StopAt::EndEnv => return Ok(nodes),
                '\\' => {
                    if stop == StopAt::RightDelim && self.starts_with_cmd("right") {
                        return Ok(nodes);
                    }
                    if (stop == StopAt::EndEnv && self.starts_with_cmd("end"))
                        || (matches!(stop, StopAt::EndEnv | StopAt::SubstackRow)
                            && self.rest().starts_with(r"\\"))
                    {
                        return Ok(nodes);
                    }
                    let node = self.parse_atom_with_scripts(stop)?;
                    nodes.extend(node);
                }
                '^' | '_' => {
                    let (sub, sup) = self.parse_scripts()?;
                    let base = vec![Node::Run("\u{200B}".to_string(), RunStyle::Plain)];
                    let node = self.build_script_node(base, sub, sup)?;
                    nodes.extend(node);
                }
                _ => {
                    let node = self.parse_atom_with_scripts(stop)?;
                    nodes.extend(node);
                }
            }
        }
    }

    fn starts_with_cmd(&self, name: &str) -> bool {
        let rest = self.rest();
        let Some(after_slash) = rest.strip_prefix('\\') else {
            return false;
        };
        let Some(after_name) = after_slash.strip_prefix(name) else {
            return false;
        };
        !after_name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
    }

    fn build_script_node(
        &self,
        base: Vec<Node>,
        sub: Option<Vec<Node>>,
        sup: Option<Vec<Node>>,
    ) -> Result<Vec<Node>, ()> {
        if sub.is_none() && sup.is_none() {
            return Ok(base);
        }

        // `\lim_{x \to 0}` uses `<m:limLow>` when only a subscript is present.
        if sup.is_none()
            && let Some(sub_nodes) = sub
        {
            if matches!(
                base.as_slice(),
                [Node::Run(s, RunStyle::Plain)] if s == "lim" || s == "max" || s == "min"
            ) {
                return Ok(vec![Node::LimLow {
                    base,
                    lim: sub_nodes,
                }]);
            }
            return Ok(vec![Node::Sub {
                base,
                sub: sub_nodes,
            }]);
        }

        let node = match (sub, sup) {
            (Some(sub), Some(sup)) => Node::SubSup { base, sub, sup },
            (None, Some(sup)) => Node::Sup { base, sup },
            _ => return Ok(base),
        };
        Ok(vec![node])
    }

    fn parse_atom_with_scripts(&mut self, stop: StopAt) -> Result<Vec<Node>, ()> {
        let base = self.parse_atom(stop)?;

        // N-ary operators consume their own limits and integrand inside `parse_command`.
        if matches!(base.as_slice(), [Node::Nary { .. }]) {
            return Ok(base);
        }

        let (sub, sup) = self.parse_scripts()?;
        if sub.is_none() && sup.is_none() {
            return Ok(base);
        }

        let base = if base.is_empty() {
            vec![Node::Run("\u{200B}".to_string(), RunStyle::Plain)]
        } else {
            base
        };
        self.build_script_node(base, sub, sup)
    }

    fn parse_scripts(&mut self) -> Result<Scripts, ()> {
        let mut sub = None;
        let mut sup = None;
        loop {
            self.skip_ws();
            match self.peek() {
                Some('_') => {
                    if sub.is_some() {
                        return Err(());
                    }
                    self.bump();
                    sub = Some(self.parse_arg()?);
                }
                Some('^') => {
                    if sup.is_some() {
                        return Err(());
                    }
                    self.bump();
                    sup = Some(self.parse_arg()?);
                }
                _ => break,
            }
        }
        Ok((sub, sup))
    }

    fn parse_arg(&mut self) -> Result<Vec<Node>, ()> {
        self.skip_ws();
        match self.peek() {
            Some('{') => {
                self.bump();
                self.parse_seq(StopAt::CloseBrace)
            }
            Some(_) => self.parse_atom(StopAt::Eof),
            None => Err(()),
        }
    }

    fn parse_styled_arg(&mut self, style: RunStyle) -> Result<Vec<Node>, ()> {
        let prev = self.style_override;
        self.style_override = Some(style);
        let res = self.parse_arg();
        self.style_override = prev;
        res
    }

    fn parse_atom(&mut self, stop: StopAt) -> Result<Vec<Node>, ()> {
        self.skip_ws();
        let Some(c) = self.peek() else {
            return Err(());
        };
        match c {
            '{' => {
                self.bump();
                self.parse_seq(StopAt::CloseBrace)
            }
            '}' | '^' | '_' => Err(()),
            '\\' => self.parse_command(stop),
            _ => {
                self.bump();
                let style = self.style_override.unwrap_or_else(|| char_run_style(c));
                Ok(vec![Node::Run(c.to_string(), style)])
            }
        }
    }

    fn read_command_name(&mut self) -> Result<&'a str, ()> {
        if self.bump() != Some('\\') {
            return Err(());
        }
        let start = self.pos;
        let Some(first) = self.peek() else {
            return Err(());
        };
        if first.is_ascii_alphabetic() {
            while let Some(c) = self.peek() {
                if c.is_ascii_alphabetic() {
                    self.pos += c.len_utf8();
                } else {
                    break;
                }
            }
        } else {
            self.pos += first.len_utf8();
        }
        Ok(&self.src[start..self.pos])
    }

    fn parse_command(&mut self, stop: StopAt) -> Result<Vec<Node>, ()> {
        self.enter_depth()?;
        let res = self.parse_command_inner(stop);
        self.leave_depth();
        res
    }

    fn parse_command_inner(&mut self, stop: StopAt) -> Result<Vec<Node>, ()> {
        let cmd = self.read_command_name()?;

        match cmd {
            "frac" | "dfrac" | "tfrac" => {
                let num = self.parse_arg()?;
                let den = self.parse_arg()?;
                Ok(vec![Node::Frac {
                    num,
                    den,
                    no_bar: false,
                }])
            }
            "binom" => {
                let num = self.parse_arg()?;
                let den = self.parse_arg()?;
                Ok(vec![Node::Delim {
                    beg: "(".to_owned(),
                    end: ")".to_owned(),
                    body: vec![Node::Frac {
                        num,
                        den,
                        no_bar: true,
                    }],
                }])
            }
            "sqrt" => {
                self.skip_ws();
                let deg = if self.peek() == Some('[') {
                    self.bump();
                    Some(self.parse_bracket_arg()?)
                } else {
                    None
                };
                let base = self.parse_arg()?;
                Ok(vec![Node::Rad { deg, base }])
            }
            "left" => {
                let beg = self.parse_delimiter()?;
                let body = self.parse_seq(StopAt::RightDelim)?;
                if !self.starts_with_cmd("right") {
                    return Err(());
                }
                let _ = self.read_command_name()?;
                let end = self.parse_delimiter()?;
                Ok(vec![Node::Delim { beg, end, body }])
            }
            "right" => Err(()),
            "begin" => self.parse_environment(),
            "end" => Err(()),
            "substack" => self.parse_substack(),
            "text" => {
                let raw = self.parse_raw_text_group()?;
                Ok(vec![Node::Run(raw, RunStyle::Normal)])
            }
            "mathrm" | "operatorname" => self.parse_styled_arg(RunStyle::Plain),
            "mathbf" => self.parse_styled_arg(RunStyle::Bold),
            "mathit" => self.parse_styled_arg(RunStyle::Italic),
            "mathcal" => self.parse_styled_arg(RunStyle::Script),
            "mathbb" => self.parse_styled_arg(RunStyle::DoubleStruck),
            "overline" => Ok(vec![Node::Bar {
                pos: "top",
                base: self.parse_arg()?,
            }]),
            "underline" => Ok(vec![Node::Bar {
                pos: "bot",
                base: self.parse_arg()?,
            }]),
            "hat" => Ok(vec![Node::Acc {
                chr: "\u{0302}",
                base: self.parse_arg()?,
            }]),
            "bar" => Ok(vec![Node::Acc {
                chr: "\u{0304}",
                base: self.parse_arg()?,
            }]),
            "vec" => Ok(vec![Node::Acc {
                chr: "\u{20D7}",
                base: self.parse_arg()?,
            }]),
            "tilde" => Ok(vec![Node::Acc {
                chr: "\u{0303}",
                base: self.parse_arg()?,
            }]),
            "dot" => Ok(vec![Node::Acc {
                chr: "\u{0307}",
                base: self.parse_arg()?,
            }]),
            "ddot" => Ok(vec![Node::Acc {
                chr: "\u{0308}",
                base: self.parse_arg()?,
            }]),
            _ => {
                if let Some((chr, lim_loc)) = lookup_nary(cmd) {
                    let (sub, sup) = self.parse_scripts()?;
                    let expr = self.parse_nary_operand(stop)?;
                    return Ok(vec![Node::Nary {
                        chr,
                        lim_loc,
                        sub,
                        sup,
                        expr,
                    }]);
                }
                if let Some(func_name) = lookup_named_function(cmd) {
                    return Ok(vec![Node::Run(func_name.to_owned(), RunStyle::Plain)]);
                }
                if let Some((sym, default_style)) = lookup_symbol(cmd) {
                    if sym.is_empty() {
                        return Ok(Vec::new());
                    }
                    let style = self.style_override.unwrap_or(default_style);
                    return Ok(vec![Node::Run(sym.to_owned(), style)]);
                }
                Err(())
            }
        }
    }

    fn parse_nary_operand(&mut self, stop: StopAt) -> Result<Vec<Node>, ()> {
        let mut nodes = Vec::new();
        loop {
            self.skip_ws();
            let Some(c) = self.peek() else {
                break;
            };
            if matches!(c, '}' | '&' | '=' | '+' | '-' | '<' | '>' | ',' | ';') {
                break;
            }
            if c == '\\'
                && (self.starts_with_cmd("right")
                    || self.starts_with_cmd("end")
                    || self.rest().starts_with(r"\\")
                    || self.is_relation_or_additive_cmd())
            {
                break;
            }
            nodes.extend(self.parse_atom_with_scripts(stop)?);
        }
        Ok(nodes)
    }

    fn is_relation_or_additive_cmd(&self) -> bool {
        let Some(after) = self.rest().strip_prefix('\\') else {
            return false;
        };
        let end = after
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(after.len());
        matches!(
            &after[..end],
            "pm" | "mp"
                | "le"
                | "leq"
                | "ge"
                | "geq"
                | "ne"
                | "neq"
                | "approx"
                | "equiv"
                | "sim"
                | "simeq"
                | "cong"
                | "propto"
                | "in"
                | "notin"
                | "subset"
                | "subseteq"
                | "supset"
                | "supseteq"
                | "to"
                | "rightarrow"
                | "leftarrow"
                | "leftrightarrow"
                | "Rightarrow"
                | "Leftarrow"
                | "Leftrightarrow"
                | "mapsto"
        )
    }

    fn parse_bracket_arg(&mut self) -> Result<Vec<Node>, ()> {
        self.enter_depth()?;
        let mut nodes = Vec::new();
        let res = loop {
            self.skip_ws();
            match self.peek() {
                Some(']') => {
                    self.bump();
                    break Ok(nodes);
                }
                Some(_) => match self.parse_atom_with_scripts(StopAt::Eof) {
                    Ok(part) => nodes.extend(part),
                    Err(()) => break Err(()),
                },
                None => break Err(()),
            }
        };
        self.leave_depth();
        res
    }

    fn parse_delimiter(&mut self) -> Result<String, ()> {
        self.skip_ws();
        let Some(c) = self.peek() else {
            return Err(());
        };
        match c {
            '.' => {
                self.bump();
                Ok(String::new())
            }
            '(' | ')' | '[' | ']' | '|' | '/' => {
                self.bump();
                Ok(c.to_string())
            }
            '\\' => {
                let cmd = self.read_command_name()?;
                let delim = match cmd {
                    "{" => "{",
                    "}" => "}",
                    "|" | "Vert" => "‖",
                    "vert" => "|",
                    "langle" => "⟨",
                    "rangle" => "⟩",
                    "lfloor" => "⌊",
                    "rfloor" => "⌋",
                    "lceil" => "⌈",
                    "rceil" => "⌉",
                    "backslash" => "\\",
                    _ => return Err(()),
                };
                Ok(delim.to_owned())
            }
            _ => Err(()),
        }
    }

    fn parse_raw_text_group(&mut self) -> Result<String, ()> {
        self.skip_ws();
        if self.bump() != Some('{') {
            return Err(());
        }
        let mut out = String::new();
        let mut brace_depth = 1usize;
        while let Some(c) = self.bump() {
            match c {
                '{' => {
                    brace_depth += 1;
                    if brace_depth > MAX_OMML_DEPTH {
                        return Err(());
                    }
                    out.push('{');
                }
                '}' => {
                    brace_depth -= 1;
                    if brace_depth == 0 {
                        return Ok(out);
                    }
                    out.push('}');
                }
                '\\' => {
                    let Some(next) = self.bump() else {
                        return Err(());
                    };
                    match next {
                        '{' | '}' | '%' | '_' | '&' | '$' | '#' | ' ' => out.push(next),
                        _ => return Err(()),
                    }
                }
                _ => out.push(c),
            }
        }
        Err(())
    }

    fn parse_env_name(&mut self) -> Result<String, ()> {
        self.skip_ws();
        if self.bump() != Some('{') {
            return Err(());
        }
        let start = self.pos;
        while let Some(c) = self.peek() {
            if c == '}' {
                let name = self.src[start..self.pos].trim().to_owned();
                self.bump();
                return if name.is_empty() { Err(()) } else { Ok(name) };
            }
            if c.is_ascii_alphanumeric() || c == '*' {
                self.pos += c.len_utf8();
            } else {
                return Err(());
            }
        }
        Err(())
    }

    fn parse_environment(&mut self) -> Result<Vec<Node>, ()> {
        let env_name = self.parse_env_name()?;
        let wrapper: Option<(&str, &str)> = match env_name.as_str() {
            "pmatrix" => Some(("(", ")")),
            "bmatrix" => Some(("[", "]")),
            "vmatrix" => Some(("|", "|")),
            "Bmatrix" => Some(("{", "}")),
            "Vmatrix" => Some(("‖", "‖")),
            "cases" => Some(("{", "")),
            "matrix" | "aligned" | "align" | "align*" => None,
            _ => return Err(()),
        };

        let mut rows: Vec<Vec<Vec<Node>>> = Vec::new();
        let mut current_row: Vec<Vec<Node>> = Vec::new();

        loop {
            let cell = self.parse_seq(StopAt::EndEnv)?;
            current_row.push(cell);
            self.skip_ws();

            if self.peek() == Some('&') {
                self.bump();
                continue;
            }
            if self.rest().starts_with(r"\\") {
                self.pos += 2;
                rows.push(std::mem::take(&mut current_row));
                continue;
            }
            if self.starts_with_cmd("end") {
                let _ = self.read_command_name()?;
                let end_name = self.parse_env_name()?;
                if end_name != env_name {
                    return Err(());
                }
                let is_trailing_empty =
                    current_row.len() == 1 && current_row[0].is_empty() && !rows.is_empty();
                if !current_row.is_empty() && !is_trailing_empty {
                    rows.push(current_row);
                }
                break;
            }
            return Err(());
        }

        // Normalize column count across rows for schema-consistent <m:m>.
        let max_cols = rows.iter().map(Vec::len).max().unwrap_or(0);
        for row in &mut rows {
            while row.len() < max_cols {
                row.push(Vec::new());
            }
        }

        let matrix = Node::Matrix { rows };
        Ok(match wrapper {
            Some((beg, end)) => vec![Node::Delim {
                beg: beg.to_owned(),
                end: end.to_owned(),
                body: vec![matrix],
            }],
            None => vec![matrix],
        })
    }

    fn parse_substack(&mut self) -> Result<Vec<Node>, ()> {
        self.skip_ws();
        if self.bump() != Some('{') {
            return Err(());
        }

        let mut rows: Vec<Vec<Vec<Node>>> = Vec::new();
        loop {
            let cell = self.parse_seq(StopAt::SubstackRow)?;
            self.skip_ws();

            if self.rest().starts_with(r"\\") {
                self.pos += 2;
                rows.push(vec![cell]);
                continue;
            }
            if self.peek() == Some('}') {
                self.bump();
                if !cell.is_empty() {
                    rows.push(vec![cell]);
                }
                break;
            }
            return Err(());
        }

        if rows.len() > 1 {
            Ok(vec![Node::Matrix { rows }])
        } else {
            Ok(rows.into_iter().flatten().flatten().collect())
        }
    }
}

fn char_run_style(c: char) -> RunStyle {
    if c.is_ascii_alphabetic() {
        RunStyle::Default
    } else {
        RunStyle::Plain
    }
}

fn lookup_nary(cmd: &str) -> Option<(&'static str, &'static str)> {
    match cmd {
        "sum" => Some(("∑", "undOvr")),
        "prod" => Some(("∏", "undOvr")),
        "bigcup" => Some(("⋃", "undOvr")),
        "bigcap" => Some(("⋂", "undOvr")),
        "int" => Some(("∫", "subSup")),
        "iint" => Some(("∬", "subSup")),
        "iiint" => Some(("∭", "subSup")),
        "oint" => Some(("∮", "subSup")),
        _ => None,
    }
}

fn lookup_named_function(cmd: &str) -> Option<&'static str> {
    match cmd {
        "sin" => Some("sin"),
        "cos" => Some("cos"),
        "tan" => Some("tan"),
        "cot" => Some("cot"),
        "sec" => Some("sec"),
        "csc" => Some("csc"),
        "arcsin" => Some("arcsin"),
        "arccos" => Some("arccos"),
        "arctan" => Some("arctan"),
        "sinh" => Some("sinh"),
        "cosh" => Some("cosh"),
        "tanh" => Some("tanh"),
        "log" => Some("log"),
        "ln" => Some("ln"),
        "exp" => Some("exp"),
        "max" => Some("max"),
        "min" => Some("min"),
        "det" => Some("det"),
        "arg" => Some("arg"),
        "Pr" => Some("Pr"),
        "lim" => Some("lim"),
        "sup" => Some("sup"),
        "inf" => Some("inf"),
        "gcd" => Some("gcd"),
        "deg" => Some("deg"),
        "dim" => Some("dim"),
        "ker" => Some("ker"),
        "mod" | "bmod" => Some("mod"),
        _ => None,
    }
}

fn lookup_symbol(cmd: &str) -> Option<(&'static str, RunStyle)> {
    let pair = match cmd {
        // Greek lowercase (italic by default)
        "alpha" => ("α", RunStyle::Default),
        "beta" => ("β", RunStyle::Default),
        "gamma" => ("γ", RunStyle::Default),
        "delta" => ("δ", RunStyle::Default),
        "epsilon" => ("ϵ", RunStyle::Default),
        "varepsilon" => ("ε", RunStyle::Default),
        "zeta" => ("ζ", RunStyle::Default),
        "eta" => ("η", RunStyle::Default),
        "theta" => ("θ", RunStyle::Default),
        "vartheta" => ("ϑ", RunStyle::Default),
        "iota" => ("ι", RunStyle::Default),
        "kappa" => ("κ", RunStyle::Default),
        "lambda" => ("λ", RunStyle::Default),
        "mu" => ("μ", RunStyle::Default),
        "nu" => ("ν", RunStyle::Default),
        "xi" => ("ξ", RunStyle::Default),
        "omicron" => ("ο", RunStyle::Default),
        "pi" => ("π", RunStyle::Default),
        "varpi" => ("ϖ", RunStyle::Default),
        "rho" => ("ρ", RunStyle::Default),
        "varrho" => ("ϱ", RunStyle::Default),
        "sigma" => ("σ", RunStyle::Default),
        "varsigma" => ("ς", RunStyle::Default),
        "tau" => ("τ", RunStyle::Default),
        "upsilon" => ("υ", RunStyle::Default),
        "phi" => ("ϕ", RunStyle::Default),
        "varphi" => ("φ", RunStyle::Default),
        "chi" => ("χ", RunStyle::Default),
        "psi" => ("ψ", RunStyle::Default),
        "omega" => ("ω", RunStyle::Default),
        // Greek uppercase
        "Gamma" => ("Γ", RunStyle::Plain),
        "Delta" => ("Δ", RunStyle::Plain),
        "Theta" => ("Θ", RunStyle::Plain),
        "Lambda" => ("Λ", RunStyle::Plain),
        "Xi" => ("Ξ", RunStyle::Plain),
        "Pi" => ("Π", RunStyle::Plain),
        "Sigma" => ("Σ", RunStyle::Plain),
        "Upsilon" => ("Υ", RunStyle::Plain),
        "Phi" => ("Φ", RunStyle::Plain),
        "Psi" => ("Ψ", RunStyle::Plain),
        "Omega" => ("Ω", RunStyle::Plain),
        // Operators, relations & arrows
        "pm" => ("±", RunStyle::Plain),
        "mp" => ("∓", RunStyle::Plain),
        "times" => ("×", RunStyle::Plain),
        "cdot" => ("⋅", RunStyle::Plain),
        "div" => ("÷", RunStyle::Plain),
        "le" | "leq" => ("≤", RunStyle::Plain),
        "ge" | "geq" => ("≥", RunStyle::Plain),
        "ne" | "neq" => ("≠", RunStyle::Plain),
        "approx" => ("≈", RunStyle::Plain),
        "equiv" => ("≡", RunStyle::Plain),
        "sim" => ("∼", RunStyle::Plain),
        "simeq" => ("≃", RunStyle::Plain),
        "cong" => ("≅", RunStyle::Plain),
        "propto" => ("∝", RunStyle::Plain),
        "infty" => ("∞", RunStyle::Plain),
        "partial" => ("∂", RunStyle::Plain),
        "nabla" => ("∇", RunStyle::Plain),
        "forall" => ("∀", RunStyle::Plain),
        "exists" => ("∃", RunStyle::Plain),
        "in" => ("∈", RunStyle::Plain),
        "notin" => ("∉", RunStyle::Plain),
        "subset" => ("⊂", RunStyle::Plain),
        "subseteq" => ("⊆", RunStyle::Plain),
        "supset" => ("⊃", RunStyle::Plain),
        "supseteq" => ("⊇", RunStyle::Plain),
        "cup" => ("∪", RunStyle::Plain),
        "cap" => ("∩", RunStyle::Plain),
        "to" | "rightarrow" => ("→", RunStyle::Plain),
        "leftarrow" => ("←", RunStyle::Plain),
        "leftrightarrow" => ("↔", RunStyle::Plain),
        "Rightarrow" => ("⇒", RunStyle::Plain),
        "Leftarrow" => ("⇐", RunStyle::Plain),
        "Leftrightarrow" => ("⇔", RunStyle::Plain),
        "mapsto" => ("↦", RunStyle::Plain),
        "dots" | "ldots" => ("…", RunStyle::Plain),
        "cdots" => ("⋯", RunStyle::Plain),
        "vdots" => ("⋮", RunStyle::Plain),
        "ddots" => ("⋱", RunStyle::Plain),
        "circ" => ("∘", RunStyle::Plain),
        "bullet" => ("•", RunStyle::Plain),
        "star" => ("⋆", RunStyle::Plain),
        "dagger" => ("†", RunStyle::Plain),
        "perp" => ("⊥", RunStyle::Plain),
        "parallel" => ("∥", RunStyle::Plain),
        "angle" => ("∠", RunStyle::Plain),
        "triangle" => ("△", RunStyle::Plain),
        "therefore" => ("∴", RunStyle::Plain),
        "because" => ("∵", RunStyle::Plain),
        "langle" => ("⟨", RunStyle::Plain),
        "rangle" => ("⟩", RunStyle::Plain),
        "lfloor" => ("⌊", RunStyle::Plain),
        "rfloor" => ("⌋", RunStyle::Plain),
        "lceil" => ("⌈", RunStyle::Plain),
        "rceil" => ("⌉", RunStyle::Plain),
        "vert" => ("|", RunStyle::Plain),
        "Vert" | "|" => ("‖", RunStyle::Plain),
        "backslash" => ("\\", RunStyle::Plain),
        "neg" => ("¬", RunStyle::Plain),
        "land" => ("∧", RunStyle::Plain),
        "lor" => ("∨", RunStyle::Plain),
        "emptyset" | "varnothing" => ("∅", RunStyle::Plain),
        "ell" => ("ℓ", RunStyle::Default),
        "hbar" => ("ℏ", RunStyle::Default),
        "prime" => ("′", RunStyle::Plain),
        // Spacing
        "," => ("\u{2009}", RunStyle::Plain),
        ";" | ":" => ("\u{2005}", RunStyle::Plain),
        "!" => ("", RunStyle::Plain),
        " " => (" ", RunStyle::Plain),
        "quad" => ("\u{2001}", RunStyle::Plain),
        "qquad" => ("\u{2001}\u{2001}", RunStyle::Plain),
        // Escaped punctuation
        "{" => ("{", RunStyle::Plain),
        "}" => ("}", RunStyle::Plain),
        "%" => ("%", RunStyle::Plain),
        "_" => ("_", RunStyle::Plain),
        "&" => ("&", RunStyle::Plain),
        "$" => ("$", RunStyle::Plain),
        "#" => ("#", RunStyle::Plain),
        "\\" => (" ", RunStyle::Plain),
        _ => return None,
    };
    Some(pair)
}

fn is_valid_xml_char(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}'
    )
}

fn sanitize_xml_text(s: &str) -> Cow<'_, str> {
    if s.chars().all(is_valid_xml_char) {
        Cow::Borrowed(s)
    } else {
        Cow::Owned(s.chars().filter(|&c| is_valid_xml_char(c)).collect())
    }
}

fn write_empty_val(w: &mut Writer<Vec<u8>>, tag: &str, val: &str) -> Result<(), OmmlWriteError> {
    let mut el = BytesStart::new(tag);
    el.push_attribute(("m:val", val));
    w.write_event(XmlEvent::Empty(el))?;
    Ok(())
}

fn write_wrapped(w: &mut Writer<Vec<u8>>, tag: &str, nodes: &[Node]) -> Result<(), OmmlWriteError> {
    if nodes.is_empty() {
        w.write_event(XmlEvent::Empty(BytesStart::new(tag)))?;
        return Ok(());
    }
    w.write_event(XmlEvent::Start(BytesStart::new(tag)))?;
    write_nodes(w, nodes)?;
    w.write_event(XmlEvent::End(BytesEnd::new(tag)))?;
    Ok(())
}

fn write_run(w: &mut Writer<Vec<u8>>, text: &str, style: RunStyle) -> Result<(), OmmlWriteError> {
    let clean = sanitize_xml_text(text);
    if clean.is_empty() {
        return Ok(());
    }

    // Strict CT_R sequence: <m:rPr> (optional) -> <w:rPr> -> <m:t xml:space="preserve">
    w.write_event(XmlEvent::Start(BytesStart::new("m:r")))?;

    if style != RunStyle::Default {
        w.write_event(XmlEvent::Start(BytesStart::new("m:rPr")))?;
        match style {
            RunStyle::Default => {}
            RunStyle::Normal => {
                w.write_event(XmlEvent::Empty(BytesStart::new("m:nor")))?;
            }
            RunStyle::Plain => write_empty_val(w, "m:sty", "p")?,
            RunStyle::Bold => write_empty_val(w, "m:sty", "b")?,
            RunStyle::Italic => write_empty_val(w, "m:sty", "i")?,
            RunStyle::Script => write_empty_val(w, "m:scr", "script")?,
            RunStyle::DoubleStruck => write_empty_val(w, "m:scr", "double-struck")?,
        }
        w.write_event(XmlEvent::End(BytesEnd::new("m:rPr")))?;
    }

    w.write_event(XmlEvent::Start(BytesStart::new("w:rPr")))?;
    let mut rfonts = BytesStart::new("w:rFonts");
    rfonts.push_attribute(("w:ascii", "Cambria Math"));
    rfonts.push_attribute(("w:hAnsi", "Cambria Math"));
    w.write_event(XmlEvent::Empty(rfonts))?;
    w.write_event(XmlEvent::End(BytesEnd::new("w:rPr")))?;

    let mut t = BytesStart::new("m:t");
    t.push_attribute(("xml:space", "preserve"));
    w.write_event(XmlEvent::Start(t))?;
    w.write_event(XmlEvent::Text(BytesText::new(&clean)))?;
    w.write_event(XmlEvent::End(BytesEnd::new("m:t")))?;

    w.write_event(XmlEvent::End(BytesEnd::new("m:r")))?;
    Ok(())
}

fn write_nodes(w: &mut Writer<Vec<u8>>, nodes: &[Node]) -> Result<(), OmmlWriteError> {
    let mut i = 0;
    while i < nodes.len() {
        if let Node::Run(first_text, style) = &nodes[i] {
            let mut combined = first_text.clone();
            let mut j = i + 1;
            while j < nodes.len() {
                if let Node::Run(next_text, next_style) = &nodes[j]
                    && *next_style == *style
                {
                    combined.push_str(next_text);
                    j += 1;
                } else {
                    break;
                }
            }
            write_run(w, &combined, *style)?;
            i = j;
            continue;
        }
        write_node(w, &nodes[i])?;
        i += 1;
    }
    Ok(())
}

fn write_node(w: &mut Writer<Vec<u8>>, node: &Node) -> Result<(), OmmlWriteError> {
    match node {
        Node::Run(text, style) => write_run(w, text, *style),
        Node::Frac { num, den, no_bar } => {
            w.write_event(XmlEvent::Start(BytesStart::new("m:f")))?;
            if *no_bar {
                w.write_event(XmlEvent::Start(BytesStart::new("m:fPr")))?;
                write_empty_val(w, "m:type", "noBar")?;
                w.write_event(XmlEvent::End(BytesEnd::new("m:fPr")))?;
            }
            write_wrapped(w, "m:num", num)?;
            write_wrapped(w, "m:den", den)?;
            w.write_event(XmlEvent::End(BytesEnd::new("m:f")))?;
            Ok(())
        }
        Node::Rad { deg, base } => {
            w.write_event(XmlEvent::Start(BytesStart::new("m:rad")))?;
            match deg {
                None => {
                    w.write_event(XmlEvent::Start(BytesStart::new("m:radPr")))?;
                    write_empty_val(w, "m:degHide", "1")?;
                    w.write_event(XmlEvent::End(BytesEnd::new("m:radPr")))?;
                    w.write_event(XmlEvent::Empty(BytesStart::new("m:deg")))?;
                }
                Some(deg_nodes) => {
                    write_wrapped(w, "m:deg", deg_nodes)?;
                }
            }
            write_wrapped(w, "m:e", base)?;
            w.write_event(XmlEvent::End(BytesEnd::new("m:rad")))?;
            Ok(())
        }
        Node::Sup { base, sup } => {
            w.write_event(XmlEvent::Start(BytesStart::new("m:sSup")))?;
            write_wrapped(w, "m:e", base)?;
            write_wrapped(w, "m:sup", sup)?;
            w.write_event(XmlEvent::End(BytesEnd::new("m:sSup")))?;
            Ok(())
        }
        Node::Sub { base, sub } => {
            w.write_event(XmlEvent::Start(BytesStart::new("m:sSub")))?;
            write_wrapped(w, "m:e", base)?;
            write_wrapped(w, "m:sub", sub)?;
            w.write_event(XmlEvent::End(BytesEnd::new("m:sSub")))?;
            Ok(())
        }
        Node::SubSup { base, sub, sup } => {
            w.write_event(XmlEvent::Start(BytesStart::new("m:sSubSup")))?;
            write_wrapped(w, "m:e", base)?;
            write_wrapped(w, "m:sub", sub)?;
            write_wrapped(w, "m:sup", sup)?;
            w.write_event(XmlEvent::End(BytesEnd::new("m:sSubSup")))?;
            Ok(())
        }
        Node::Nary {
            chr,
            lim_loc,
            sub,
            sup,
            expr,
        } => {
            w.write_event(XmlEvent::Start(BytesStart::new("m:nary")))?;
            w.write_event(XmlEvent::Start(BytesStart::new("m:naryPr")))?;
            write_empty_val(w, "m:chr", chr)?;
            write_empty_val(w, "m:limLoc", lim_loc)?;
            if sub.is_none() {
                write_empty_val(w, "m:subHide", "1")?;
            }
            if sup.is_none() {
                write_empty_val(w, "m:supHide", "1")?;
            }
            w.write_event(XmlEvent::End(BytesEnd::new("m:naryPr")))?;
            write_wrapped(w, "m:sub", sub.as_deref().unwrap_or(&[]))?;
            write_wrapped(w, "m:sup", sup.as_deref().unwrap_or(&[]))?;
            write_wrapped(w, "m:e", expr)?;
            w.write_event(XmlEvent::End(BytesEnd::new("m:nary")))?;
            Ok(())
        }
        Node::Delim { beg, end, body } => {
            w.write_event(XmlEvent::Start(BytesStart::new("m:d")))?;
            w.write_event(XmlEvent::Start(BytesStart::new("m:dPr")))?;
            write_empty_val(w, "m:begChr", beg)?;
            write_empty_val(w, "m:endChr", end)?;
            w.write_event(XmlEvent::End(BytesEnd::new("m:dPr")))?;
            write_wrapped(w, "m:e", body)?;
            w.write_event(XmlEvent::End(BytesEnd::new("m:d")))?;
            Ok(())
        }
        Node::Acc { chr, base } => {
            w.write_event(XmlEvent::Start(BytesStart::new("m:acc")))?;
            w.write_event(XmlEvent::Start(BytesStart::new("m:accPr")))?;
            write_empty_val(w, "m:chr", chr)?;
            w.write_event(XmlEvent::End(BytesEnd::new("m:accPr")))?;
            write_wrapped(w, "m:e", base)?;
            w.write_event(XmlEvent::End(BytesEnd::new("m:acc")))?;
            Ok(())
        }
        Node::Bar { pos, base } => {
            w.write_event(XmlEvent::Start(BytesStart::new("m:bar")))?;
            w.write_event(XmlEvent::Start(BytesStart::new("m:barPr")))?;
            write_empty_val(w, "m:pos", pos)?;
            w.write_event(XmlEvent::End(BytesEnd::new("m:barPr")))?;
            write_wrapped(w, "m:e", base)?;
            w.write_event(XmlEvent::End(BytesEnd::new("m:bar")))?;
            Ok(())
        }
        Node::Matrix { rows } => {
            w.write_event(XmlEvent::Start(BytesStart::new("m:m")))?;
            for row in rows {
                w.write_event(XmlEvent::Start(BytesStart::new("m:mr")))?;
                for cell in row {
                    write_wrapped(w, "m:e", cell)?;
                }
                w.write_event(XmlEvent::End(BytesEnd::new("m:mr")))?;
            }
            w.write_event(XmlEvent::End(BytesEnd::new("m:m")))?;
            Ok(())
        }
        Node::LimLow { base, lim } => {
            w.write_event(XmlEvent::Start(BytesStart::new("m:limLow")))?;
            write_wrapped(w, "m:e", base)?;
            write_wrapped(w, "m:lim", lim)?;
            w.write_event(XmlEvent::End(BytesEnd::new("m:limLow")))?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quick_xml::Reader;
    use quick_xml::Writer;
    use quick_xml::events::Event;

    fn render_omml(latex: &str, display: bool) -> Result<String, OmmlWriteError> {
        let mut writer = Writer::new(Vec::new());
        let res = write_omml(&mut writer, latex, display);
        let bytes = writer.into_inner();
        match res {
            Ok(()) => {
                let xml = String::from_utf8(bytes).expect("OMML output must be valid UTF-8");
                assert_xml_well_formed(&xml);
                assert_all_ct_r_valid(&xml);
                Ok(xml)
            }
            Err(err) => {
                if matches!(err, OmmlWriteError::Fallback) {
                    assert!(
                        bytes.is_empty(),
                        "Fallback must write 0 bytes, wrote {} bytes",
                        bytes.len()
                    );
                }
                Err(err)
            }
        }
    }

    fn assert_xml_well_formed(xml: &str) {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().check_end_names = true;
        let mut depth = 0usize;
        loop {
            match reader.read_event() {
                Ok(Event::Start(_)) => depth += 1,
                Ok(Event::End(_)) => {
                    assert!(depth > 0, "Unexpected closing tag in XML: {xml}");
                    depth -= 1;
                }
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(e) => panic!("Malformed XML ({e}): {xml}"),
            }
        }
        assert_eq!(depth, 0, "Unclosed XML elements in: {xml}");
    }

    fn assert_all_ct_r_valid(xml: &str) {
        let mut rest = xml;
        while let Some(start) = rest.find("<m:r>") {
            let after_start = &rest[start + 5..];
            let end = after_start
                .find("</m:r>")
                .expect("Unclosed <m:r> element in OMML");
            let inner = &after_start[..end];

            let w_rpr_pos = inner
                .find("<w:rPr>")
                .unwrap_or_else(|| panic!("Missing <w:rPr> in <m:r>: {inner}"));
            let m_t_pos = inner
                .find("<m:t xml:space=\"preserve\">")
                .unwrap_or_else(|| {
                    panic!("Missing <m:t xml:space=\"preserve\"> in <m:r>: {inner}")
                });
            assert!(
                w_rpr_pos < m_t_pos,
                "<w:rPr> must precede <m:t> in <m:r>: {inner}"
            );

            if let Some(m_rpr_start) = inner.find("<m:rPr>") {
                let m_rpr_end = inner[m_rpr_start..]
                    .find("</m:rPr>")
                    .expect("Unclosed <m:rPr>");
                let m_rpr_inner = &inner[m_rpr_start..m_rpr_start + m_rpr_end];
                assert!(
                    m_rpr_start < w_rpr_pos,
                    "<m:rPr> must strictly precede <w:rPr> in <m:r>: {inner}"
                );
                let has_nor = m_rpr_inner.contains("<m:nor/>");
                let has_sty = m_rpr_inner.contains("<m:sty");
                assert!(
                    !(has_nor && has_sty),
                    "<m:nor/> and <m:sty/> are mutually exclusive in <m:rPr>: {m_rpr_inner}"
                );
            }

            rest = &after_start[end + 6..];
        }
    }

    #[test]
    fn quadratic_formula_emits_valid_inline_omath() {
        let xml = render_omml(r"x_{1,2} = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}", false)
            .expect("quadratic formula should convert");

        assert!(xml.starts_with("<m:oMath>"));
        assert!(xml.ends_with("</m:oMath>"));
        assert!(!xml.contains("<m:oMathPara>"));
        assert!(xml.contains("<m:sSub>"));
        assert!(xml.contains("<m:f>"));
        assert!(xml.contains("<m:num>"));
        assert!(xml.contains("<m:den>"));
        assert!(xml.contains("<m:rad>"));
        assert!(xml.contains("<m:degHide m:val=\"1\"/>"));
        assert!(xml.contains("<m:deg/>"));
        assert!(xml.contains("<m:sSup>"));
        assert!(xml.contains("±"));
    }

    #[test]
    fn display_nary_sum_emits_omathpara_and_required_nary_children() {
        let xml = render_omml(r"\sum_{i=1}^n x_i = X", true).expect("display sum should convert");

        assert!(xml.starts_with("<m:oMathPara>"));
        assert!(xml.ends_with("</m:oMathPara>"));
        assert!(xml.contains("<m:oMathParaPr><m:jc m:val=\"center\"/></m:oMathParaPr>"));
        assert!(xml.contains("<m:nary>"));
        assert!(xml.contains("<m:chr m:val=\"∑\"/>"));
        assert!(xml.contains("<m:limLoc m:val=\"undOvr\"/>"));

        let nary_start = xml.find("<m:nary>").unwrap();
        let nary_slice = &xml[nary_start..];
        let sub_pos = nary_slice.find("<m:sub>").expect("missing <m:sub>");
        let sup_pos = nary_slice.find("<m:sup>").expect("missing <m:sup>");
        let e_pos = nary_slice.find("<m:e>").expect("missing <m:e>");
        assert!(sub_pos < sup_pos && sup_pos < e_pos);

        let bare_int = render_omml(r"\int f(x)", false).expect("bare integral should convert");
        assert!(bare_int.contains("<m:subHide m:val=\"1\"/>"));
        assert!(bare_int.contains("<m:supHide m:val=\"1\"/>"));
        assert!(bare_int.contains("<m:sub/>"));
        assert!(bare_int.contains("<m:sup/>"));
    }

    #[test]
    fn radicals_emit_deg_with_and_without_degree() {
        let cube = render_omml(r"\sqrt[3]{x}", false).expect("cube root should convert");
        assert!(cube.contains("<m:rad>"));
        assert!(!cube.contains("degHide"));
        let deg_start = cube.find("<m:deg>").expect("missing <m:deg>");
        let e_start = cube.find("<m:e>").expect("missing <m:e>");
        assert!(deg_start < e_start);
        assert!(cube[deg_start..e_start].contains("3"));

        let square = render_omml(r"\sqrt{x}", false).expect("square root should convert");
        assert!(square.contains("<m:rad>"));
        assert!(square.contains("<m:degHide m:val=\"1\"/>"));
        let deg_empty = square.find("<m:deg/>").expect("missing required <m:deg/>");
        let sq_e = square.find("<m:e>").expect("missing <m:e>");
        assert!(deg_empty < sq_e);
    }

    #[test]
    fn matrix_and_cases_environments_emit_delimiters_and_matrix_rows() {
        let pmat = render_omml(r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}", false)
            .expect("pmatrix should convert");
        assert!(pmat.contains("<m:d>"));
        assert!(pmat.contains("<m:begChr m:val=\"(\"/>"));
        assert!(pmat.contains("<m:endChr m:val=\")\"/>"));
        assert!(pmat.contains("<m:m>"));
        assert_eq!(pmat.matches("<m:mr>").count(), 2);

        let cases = render_omml(
            r"\begin{cases} x & x \ge 0 \\ -x & x < 0 \end{cases}",
            false,
        )
        .expect("cases should convert");
        assert!(cases.contains("<m:begChr m:val=\"{\"/>"));
        assert!(cases.contains("<m:endChr m:val=\"\"/>"));
        assert!(cases.contains("<m:m>"));
        assert_eq!(cases.matches("<m:mr>").count(), 2);
        assert!(cases.contains("≥"));
        assert!(cases.contains("&lt;"));
    }

    #[test]
    fn ct_r_strict_sequence_order_and_mutually_exclusive_nor_sty() {
        let text_xml = render_omml(r"\text{model}", false).expect(r"\text should convert");
        assert!(text_xml.contains("<m:rPr><m:nor/></m:rPr>"));
        assert!(!text_xml.contains("<m:sty"));

        let rm_xml = render_omml(r"\mathrm{kg}", false).expect(r"\mathrm should convert");
        assert!(rm_xml.contains("<m:rPr><m:sty m:val=\"p\"/></m:rPr>"));
        assert!(!rm_xml.contains("<m:nor"));

        let bf_xml = render_omml(r"\mathbf{v}", false).expect(r"\mathbf should convert");
        assert!(bf_xml.contains("<m:rPr><m:sty m:val=\"b\"/></m:rPr>"));
        assert!(!bf_xml.contains("<m:nor"));
    }

    #[test]
    fn sub_and_sup_order_is_always_sub_before_sup() {
        for input in [r"x_i^2", r"x^2_i"] {
            let xml = render_omml(input, false).expect("sub+sup should convert");
            assert!(
                xml.contains("<m:sSubSup>"),
                "missing <m:sSubSup> for {input}"
            );
            let s_start = xml.find("<m:sSubSup>").unwrap();
            let slice = &xml[s_start..];
            let e_pos = slice.find("<m:e>").unwrap();
            let sub_pos = slice.find("<m:sub>").unwrap();
            let sup_pos = slice.find("<m:sup>").unwrap();
            assert!(
                e_pos < sub_pos && sub_pos < sup_pos,
                "Expected <m:e> < <m:sub> < <m:sup> for {input}: {slice}"
            );
        }
    }

    #[test]
    fn dos_caps_and_fallback_write_zero_bytes() {
        let oversized = "x".repeat(MAX_OMML_INPUT_BYTES + 1);
        assert!(matches!(
            render_omml(&oversized, false),
            Err(OmmlWriteError::Fallback)
        ));

        let deep = format!(
            "{}x{}",
            "{".repeat(MAX_OMML_DEPTH + 4),
            "}".repeat(MAX_OMML_DEPTH + 4)
        );
        assert!(matches!(
            render_omml(&deep, false),
            Err(OmmlWriteError::Fallback)
        ));

        assert!(matches!(
            render_omml(r"\tikz{x}", false),
            Err(OmmlWriteError::Fallback)
        ));
        assert!(matches!(
            render_omml(r"\begin{unknown} x \end{unknown}", false),
            Err(OmmlWriteError::Fallback)
        ));
        assert!(matches!(
            render_omml("", false),
            Err(OmmlWriteError::Fallback)
        ));
        assert!(matches!(
            render_omml("   \t\n  ", true),
            Err(OmmlWriteError::Fallback)
        ));
        assert!(matches!(
            render_omml(r"\frac{a}{b", false),
            Err(OmmlWriteError::Fallback)
        ));
    }

    #[test]
    fn accents_bars_binom_delimiters_and_functions_convert() {
        let acc = render_omml(r"\hat{x} + \overline{AB} + \underline{z}", false)
            .expect("accents and bars should convert");
        assert!(acc.contains("<m:acc>"));
        assert!(acc.contains("<m:bar>"));
        assert!(acc.contains("<m:pos m:val=\"top\"/>"));
        assert!(acc.contains("<m:pos m:val=\"bot\"/>"));

        let binom = render_omml(r"\binom{n}{k}", false).expect("binom should convert");
        assert!(binom.contains("<m:d>"));
        assert!(binom.contains("<m:type m:val=\"noBar\"/>"));

        let func = render_omml(r"\lim_{x \to 0} \sin(x)", false).expect("lim+sin should convert");
        assert!(func.contains("lim"));
        assert!(func.contains("→"));
        assert!(func.contains("sin"));

        let delim = render_omml(r"\left( \frac{a}{b} \right]", false)
            .expect("left/right delimiters should convert");
        assert!(delim.contains("<m:begChr m:val=\"(\"/>"));
        assert!(delim.contains("<m:endChr m:val=\"]\"/>"));

        let half_delim = render_omml(r"\left\{ x \right.", false)
            .expect("invisible right delimiter should convert");
        assert!(half_delim.contains("<m:begChr m:val=\"{\"/>"));
        assert!(half_delim.contains("<m:endChr m:val=\"\"/>"));

        let escaped = render_omml(r"\text{a < b \& c > d}", false)
            .expect("XML special chars in text should escape");
        assert!(escaped.contains("a &lt; b &amp; c &gt; d"));

        let aligned = render_omml(r"\begin{aligned} a &= b \\ c &= d \\ \end{aligned}", true)
            .expect("aligned with trailing newline should convert");
        assert_eq!(aligned.matches("<m:mr>").count(), 2);
    }

    #[test]
    fn compound_empty_base_and_leading_scripts_use_zwsp_base() {
        let isotope =
            render_omml(r"{}^{14}\mathrm{C}", false).expect("empty-group isotope should convert");
        assert!(isotope.contains("<m:sSup>"), "got: {isotope}");
        assert!(
            isotope.contains("<m:e><m:r><m:rPr><m:nor/></m:rPr><w:rPr><w:rFonts w:ascii=\"Cambria Math\" w:hAnsi=\"Cambria Math\" w:cs=\"Cambria Math\"/></w:rPr><m:t>\u{200B}</m:t></m:r></m:e>")
                || (isotope.contains("<m:e>") && isotope.contains("\u{200B}")),
            "expected ZWSP base in <m:e>, got: {isotope}"
        );
        assert!(isotope.contains("14"));
        assert!(isotope.contains('C'));

        let leading_sup =
            render_omml(r"^{14}\mathrm{C}", false).expect("leading sup should convert");
        assert!(leading_sup.contains("<m:sSup>"), "got: {leading_sup}");
        assert!(leading_sup.contains("\u{200B}"), "got: {leading_sup}");
        assert!(leading_sup.contains("14"));

        let leading_sub = render_omml(r"_{2}x", false).expect("leading sub should convert");
        assert!(leading_sub.contains("<m:sSub>"), "got: {leading_sub}");
        assert!(leading_sub.contains("\u{200B}"), "got: {leading_sub}");

        let empty_sub = render_omml(r"{}_{2}x", false).expect("empty-group sub should convert");
        assert!(empty_sub.contains("<m:sSub>"), "got: {empty_sub}");
        assert!(empty_sub.contains("\u{200B}"), "got: {empty_sub}");
    }

    #[test]
    fn substack_single_row_unwraps_and_multi_row_uses_undelimited_matrix() {
        let attention = render_omml(
            r"W_i^K \in \mathbb{R}^{d_{\substack{\text{model}}} \times d_k}",
            false,
        )
        .expect("PaddleOCR-VL-1.8 attention expression should convert");
        assert!(attention.contains("<m:sSubSup>"), "got: {attention}");
        assert!(attention.contains("<m:sSub>"), "got: {attention}");
        assert!(attention.contains("∈"), "got: {attention}");
        assert!(attention.contains("×"), "got: {attention}");
        assert!(
            attention.contains("<m:rPr><m:nor/></m:rPr>"),
            "got: {attention}"
        );
        assert!(attention.contains("model"), "got: {attention}");
        assert!(
            !attention.contains("<m:m>"),
            "single-row substack should unwrap without <m:m>: {attention}"
        );
        assert!(
            !attention.contains("<m:d>"),
            "substack must not emit delimiters: {attention}"
        );

        let multi = render_omml(r"\sum_{\substack{i=1 \\ i \neq j}}^n x_i", true)
            .expect("multi-row substack under sum should convert");
        assert!(multi.contains("<m:nary>"), "got: {multi}");
        assert!(multi.contains("<m:m>"), "got: {multi}");
        assert_eq!(multi.matches("<m:mr>").count(), 2, "got: {multi}");
        assert!(
            !multi.contains("<m:d>"),
            "substack must not emit delimiters: {multi}"
        );
        assert!(multi.contains("≠"), "got: {multi}");

        let trailing_single =
            render_omml(r"d_{\substack{\text{model} \\}}", false).expect("trailing \\\\ single");
        assert!(!trailing_single.contains("<m:m>"), "got: {trailing_single}");
        assert!(trailing_single.contains("model"), "got: {trailing_single}");

        let trailing_multi =
            render_omml(r"\sum_{\substack{a \\ b \\}} x", false).expect("trailing \\\\ multi");
        assert_eq!(
            trailing_multi.matches("<m:mr>").count(),
            2,
            "got: {trailing_multi}"
        );

        let nested = render_omml(
            r"\substack{\frac{a}{b} \\ \{c\} \\ \begin{pmatrix} p \\ q \end{pmatrix}}",
            false,
        )
        .expect("nested braces and matrix inside substack should convert");
        // Outer substack has 3 rows; inner pmatrix adds 2 rows.
        assert_eq!(nested.matches("<m:m>").count(), 2, "got: {nested}");
        assert_eq!(nested.matches("<m:mr>").count(), 5, "got: {nested}");
        assert!(nested.contains("<m:f>"), "got: {nested}");
        assert!(
            nested.contains("<m:t xml:space=\"preserve\">{</m:t>"),
            "got: {nested}"
        );
        assert!(
            nested.contains("<m:t xml:space=\"preserve\">c</m:t>"),
            "got: {nested}"
        );
        assert!(
            nested.contains("<m:t xml:space=\"preserve\">}</m:t>"),
            "got: {nested}"
        );

        let empty_substack =
            render_omml(r"d_{\substack{}}", false).expect("empty substack should convert");
        assert!(empty_substack.contains("<m:sSub>"), "got: {empty_substack}");

        for bad in [r"\substack x", r"\substack{a", r"\substack{\unknowncmd}"] {
            assert!(
                matches!(render_omml(bad, false), Err(OmmlWriteError::Fallback)),
                "expected Fallback for malformed input: {bad}"
            );
        }

        let deep_substack = format!(
            "{}x{}",
            r"\substack{".repeat(MAX_OMML_DEPTH + 1),
            "}".repeat(MAX_OMML_DEPTH + 1)
        );
        assert!(matches!(
            render_omml(&deep_substack, false),
            Err(OmmlWriteError::Fallback)
        ));
    }
}
