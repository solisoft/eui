//! The LaTeX subset (spec 03 §1.5.2), read into a list of nodes. Anything
//! outside it is refused with what and where (§1.5.3), never dropped.

use crate::MathError;

/// TeX's atom classes: what decides the space between two neighbours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    Ord,
    Op,
    Bin,
    Rel,
    Open,
    Close,
    Punct,
    Inner,
}

/// A font style: which alphabet a letter or a digit is drawn from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Face {
    Italic,
    Roman,
    Bold,
    Blackboard,
    Script,
}

/// Fraction styles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Size {
    Auto,
    Display,
    Text,
}

/// The kinds of matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Matrix {
    Plain,
    Paren,
    Bracket,
    Brace,
    Bar,
    DoubleBar,
    Cases,
}

/// A node of a formula.
#[derive(Debug, Clone)]
pub(crate) enum Node {
    Sym(char, Class),
    Group(Vec<Node>),
    Frac {
        num: Vec<Node>,
        den: Vec<Node>,
        rule: bool,
        size: Size,
        delims: Option<(char, char)>,
    },
    Sqrt {
        index: Option<Vec<Node>>,
        body: Vec<Node>,
    },
    Scripts {
        base: Box<Node>,
        sub: Option<Vec<Node>>,
        sup: Option<Vec<Node>>,
    },
    /// A big operator or a function name; `limits`: `None` is the default.
    Op {
        ch: Option<char>,
        name: String,
        limits: Option<bool>,
        big: bool,
    },
    Accent(char, Vec<Node>),
    Over(Vec<Node>),
    Under(Vec<Node>),
    Fenced(Option<char>, Vec<Node>, Option<char>),
    Matrix(Matrix, Vec<Vec<Vec<Node>>>),
    Text(String),
    Space(f64),
}

impl Node {
    pub(crate) fn class(&self) -> Class {
        match self {
            Node::Sym(_, c) => *c,
            Node::Op { .. } => Class::Op,
            Node::Frac { .. } | Node::Fenced(..) => Class::Inner,
            Node::Scripts { base, .. } => base.class(),
            _ => Class::Ord,
        }
    }
}

/// The most a source may hold, in bytes (§1.5.4).
pub const MAX_SOURCE: usize = 4096;
/// How deep groups may nest.
pub const MAX_DEPTH: usize = 32;
/// The most rows, and the most columns, of a matrix.
pub const MAX_CELLS: usize = 16;

/// What ended a list.
#[derive(Debug, Clone, PartialEq, Eq)]
enum End {
    Eof,
    Brace,
    Bracket,
    Amp,
    Row,
    Right,
    Env(String),
}

struct Parser {
    chars: Vec<char>,
    at: usize,
    depth: usize,
    /// Inside `\sqrt[…]`: a `]` ends the list.
    bracket_arg: bool,
}

fn err(message: impl Into<String>, at: usize) -> MathError {
    MathError { message: message.into(), at }
}

/// Reads a formula.
pub(crate) fn parse(src: &str) -> Result<Vec<Node>, MathError> {
    if src.len() > MAX_SOURCE {
        return Err(err(format!("the formula is longer than {MAX_SOURCE} bytes"), 0));
    }
    let mut p = Parser { chars: src.chars().collect(), at: 0, depth: 0, bracket_arg: false };
    let (list, end) = p.list(Face::Italic, false, false)?;
    match end {
        End::Eof => Ok(list),
        End::Brace => Err(err("unexpected }", p.at.saturating_sub(1))),
        End::Right => Err(err("\\right without \\left", p.at)),
        End::Env(name) => Err(err(format!("\\end{{{name}}} without \\begin"), p.at)),
        End::Amp | End::Row => Err(err("& or \\\\ outside a matrix", p.at)),
        End::Bracket => Err(err("unexpected ]", p.at)),
    }
}

/// The italic letter, or the letter in `face`'s alphabet, as the font has it.
pub(crate) fn styled(ch: char, face: Face) -> char {
    let off = |base: u32, from: char| char::from_u32(base + (u32::from(ch) - u32::from(from)));
    let mapped = match face {
        Face::Roman => None,
        Face::Italic => match ch {
            'h' => Some('\u{210E}'),
            'a'..='z' => off(0x1D44E, 'a'),
            'A'..='Z' => off(0x1D434, 'A'),
            'α'..='ω' => off(0x1D6FC, 'α'),
            'ϵ' => Some('\u{1D716}'),
            'ϑ' => Some('\u{1D717}'),
            'ϰ' => Some('\u{1D718}'),
            'ϕ' => Some('\u{1D719}'),
            'ϱ' => Some('\u{1D71A}'),
            'ϖ' => Some('\u{1D71B}'),
            _ => None,
        },
        Face::Bold => match ch {
            'A'..='Z' => off(0x1D400, 'A'),
            'a'..='z' => off(0x1D41A, 'a'),
            '0'..='9' => off(0x1D7CE, '0'),
            _ => None,
        },
        Face::Blackboard => match ch {
            'C' => Some('ℂ'),
            'H' => Some('ℍ'),
            'N' => Some('ℕ'),
            'P' => Some('ℙ'),
            'Q' => Some('ℚ'),
            'R' => Some('ℝ'),
            'Z' => Some('ℤ'),
            'A'..='Z' => off(0x1D538, 'A'),
            'a'..='z' => off(0x1D552, 'a'),
            '0'..='9' => off(0x1D7D8, '0'),
            _ => None,
        },
        Face::Script => match ch {
            'B' => Some('ℬ'),
            'E' => Some('ℰ'),
            'F' => Some('ℱ'),
            'H' => Some('ℋ'),
            'I' => Some('ℐ'),
            'L' => Some('ℒ'),
            'M' => Some('ℳ'),
            'R' => Some('ℛ'),
            'e' => Some('ℯ'),
            'g' => Some('ℊ'),
            'o' => Some('ℴ'),
            'A'..='Z' => off(0x1D49C, 'A'),
            'a'..='z' => off(0x1D4B6, 'a'),
            _ => None,
        },
    };
    mapped.filter(|m| crate::font::font().gid(*m).is_some()).unwrap_or(ch)
}

/// A single character's class, outside a command.
fn char_class(ch: char) -> Option<Class> {
    Some(match ch {
        '+' | '-' | '*' => Class::Bin,
        '=' | '<' | '>' | ':' => Class::Rel,
        '(' | '[' => Class::Open,
        ')' | ']' | '!' | '?' => Class::Close,
        ',' | ';' => Class::Punct,
        '.' | '/' | '|' | '@' | '"' => Class::Ord,
        c if c.is_ascii_alphanumeric() => Class::Ord,
        _ => return None,
    })
}

/// What a command is.
enum Cmd {
    Sym(char, Class),
    Greek(char),
    Op(char, bool),
    Func(&'static str, bool),
    Accent(char),
    Frac(Size),
    Binom(Size),
    Sqrt,
    Left,
    Right,
    Space(f64),
    Face(Face),
    Text,
    Operatorname,
    Begin,
    End,
    Overline,
    Underline,
    Limits,
}

fn command(name: &str) -> Option<Cmd> {
    use Class::*;
    let sym = |c: char, k: Class| Some(Cmd::Sym(c, k));
    match name {
        "," => Some(Cmd::Space(3.0 / 18.0)),
        ":" | ">" => Some(Cmd::Space(4.0 / 18.0)),
        ";" => Some(Cmd::Space(5.0 / 18.0)),
        "!" => Some(Cmd::Space(-3.0 / 18.0)),
        " " => Some(Cmd::Space(1.0 / 3.0)),
        "quad" => Some(Cmd::Space(1.0)),
        "qquad" => Some(Cmd::Space(2.0)),
        "{" | "lbrace" => sym('{', Open),
        "}" | "rbrace" => sym('}', Close),
        "|" | "Vert" => sym('‖', Ord),
        "vert" => sym('|', Ord),
        "lvert" => sym('|', Open),
        "rvert" => sym('|', Close),
        "lVert" => sym('‖', Open),
        "rVert" => sym('‖', Close),
        "langle" => sym('⟨', Open),
        "rangle" => sym('⟩', Close),
        "lfloor" => sym('⌊', Open),
        "rfloor" => sym('⌋', Close),
        "lceil" => sym('⌈', Open),
        "rceil" => sym('⌉', Close),
        "backslash" => sym('\\', Ord),
        "%" => sym('%', Ord),
        "#" => sym('#', Ord),
        "&" => sym('&', Ord),
        "_" => sym('_', Ord),
        "$" => sym('$', Ord),
        // Greek: lower case italic, upper case upright, as TeX sets them.
        "alpha" => Some(Cmd::Greek('α')),
        "beta" => Some(Cmd::Greek('β')),
        "gamma" => Some(Cmd::Greek('γ')),
        "delta" => Some(Cmd::Greek('δ')),
        "epsilon" => Some(Cmd::Greek('ϵ')),
        "varepsilon" => Some(Cmd::Greek('ε')),
        "zeta" => Some(Cmd::Greek('ζ')),
        "eta" => Some(Cmd::Greek('η')),
        "theta" => Some(Cmd::Greek('θ')),
        "vartheta" => Some(Cmd::Greek('ϑ')),
        "iota" => Some(Cmd::Greek('ι')),
        "kappa" => Some(Cmd::Greek('κ')),
        "lambda" => Some(Cmd::Greek('λ')),
        "mu" => Some(Cmd::Greek('μ')),
        "nu" => Some(Cmd::Greek('ν')),
        "xi" => Some(Cmd::Greek('ξ')),
        "omicron" => Some(Cmd::Greek('ο')),
        "pi" => Some(Cmd::Greek('π')),
        "varpi" => Some(Cmd::Greek('ϖ')),
        "rho" => Some(Cmd::Greek('ρ')),
        "varrho" => Some(Cmd::Greek('ϱ')),
        "sigma" => Some(Cmd::Greek('σ')),
        "varsigma" => Some(Cmd::Greek('ς')),
        "tau" => Some(Cmd::Greek('τ')),
        "upsilon" => Some(Cmd::Greek('υ')),
        "phi" => Some(Cmd::Greek('ϕ')),
        "varphi" => Some(Cmd::Greek('φ')),
        "chi" => Some(Cmd::Greek('χ')),
        "psi" => Some(Cmd::Greek('ψ')),
        "omega" => Some(Cmd::Greek('ω')),
        "Gamma" => sym('Γ', Ord),
        "Delta" => sym('Δ', Ord),
        "Theta" => sym('Θ', Ord),
        "Lambda" => sym('Λ', Ord),
        "Xi" => sym('Ξ', Ord),
        "Pi" => sym('Π', Ord),
        "Sigma" => sym('Σ', Ord),
        "Upsilon" => sym('Υ', Ord),
        "Phi" => sym('Φ', Ord),
        "Psi" => sym('Ψ', Ord),
        "Omega" => sym('Ω', Ord),
        // Ordinary symbols.
        "infty" => sym('∞', Ord),
        "partial" => sym('∂', Ord),
        "nabla" => sym('∇', Ord),
        "forall" => sym('∀', Ord),
        "exists" => sym('∃', Ord),
        "nexists" => sym('∄', Ord),
        "emptyset" | "varnothing" => sym('∅', Ord),
        "neg" | "lnot" => sym('¬', Ord),
        "ell" => sym('ℓ', Ord),
        "hbar" => sym('ℏ', Ord),
        "Re" => sym('ℜ', Ord),
        "Im" => sym('ℑ', Ord),
        "aleph" => sym('ℵ', Ord),
        "prime" => sym('′', Ord),
        "angle" => sym('∠', Ord),
        "top" => sym('⊤', Ord),
        "bot" => sym('⊥', Ord),
        "ldots" | "dots" => sym('…', Inner),
        "cdots" => sym('⋯', Inner),
        "vdots" => sym('⋮', Ord),
        "ddots" => sym('⋱', Inner),
        // Binary operators.
        "pm" => sym('±', Bin),
        "mp" => sym('∓', Bin),
        "times" => sym('×', Bin),
        "div" => sym('÷', Bin),
        "cdot" => sym('⋅', Bin),
        "ast" => sym('∗', Bin),
        "star" => sym('⋆', Bin),
        "circ" => sym('∘', Bin),
        "bullet" => sym('∙', Bin),
        "cup" => sym('∪', Bin),
        "cap" => sym('∩', Bin),
        "setminus" => sym('∖', Bin),
        "wedge" | "land" => sym('∧', Bin),
        "vee" | "lor" => sym('∨', Bin),
        "oplus" => sym('⊕', Bin),
        "ominus" => sym('⊖', Bin),
        "otimes" => sym('⊗', Bin),
        "odot" => sym('⊙', Bin),
        // Relations.
        "le" | "leq" => sym('≤', Rel),
        "ge" | "geq" => sym('≥', Rel),
        "ne" | "neq" => sym('≠', Rel),
        "approx" => sym('≈', Rel),
        "equiv" => sym('≡', Rel),
        "sim" => sym('∼', Rel),
        "simeq" => sym('≃', Rel),
        "cong" => sym('≅', Rel),
        "propto" => sym('∝', Rel),
        "ll" => sym('≪', Rel),
        "gg" => sym('≫', Rel),
        "in" => sym('∈', Rel),
        "notin" => sym('∉', Rel),
        "ni" => sym('∋', Rel),
        "subset" => sym('⊂', Rel),
        "supset" => sym('⊃', Rel),
        "subseteq" => sym('⊆', Rel),
        "supseteq" => sym('⊇', Rel),
        "mid" => sym('∣', Rel),
        "parallel" => sym('∥', Rel),
        "perp" => sym('⟂', Rel),
        "to" | "rightarrow" => sym('→', Rel),
        "leftarrow" | "gets" => sym('←', Rel),
        "leftrightarrow" => sym('↔', Rel),
        "Rightarrow" | "implies" => sym('⇒', Rel),
        "Leftarrow" => sym('⇐', Rel),
        "Leftrightarrow" | "iff" => sym('⇔', Rel),
        "mapsto" => sym('↦', Rel),
        "uparrow" => sym('↑', Rel),
        "downarrow" => sym('↓', Rel),
        "longrightarrow" => sym('⟶', Rel),
        "longleftarrow" => sym('⟵', Rel),
        "Longrightarrow" => sym('⟹', Rel),
        // Big operators, with limits by default or not.
        "sum" => Some(Cmd::Op('∑', true)),
        "prod" => Some(Cmd::Op('∏', true)),
        "coprod" => Some(Cmd::Op('∐', true)),
        "int" => Some(Cmd::Op('∫', false)),
        "iint" => Some(Cmd::Op('∬', false)),
        "iiint" => Some(Cmd::Op('∭', false)),
        "oint" => Some(Cmd::Op('∮', false)),
        "bigcup" => Some(Cmd::Op('⋃', true)),
        "bigcap" => Some(Cmd::Op('⋂', true)),
        "bigvee" => Some(Cmd::Op('⋁', true)),
        "bigwedge" => Some(Cmd::Op('⋀', true)),
        "bigoplus" => Some(Cmd::Op('⨁', true)),
        "bigotimes" => Some(Cmd::Op('⨂', true)),
        "bigodot" => Some(Cmd::Op('⨀', true)),
        // Function names.
        "lim" => Some(Cmd::Func("lim", true)),
        "limsup" => Some(Cmd::Func("lim sup", true)),
        "liminf" => Some(Cmd::Func("lim inf", true)),
        "max" => Some(Cmd::Func("max", true)),
        "min" => Some(Cmd::Func("min", true)),
        "sup" => Some(Cmd::Func("sup", true)),
        "inf" => Some(Cmd::Func("inf", true)),
        "det" => Some(Cmd::Func("det", true)),
        "gcd" => Some(Cmd::Func("gcd", true)),
        "Pr" => Some(Cmd::Func("Pr", true)),
        "argmax" => Some(Cmd::Func("arg max", true)),
        "argmin" => Some(Cmd::Func("arg min", true)),
        "sin" => Some(Cmd::Func("sin", false)),
        "cos" => Some(Cmd::Func("cos", false)),
        "tan" => Some(Cmd::Func("tan", false)),
        "cot" => Some(Cmd::Func("cot", false)),
        "sec" => Some(Cmd::Func("sec", false)),
        "csc" => Some(Cmd::Func("csc", false)),
        "arcsin" => Some(Cmd::Func("arcsin", false)),
        "arccos" => Some(Cmd::Func("arccos", false)),
        "arctan" => Some(Cmd::Func("arctan", false)),
        "sinh" => Some(Cmd::Func("sinh", false)),
        "cosh" => Some(Cmd::Func("cosh", false)),
        "tanh" => Some(Cmd::Func("tanh", false)),
        "log" => Some(Cmd::Func("log", false)),
        "ln" => Some(Cmd::Func("ln", false)),
        "lg" => Some(Cmd::Func("lg", false)),
        "exp" => Some(Cmd::Func("exp", false)),
        "dim" => Some(Cmd::Func("dim", false)),
        "ker" => Some(Cmd::Func("ker", false)),
        "deg" => Some(Cmd::Func("deg", false)),
        "arg" => Some(Cmd::Func("arg", false)),
        "hom" => Some(Cmd::Func("hom", false)),
        "operatorname" => Some(Cmd::Operatorname),
        "limits" | "nolimits" => Some(Cmd::Limits),
        // Accents.
        "hat" => Some(Cmd::Accent('\u{302}')),
        "check" => Some(Cmd::Accent('\u{30C}')),
        "tilde" => Some(Cmd::Accent('\u{303}')),
        "acute" => Some(Cmd::Accent('\u{301}')),
        "grave" => Some(Cmd::Accent('\u{300}')),
        "dot" => Some(Cmd::Accent('\u{307}')),
        "ddot" => Some(Cmd::Accent('\u{308}')),
        "breve" => Some(Cmd::Accent('\u{306}')),
        "bar" => Some(Cmd::Accent('\u{304}')),
        "vec" => Some(Cmd::Accent('\u{20D7}')),
        "overline" => Some(Cmd::Overline),
        "underline" => Some(Cmd::Underline),
        // Structures.
        "frac" => Some(Cmd::Frac(Size::Auto)),
        "dfrac" => Some(Cmd::Frac(Size::Display)),
        "tfrac" => Some(Cmd::Frac(Size::Text)),
        "binom" => Some(Cmd::Binom(Size::Auto)),
        "dbinom" => Some(Cmd::Binom(Size::Display)),
        "tbinom" => Some(Cmd::Binom(Size::Text)),
        "sqrt" => Some(Cmd::Sqrt),
        "left" => Some(Cmd::Left),
        "right" => Some(Cmd::Right),
        "text" | "textrm" | "mbox" => Some(Cmd::Text),
        "mathrm" => Some(Cmd::Face(Face::Roman)),
        "mathit" => Some(Cmd::Face(Face::Italic)),
        "mathbf" => Some(Cmd::Face(Face::Bold)),
        "mathbb" => Some(Cmd::Face(Face::Blackboard)),
        "mathcal" => Some(Cmd::Face(Face::Script)),
        "begin" => Some(Cmd::Begin),
        "end" => Some(Cmd::End),
        _ => None,
    }
}

/// A delimiter after `\left` or `\right`: `None` is the empty `.`.
fn delimiter(tok: &Tok) -> Option<Option<char>> {
    match tok {
        Tok::Char('.') => Some(None),
        Tok::Char(c @ ('(' | ')' | '[' | ']' | '|' | '/')) => Some(Some(*c)),
        Tok::Cmd(name) => match command(name) {
            Some(Cmd::Sym(c, Class::Open | Class::Close)) => Some(Some(c)),
            Some(Cmd::Sym(c @ ('‖' | '|'), _)) => Some(Some(c)),
            _ if name == "backslash" => Some(Some('\\')),
            _ => None,
        },
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    Char(char),
    Cmd(String),
    Open,
    Close,
    Sup,
    Sub,
    Amp,
    Eof,
}

impl Parser {
    fn skip_space(&mut self) {
        while self.chars.get(self.at).is_some_and(|c| c.is_whitespace()) {
            self.at += 1;
        }
    }

    /// The next token, and where it starts.
    fn token(&mut self) -> (Tok, usize) {
        self.skip_space();
        let at = self.at;
        let Some(&c) = self.chars.get(self.at) else { return (Tok::Eof, at) };
        self.at += 1;
        let tok = match c {
            '{' => Tok::Open,
            '}' => Tok::Close,
            '^' => Tok::Sup,
            '_' => Tok::Sub,
            '&' => Tok::Amp,
            '\\' => {
                let start = self.at;
                while self.chars.get(self.at).is_some_and(|c| c.is_ascii_alphabetic()) {
                    self.at += 1;
                }
                if self.at == start {
                    match self.chars.get(self.at) {
                        Some(&c) => {
                            self.at += 1;
                            Tok::Cmd(c.to_string())
                        }
                        None => Tok::Cmd(String::new()),
                    }
                } else {
                    Tok::Cmd(self.chars[start..self.at].iter().collect())
                }
            }
            c => Tok::Char(c),
        };
        (tok, at)
    }

    fn peek(&mut self) -> Tok {
        let save = self.at;
        let (t, _) = self.token();
        self.at = save;
        t
    }

    fn enter(&mut self, at: usize) -> Result<(), MathError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(err(format!("groups nest deeper than {MAX_DEPTH}"), at));
        }
        Ok(())
    }

    /// A required argument: a group, or one token.
    fn arg(&mut self, face: Face) -> Result<Vec<Node>, MathError> {
        let (tok, at) = self.token();
        match tok {
            Tok::Open => {
                self.enter(at)?;
                let (list, end) = self.list(face, false, false)?;
                self.depth -= 1;
                if end != End::Brace {
                    return Err(err("missing }", self.at));
                }
                Ok(list)
            }
            Tok::Eof => Err(err("missing argument", at)),
            Tok::Close => Err(err("missing argument", at)),
            Tok::Sup | Tok::Sub | Tok::Amp => Err(err("missing argument", at)),
            tok => {
                let mut out = Vec::new();
                self.atom(tok, at, face, &mut out)?;
                Ok(out)
            }
        }
    }

    /// The text of a `{…}` group, raw.
    fn raw_group(&mut self) -> Result<String, MathError> {
        self.skip_space();
        let at = self.at;
        if self.chars.get(self.at) != Some(&'{') {
            return Err(err("missing {", at));
        }
        self.at += 1;
        let mut depth = 1usize;
        let mut out = String::new();
        while let Some(&c) = self.chars.get(self.at) {
            self.at += 1;
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(out);
                    }
                }
                '\\' => {
                    if let Some(&n) = self.chars.get(self.at) {
                        self.at += 1;
                        if matches!(n, '{' | '}' | '\\' | '%' | '&' | '#' | '_' | '$') {
                            out.push(n);
                        } else if n == ' ' {
                            out.push(' ');
                        } else {
                            return Err(err(format!("unknown command \\{n} in text"), self.at - 2));
                        }
                    }
                    continue;
                }
                _ => {}
            }
            if depth > 0 && !(c == '{' || c == '}') {
                out.push(c);
            }
        }
        Err(err("missing }", self.at))
    }

    /// Reads nodes up to whatever ends the list.
    fn list(&mut self, face: Face, in_matrix: bool, in_left: bool) -> Result<(Vec<Node>, End), MathError> {
        let mut out: Vec<Node> = Vec::new();
        loop {
            let (tok, at) = self.token();
            match tok {
                Tok::Eof => return Ok((out, End::Eof)),
                Tok::Close => return Ok((out, End::Brace)),
                Tok::Amp if in_matrix => return Ok((out, End::Amp)),
                Tok::Amp => return Err(err("& outside a matrix", at)),
                Tok::Char(']') if self.bracket_arg => return Ok((out, End::Bracket)),
                Tok::Sup | Tok::Sub => {
                    let is_sup = tok == Tok::Sup;
                    let script = self.arg(face)?;
                    let base = out.pop().unwrap_or(Node::Group(Vec::new()));
                    let node = match base {
                        Node::Scripts { base, sub, sup } => {
                            if (is_sup && sup.is_some()) || (!is_sup && sub.is_some()) {
                                return Err(err(if is_sup { "double superscript" } else { "double subscript" }, at));
                            }
                            if is_sup {
                                Node::Scripts { base, sub, sup: Some(script) }
                            } else {
                                Node::Scripts { base, sub: Some(script), sup }
                            }
                        }
                        base => {
                            let (sub, sup) = if is_sup { (None, Some(script)) } else { (Some(script), None) };
                            Node::Scripts { base: Box::new(base), sub, sup }
                        }
                    };
                    out.push(node);
                }
                Tok::Cmd(ref name) if name == "\\" => {
                    if in_matrix {
                        return Ok((out, End::Row));
                    }
                    return Err(err("\\\\ outside a matrix", at));
                }
                Tok::Cmd(ref name) if name == "right" => {
                    if in_left {
                        return Ok((out, End::Right));
                    }
                    return Err(err("\\right without \\left", at));
                }
                Tok::Cmd(ref name) if name == "end" => {
                    let env = self.raw_group()?;
                    return Ok((out, End::Env(env)));
                }
                Tok::Cmd(ref name) if name == "limits" || name == "nolimits" => {
                    let want = name == "limits";
                    match out.last_mut() {
                        Some(Node::Op { limits, .. }) => *limits = Some(want),
                        _ => return Err(err(format!("\\{name} after something that is not an operator"), at)),
                    }
                }
                tok => self.atom(tok, at, face, &mut out)?,
            }
        }
    }

    /// One atom: a character, a command and its arguments, or a group.
    fn atom(&mut self, tok: Tok, at: usize, face: Face, out: &mut Vec<Node>) -> Result<(), MathError> {
        match tok {
            Tok::Open => {
                self.enter(at)?;
                let (list, end) = self.list(face, false, false)?;
                self.depth -= 1;
                if end != End::Brace {
                    return Err(err("missing }", self.at));
                }
                out.push(Node::Group(list));
            }
            Tok::Char('\'') => out.push(Node::Sym('′', Class::Ord)),
            Tok::Char(c) => {
                let Some(class) = char_class(c) else {
                    return Err(err(format!("unexpected character {c}"), at));
                };
                let ch = match c {
                    '-' => '−',
                    '*' => '∗',
                    c if c.is_ascii_alphabetic() => styled(c, face),
                    c if c.is_ascii_digit() && face != Face::Italic => styled(c, face),
                    c => c,
                };
                out.push(Node::Sym(ch, class));
            }
            Tok::Cmd(name) => self.command(&name, at, face, out)?,
            Tok::Eof | Tok::Close | Tok::Sup | Tok::Sub | Tok::Amp => return Err(err("missing argument", at)),
        }
        Ok(())
    }

    fn command(&mut self, name: &str, at: usize, face: Face, out: &mut Vec<Node>) -> Result<(), MathError> {
        let Some(cmd) = command(name) else {
            return Err(err(format!("unknown command \\{name}"), at));
        };
        match cmd {
            Cmd::Sym(c, k) => out.push(Node::Sym(c, k)),
            Cmd::Greek(c) => out.push(Node::Sym(if face == Face::Roman { c } else { styled(c, Face::Italic) }, Class::Ord)),
            Cmd::Op(c, limits) => out.push(Node::Op { ch: Some(c), name: String::new(), limits: if limits { None } else { Some(false) }, big: true }),
            Cmd::Func(f, limits) => out.push(Node::Op { ch: None, name: f.to_string(), limits: if limits { None } else { Some(false) }, big: false }),
            Cmd::Operatorname => {
                let star = self.chars.get(self.at) == Some(&'*');
                if star {
                    self.at += 1;
                }
                let name = self.raw_group()?;
                out.push(Node::Op { ch: None, name, limits: if star { None } else { Some(false) }, big: false });
            }
            Cmd::Accent(c) => {
                let body = self.arg(face)?;
                out.push(Node::Accent(c, body));
            }
            Cmd::Overline => {
                let body = self.arg(face)?;
                out.push(Node::Over(body));
            }
            Cmd::Underline => {
                let body = self.arg(face)?;
                out.push(Node::Under(body));
            }
            Cmd::Frac(size) => {
                let num = self.arg(face)?;
                let den = self.arg(face)?;
                out.push(Node::Frac { num, den, rule: true, size, delims: None });
            }
            Cmd::Binom(size) => {
                let num = self.arg(face)?;
                let den = self.arg(face)?;
                out.push(Node::Frac { num, den, rule: false, size, delims: Some(('(', ')')) });
            }
            Cmd::Sqrt => {
                let index = if self.peek() == Tok::Char('[') {
                    self.token();
                    self.enter(at)?;
                    let saved = self.bracket_arg;
                    self.bracket_arg = true;
                    let (list, end) = self.list(face, false, false)?;
                    self.bracket_arg = saved;
                    self.depth -= 1;
                    if end != End::Bracket {
                        return Err(err("missing ] after \\sqrt[", self.at));
                    }
                    Some(list)
                } else {
                    None
                };
                let body = self.arg(face)?;
                out.push(Node::Sqrt { index, body });
            }
            Cmd::Left => {
                let (tok, dat) = self.token();
                let Some(left) = delimiter(&tok) else {
                    return Err(err("\\left needs a delimiter", dat));
                };
                self.enter(at)?;
                let (body, end) = self.list(face, false, true)?;
                self.depth -= 1;
                if end != End::Right {
                    return Err(err("\\left without \\right", at));
                }
                let (tok, dat) = self.token();
                let Some(right) = delimiter(&tok) else {
                    return Err(err("\\right needs a delimiter", dat));
                };
                out.push(Node::Fenced(left, body, right));
            }
            Cmd::Right => return Err(err("\\right without \\left", at)),
            Cmd::Space(em) => out.push(Node::Space(em)),
            Cmd::Face(f) => {
                let body = self.arg(f)?;
                out.push(Node::Group(body));
            }
            Cmd::Text => {
                let text = self.raw_group()?;
                out.push(Node::Text(text));
            }
            Cmd::Begin => {
                let env = self.raw_group()?;
                let kind = match env.as_str() {
                    "matrix" => Matrix::Plain,
                    "pmatrix" => Matrix::Paren,
                    "bmatrix" => Matrix::Bracket,
                    "Bmatrix" => Matrix::Brace,
                    "vmatrix" => Matrix::Bar,
                    "Vmatrix" => Matrix::DoubleBar,
                    "cases" => Matrix::Cases,
                    other => return Err(err(format!("unknown environment {other}"), at)),
                };
                self.enter(at)?;
                let mut rows: Vec<Vec<Vec<Node>>> = Vec::new();
                let mut row: Vec<Vec<Node>> = Vec::new();
                loop {
                    let (cell, end) = self.list(face, true, false)?;
                    row.push(cell);
                    if row.len() > MAX_CELLS {
                        return Err(err(format!("a matrix has at most {MAX_CELLS} columns"), self.at));
                    }
                    match end {
                        End::Amp => {}
                        End::Row => rows.push(std::mem::take(&mut row)),
                        End::Env(name) if name == env => {
                            // A last row left empty by a trailing \\ is no row.
                            if !(row.len() == 1 && row.first().is_some_and(Vec::is_empty) && !rows.is_empty()) {
                                rows.push(row);
                            }
                            break;
                        }
                        End::Env(name) => return Err(err(format!("\\begin{{{env}}} ended by \\end{{{name}}}"), self.at)),
                        _ => return Err(err(format!("missing \\end{{{env}}}"), self.at)),
                    }
                    if rows.len() > MAX_CELLS {
                        return Err(err(format!("a matrix has at most {MAX_CELLS} rows"), self.at));
                    }
                }
                self.depth -= 1;
                out.push(Node::Matrix(kind, rows));
            }
            Cmd::End => return Err(err("\\end without \\begin", at)),
            Cmd::Limits => return Err(err(format!("\\{name} after something that is not an operator"), at)),
        }
        Ok(())
    }
}
