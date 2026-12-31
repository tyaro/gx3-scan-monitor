use super::globals::Constants;
use crate::Result;
use std::collections::BTreeSet;
use gx3sim_ir::plcopen::{Binary, Type};

#[derive(Clone)]
pub(super) enum Expr {
    Bool(bool),
    /// As it is written, `100` or `16#64`: it takes the type of what it is used with.
    Number { value: i64, hex: bool },
    /// The value of an INT constant. The next ones are those of the other types.
    Int(i16),
    Word(u16),
    Dint(i32),
    Real(f32),
    Name(String),
    Element(Element),
    Not(Box<Expr>),
    Binary(Binary, Box<Expr>, Box<Expr>),
    Call(String, Vec<Argument>),
    /// `-value`, but not `-5`, which is a number.
    Negate(Box<Expr>),
    /// `WORD_TO_INT(value)`: from, to.
    Convert(Type, Type, Box<Expr>),
}

impl Expr {
    pub(super) fn binary(op: Binary, left: Self, right: Self) -> Self {
        Self::Binary(op, Box::new(left), Box::new(right))
    }
}

/// `LANES[I + 1].TRACK[2]` as the path `LANES[?].TRACK[2]` and its indexes that are not constants.
#[derive(Clone)]
pub(super) struct Element {
    pub(super) path: String,
    pub(super) indexes: Vec<Expr>,
}

#[derive(Clone)]
pub(super) enum Argument {
    Input(Option<String>, Expr),
    InOut(Option<String>, Expr),
    /// The actual is a `Name` or an `Element`.
    Output(String, Expr),
}

pub(super) enum Statement {
    Assign(String, Expr),
    DiagramSource(String, Expr),
    DiagramSink(String, Expr),
    Call(String, Vec<Argument>),
    BlockType(String, String),
    If(Expr, Vec<Statement>, Vec<Statement>),
    AssignElement(Element, Expr),
    For { control: String, first: Expr, last: Expr, step: Expr, body: Vec<Statement> },
    Case(Expr, Vec<Arm>, Vec<Statement>),
    Exit,
}

/// The label ranges of a CASE branch, both ends included, and its body.
pub(super) type Arm = (Vec<(i16, i16)>, Vec<Statement>);

/// Whether the body has something that only the direct trial reads.
pub(super) fn trial_only(body: &[Statement]) -> bool {
    beyond(body, false)
}

/// Whether the body has something that is not written into a GX3 or compared with one. Division and
/// the other three comparisons were compared with the CPU simulator, on INT values.
pub(super) fn not_for_gx3(body: &[Statement]) -> bool {
    beyond(body, true)
}

fn beyond(body: &[Statement], gx3: bool) -> bool {
    fn element(expr: &Expr, gx3: bool) -> bool {
        match expr {
            Expr::Element(_) => true,
            Expr::Not(inner) => element(inner, gx3),
            Expr::Binary(op, left, right) => {
                let known = matches!(
                    op,
                    Binary::Add | Binary::Subtract | Binary::Multiply | Binary::And | Binary::Or
                        | Binary::Equal | Binary::Less | Binary::Greater
                ) || gx3
                    && matches!(op, Binary::Divide | Binary::NotEqual | Binary::LessEqual | Binary::GreaterEqual);
                !known || element(left, gx3) || element(right, gx3)
            }
            Expr::Call(_, args) => arguments(args, gx3),
            Expr::Negate(_) | Expr::Convert(..) | Expr::Word(_) | Expr::Real(_) => true,
            Expr::Number { value, hex } => *hex || i16::try_from(*value).is_err(),
            Expr::Bool(_) | Expr::Int(_) | Expr::Dint(_) | Expr::Name(_) => false,
        }
    }
    fn arguments(args: &[Argument], gx3: bool) -> bool {
        args.iter().any(|arg| match arg {
            Argument::Input(_, value) | Argument::InOut(_, value) | Argument::Output(_, value) => element(value, gx3),
        })
    }
    body.iter().any(|statement| match statement {
        Statement::AssignElement(..) | Statement::For { .. } | Statement::Case(..) | Statement::Exit => true,
        Statement::Assign(_, value) | Statement::DiagramSource(_, value) | Statement::DiagramSink(_, value) => {
            element(value, gx3)
        }
        Statement::Call(target, args) => matches!(target.as_str(), "EI" | "DI" | "DATERD") || arguments(args, gx3),
        Statement::BlockType(..) => false,
        Statement::If(condition, yes, no) => element(condition, gx3) || beyond(yes, gx3) || beyond(no, gx3),
    })
}

/// `WORD_TO_INT` as WORD and INT.
pub(super) fn conversion(name: &str) -> Option<(Type, Type)> {
    let (from, to) = name.split_once("_TO_")?;
    let integer = |name| super::elementary(name).filter(|ty| *ty != Type::Real);
    let (from, to) = (integer(from)?, integer(to)?);
    (from != to).then_some((from, to))
}

/// `100` or `16#64`.
pub(super) fn number(token: &str) -> Option<i64> {
    let (radix, digits) = match token.split_once('#') {
        Some(("16", digits)) => (16, digits),
        Some(_) => return None,
        None => (10, token),
    };
    // A sign is not a part of the digits.
    digits.as_bytes().first().filter(|byte| byte.is_ascii_alphanumeric())?;
    u32::from_str_radix(digits, radix).ok().map(i64::from)
}

/// The constants spelled `H100` in the text, which are `16#100`. `HFF` could be a label that is not declared,
/// so it needs a digit first.
pub(super) fn hexadecimal(text: &str) -> impl Iterator<Item = (String, Expr)> + '_ {
    text.split(|c| !name_char(c)).filter_map(|word| {
        let digits = word.strip_prefix(['H', 'h']).filter(|digits| digits.starts_with(|c: char| c.is_ascii_digit()))?;
        let value = number(&format!("16#{digits}"))?;
        Some((folded(word), Expr::Number { value, hex: true }))
    })
}

/// The length of `1.5` or `1.5E-3` at the start of the text. A letter that follows is a part of it, for the message.
fn real_length(text: &str) -> Option<usize> {
    let digits = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
    let whole = digits(text);
    let fraction = text[whole..].strip_prefix('.').map(digits)?;
    if whole == 0 || fraction == 0 {
        return None;
    }
    let mut end = whole + 1 + fraction;
    if let Some(power) = text[end..].strip_prefix(['E', 'e']) {
        let signed = power.strip_prefix(['+', '-']).unwrap_or(power);
        if digits(signed) > 0 {
            end += 1 + power.len() - signed.len();
        }
    }
    Some(end + text[end..].find(|c| !name_char(c)).unwrap_or(text.len() - end))
}

/// `1.5` or `1.5E-3` as REAL.
fn real(token: &str) -> Result<f32> {
    if token.parse::<f64>().is_err() {
        return Err(format!("不正な実数の定数 {token}"));
    }
    gx3sim_ir::real_constant(token).ok_or_else(|| format!("実数の定数 {token} は REAL の範囲にありません"))
}

pub(super) fn diagram_operator(name: &str) -> Option<(Binary, Type)> {
    Some(match name {
        "ADD" => (Binary::Add, Type::Int),
        "AND" => (Binary::And, Type::Bool),
        "OR" => (Binary::Or, Type::Bool),
        _ => return None,
    })
}

struct Parser<'a> {
    tokens: Vec<&'a str>,
    constants: &'a Constants,
    at: usize,
    depth: usize,
    /// How many FOR loops the statement is in.
    loops: usize,
}

impl<'a> Parser<'a> {
    fn new(mut text: &'a str, constants: &'a Constants) -> Result<Self> {
        let mut tokens = Vec::new();
        while !text.is_empty() {
            text = text.trim_start();
            if text.is_empty() {
                break;
            }
            if let Some(comment) = text.strip_prefix("(*") {
                let (body, rest) = comment.split_once("*)").ok_or("ST: 閉じていないコメント")?;
                if body.contains("(*") {
                    return Err("ST: 入れ子のコメントは未対応です".into());
                }
                text = rest;
                continue;
            }
            if let Some(comment) = text.strip_prefix("//") {
                text = comment.split_once('\n').map_or("", |(_, rest)| rest);
                continue;
            }
            let length = if [":=", "=>", "..", "<>", "<=", ">="].iter().any(|token| text.starts_with(token)) {
                2
            } else if let Some(digits) = text.strip_prefix("16#") {
                3 + digits.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count()
            } else if let Some(length) = real_length(text).filter(|_| tokens.last() != Some(&".")) {
                // After a point, `0.1` is not a number: `Label.0.1`.
                length
            } else if text.starts_with(name_char) {
                text.find(|c| !name_char(c)).unwrap_or(text.len())
            } else if "(),;:+-*/=<>[].".contains(text.as_bytes()[0] as char) {
                1
            } else {
                return Err(format!(
                    "ST: 未対応の文字 {:?}",
                    text.chars().next().unwrap()
                ));
            };
            tokens.push(&text[..length]);
            text = &text[length..];
            if tokens.len() > 32_768 {
                return Err("ST: トークン数の上限を超えました".into());
            }
        }
        Ok(Self {
            tokens,
            constants,
            at: 0,
            depth: 0,
            loops: 0,
        })
    }

    fn peek(&self) -> Option<&'a str> {
        self.tokens.get(self.at).copied()
    }

    fn take(&mut self, expected: &str) -> bool {
        if self
            .peek()
            .is_some_and(|token| token.eq_ignore_ascii_case(expected))
        {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, token: &str) -> Result<()> {
        self.take(token).then_some(()).ok_or_else(|| {
            format!(
                "ST: {token} が必要です（検出: {}）",
                self.peek().unwrap_or("EOF")
            )
        })
    }

    fn next(&mut self) -> Result<&'a str> {
        let token = self.peek().ok_or("ST: 入力の終端です")?;
        self.at += 1;
        Ok(token)
    }

    fn name(&mut self) -> Result<String> {
        ident(self.next()?)
    }

    /// The name of something that is written.
    fn written(&mut self) -> Result<String> {
        let name = self.name()?;
        if self.constants.contains_key(&name) {
            return Err(format!("ST: 定数 {name} には書けません"));
        }
        Ok(name)
    }

    /// The rest of `LABEL[1].MEMBER[2]`, spelled without spaces.
    fn path(&mut self, name: String) -> Result<Expr> {
        let mut path = name;
        let mut indexes = Vec::new();
        loop {
            if self.peek() == Some("[") {
                path = self.indexed_name(path, &mut indexes)?;
            } else if self.peek() == Some(".") {
                self.expect(".")?;
                // `.0` to `.9` is a bit of a word. `.A` to `.F` can also be a member: `Lower::bit`.
                let bit = self.peek().filter(|token| matches!(token.as_bytes(), [b'0'..=b'9']));
                let part = match bit {
                    Some(bit) => {
                        self.at += 1;
                        bit.to_owned()
                    }
                    None => self.name()?,
                };
                path = format!("{path}.{part}");
            } else if indexes.is_empty() {
                return Ok(Expr::Name(path));
            } else {
                return Ok(Expr::Element(Element { path, indexes }));
            }
        }
    }

    fn indexed_name(&mut self, name: String, indexes: &mut Vec<Expr>) -> Result<String> {
        self.expect("[")?;
        if self.tokens.get(self.at + 1) == Some(&"]") {
            let constant = self.peek().and_then(|token| self.constants.get(&folded(token)));
            let index = match constant {
                Some(Expr::Int(index)) => Some(i32::from(*index)),
                Some(Expr::Word(index)) => Some(i32::from(*index)),
                Some(Expr::Dint(index)) => Some(*index),
                Some(Expr::Number { value, .. }) => i32::try_from(*value).ok(),
                Some(_) => return Err("ST: 配列の添字には整数定数が必要です".into()),
                None => None,
            };
            if let Some(index) = index {
                self.at += 2;
                return Ok(format!("{name}[{index}]"));
            }
        }
        let number = self.at + usize::from(self.peek() == Some("-"));
        let constant = self.tokens.get(number).is_some_and(|token| token.as_bytes()[0].is_ascii_digit())
            && self.tokens.get(number + 1) == Some(&"]");
        if !constant {
            indexes.push(self.expr(0)?);
            self.expect("]")?;
            return Ok(format!("{name}[?]"));
        }
        let negative = self.take("-");
        let magnitude = self.next()?.parse::<u32>().map_err(|_| "ST: 配列の添字には整数定数が必要です")?;
        let index = if negative { -i64::from(magnitude) } else { i64::from(magnitude) };
        let index = i32::try_from(index).map_err(|_| "ST: 配列の添字が範囲外です")?;
        self.expect("]")?;
        Ok(format!("{name}[{index}]"))
    }

    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.depth >= 32 {
            return Err("ST: 構文の入れ子が深すぎます".into());
        }
        self.depth += 1;
        let result = f(self);
        self.depth -= 1;
        result
    }

    fn atom(&mut self) -> Result<Expr> {
        if self.take("(") {
            let value = self.expr(0)?;
            self.expect(")")?;
            return Ok(value);
        }
        if self.take("NOT") {
            return self.nested(Self::atom).map(|arg| Expr::Not(Box::new(arg)));
        }
        let negative = self.take("-");
        if negative && self.peek().is_some_and(|token| token == "(" || token.starts_with(|c| name_char(c) && !c.is_ascii_digit())) {
            if self.peek().is_some_and(|token| token.eq_ignore_ascii_case("NOT")) {
                return Err("ST: -NOT は未対応です".into());
            }
            return self.nested(Self::atom).map(|arg| Expr::Negate(Box::new(arg)));
        }
        let token = self.next()?;
        if negative || token.as_bytes()[0].is_ascii_digit() {
            if token.contains('.') && token != "." {
                let value = real(token)?;
                return Ok(Expr::Real(if negative { -value } else { value }));
            }
            let value = number(token).ok_or_else(|| format!("不正な整数の定数 {token}"))?;
            let hex = token.contains('#');
            if hex && negative {
                return Err(format!("負の16進の定数 -{token} は未対応です"));
            }
            return Ok(Expr::Number { value: if negative { -value } else { value }, hex });
        }
        match ident(token)?.as_str() {
            "TRUE" => Ok(Expr::Bool(true)),
            "FALSE" => Ok(Expr::Bool(false)),
            name if self.take("(") => match conversion(name) {
                Some((from, to)) => {
                    let value = self.expr(0)?;
                    self.expect(")")?;
                    Ok(Expr::Convert(from, to, Box::new(value)))
                }
                None => Ok(Expr::Call(name.into(), self.args()?)),
            },
            name => match self.constants.get(name) {
                Some(value) => Ok(value.clone()),
                None => self.path(name.into()),
            },
        }
    }

    fn expr(&mut self, precedence: u8) -> Result<Expr> {
        self.nested(|parser| {
            let mut value = parser.atom()?;
            let mut operators = 0;
            while let Some((op, rank)) = parser.peek().and_then(binary) {
                if rank < precedence {
                    break;
                }
                operators += 1;
                if operators > 32 {
                    return Err("ST: 式が長すぎます".into());
                }
                parser.at += 1;
                value = Expr::binary(op, value, parser.expr(rank + 1)?);
            }
            Ok(value)
        })
    }

    fn args(&mut self) -> Result<Vec<Argument>> {
        let mut args = Vec::new();
        if !self.take(")") {
            loop {
                args.push(match self.tokens.get(self.at + 1).copied() {
                    Some(":=") => {
                        let pin = self.name()?;
                        self.expect(":=")?;
                        Argument::Input(Some(pin), self.expr(0)?)
                    }
                    Some("=>") => {
                        let pin = self.name()?;
                        self.expect("=>")?;
                        let actual = self.written()?;
                        Argument::Output(pin, self.path(actual)?)
                    }
                    _ => Argument::Input(None, self.expr(0)?),
                });
                if self.take(")") {
                    break;
                }
                self.expect(",")?;
            }
        }
        Ok(args)
    }

    /// `Lanes[0].ID := 1`, or the same with a variable index.
    fn assignment(target: Expr, value: Expr) -> Result<Statement> {
        match target {
            Expr::Name(name) => Ok(Statement::Assign(name, value)),
            Expr::Element(element) => Ok(Statement::AssignElement(element, value)),
            _ => Err("ST: 代入先には変数が必要です".into()),
        }
    }

    fn for_loop(&mut self) -> Result<Statement> {
        let control = self.written()?;
        self.expect(":=")?;
        let first = self.expr(0)?;
        self.expect("TO")?;
        let last = self.expr(0)?;
        let step = if self.take("BY") { self.expr(0)? } else { Expr::Number { value: 1, hex: false } };
        self.expect("DO")?;
        self.loops += 1;
        let body = self.statements(&["END_FOR"])?;
        self.loops -= 1;
        self.expect("END_FOR")?;
        Ok(Statement::For { control, first, last, step, body })
    }

    fn case_label(&mut self) -> Result<i16> {
        match self.atom()? {
            Expr::Int(value) => Ok(value),
            Expr::Number { value, .. } => {
                i16::try_from(value).map_err(|_| format!("ST: CASE の値 {value} は INT の範囲にありません"))
            }
            _ => Err("ST: CASE の値には整数定数が必要です".into()),
        }
    }

    fn case(&mut self) -> Result<Statement> {
        let selector = self.expr(0)?;
        self.expect("OF")?;
        let mut arms = Vec::new();
        while self.peek().is_some_and(|token| {
            !["ELSE", "END_CASE"].iter().any(|end| token.eq_ignore_ascii_case(end))
        }) {
            let mut ranges = Vec::new();
            loop {
                let low = self.case_label()?;
                let high = if self.take("..") { self.case_label()? } else { low };
                if low > high {
                    return Err(format!("ST: CASE の範囲 {low}..{high} が逆です"));
                }
                ranges.push((low, high));
                if !self.take(",") {
                    break;
                }
            }
            self.expect(":")?;
            arms.push((ranges, self.statements(&["ELSE", "END_CASE"])?));
        }
        if arms.is_empty() {
            return Err("ST: CASE に値がありません".into());
        }
        let otherwise = if self.take("ELSE") { self.statements(&["END_CASE"])? } else { Vec::new() };
        self.expect("END_CASE")?;
        Ok(Statement::Case(selector, arms, otherwise))
    }

    fn if_branch(&mut self) -> Result<Statement> {
        let condition = self.expr(0)?;
        self.expect("THEN")?;
        let yes = self.statements(&["ELSIF", "ELSE", "END_IF"])?;
        let no = if self.take("ELSIF") {
            vec![self.nested(Self::if_branch)?]
        } else if self.take("ELSE") {
            self.statements(&["END_IF"])?
        } else {
            Vec::new()
        };
        Ok(Statement::If(condition, yes, no))
    }

    fn statements(&mut self, until: &[&str]) -> Result<Vec<Statement>> {
        self.nested(|parser| {
            let mut statements = Vec::new();
            while let Some(token) = parser.peek() {
                // No statement starts with a number or `NAME:`: it is the next label of a CASE.
                let label = token == "-"
                    || token.as_bytes()[0].is_ascii_digit()
                    || parser.tokens.get(parser.at + 1).is_some_and(|next| [":", "..", ","].contains(next));
                if until.iter().any(|end| token.eq_ignore_ascii_case(end))
                    || label && until.contains(&"END_CASE")
                {
                    break;
                }
                if parser.take(";") {
                    continue;
                }
                let statement = if parser.take("IF") {
                    let branch = parser.if_branch()?;
                    parser.expect("END_IF")?;
                    branch
                } else if parser.take("FOR") {
                    parser.for_loop()?
                } else if parser.take("CASE") {
                    parser.case()?
                } else if parser.take("EXIT") {
                    if parser.loops == 0 {
                        return Err("ST: EXIT は FOR の中だけに書けます".into());
                    }
                    Statement::Exit
                } else {
                    let name = parser.written()?;
                    if parser.take("(") {
                        Statement::Call(name, parser.args()?)
                    } else {
                        let target = parser.path(name)?;
                        parser.expect(":=")?;
                        Self::assignment(target, parser.expr(0)?)?
                    }
                };
                parser.expect(";")?;
                statements.push(statement);
            }
            Ok(statements)
        })
    }
}

fn binary(token: &str) -> Option<(Binary, u8)> {
    use Binary::*;
    Some(match token {
        "*" => (Multiply, 7),
        "/" => (Divide, 7),
        _ if token.eq_ignore_ascii_case("MOD") => (Remainder, 7),
        "+" => (Add, 6),
        "-" => (Subtract, 6),
        "<" => (Less, 5),
        "<=" => (LessEqual, 5),
        ">" => (Greater, 5),
        ">=" => (GreaterEqual, 5),
        "=" => (Equal, 4),
        "<>" => (NotEqual, 4),
        _ if token.eq_ignore_ascii_case("AND") => (And, 3),
        _ if token.eq_ignore_ascii_case("XOR") => (Xor, 2),
        _ if token.eq_ignore_ascii_case("OR") => (Or, 1),
        _ => return None,
    })
}

/// Letters and digits of any script: GX Works3 takes Japanese names of labels and types.
fn name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// A name as GX Works3 compares it: the case of any script is one, `ａ` and `Ａ` too, but `Ａ` and `A`, `ハ` and `ﾊ`,
/// and `は` and `ハ` are not.
pub(super) fn folded(name: &str) -> String {
    name.chars()
        .map(|c| {
            let mut upper = c.to_uppercase();
            match (upper.next(), upper.next()) {
                // `ı` and `ſ` would become ASCII.
                (Some(upper), None) if c.is_ascii() || !upper.is_ascii() => upper,
                _ => c,
            }
        })
        .collect()
}

pub(super) fn ident(name: &str) -> Result<String> {
    if !name.starts_with(|c: char| c.is_alphabetic() || c == '_') || !name.chars().all(name_char) {
        return Err(format!("不正な識別子 {name:?}"));
    }
    Ok(folded(name))
}

pub(super) fn st(source: &str, constants: &Constants) -> Result<Vec<Statement>> {
    Parser::new(source, constants)?.statements(&[])
}

/// A label, a member or a device that a coil or a data sink writes.
pub(super) fn target(source: &str, constants: &Constants) -> Result<String> {
    let mut parser = Parser::new(source, constants)?;
    let name = parser.written()?;
    let path = parser.path(name)?;
    if parser.peek().is_some() {
        return Err(format!("未対応の書込み先 {source}"));
    }
    match path {
        Expr::Name(path) => Ok(path),
        _ => Err(format!("{source}: LD・FBD の添字には整数定数が必要です")),
    }
}

pub(super) fn expression(source: &str, constants: &Constants) -> Result<Expr> {
    let mut parser = Parser::new(source, constants)?;
    let result = parser.expr(0)?;
    if parser.peek().is_some() {
        return Err(format!("未対応の式 {source}"));
    }
    if trial_only(&[Statement::Assign(String::new(), result.clone())]) {
        return Err(format!("{source}: LD・FBD の端子では未対応の式です（添字は整数定数だけです）"));
    }
    Ok(result)
}

/// What a body names: labels without their members and indexes, and what it calls.
#[derive(Default)]
pub(super) struct Named<'s> {
    pub(super) labels: BTreeSet<&'s str>,
    /// The same with their members, indexes and bits.
    pub(super) paths: BTreeSet<&'s str>,
    pub(super) calls: BTreeSet<&'s str>,
    /// Whether one of them has a member or a bit.
    pub(super) members: bool,
}

pub(super) fn named<'s>(body: &'s [Statement], found: &mut Named<'s>) {
    fn name<'s>(path: &'s str, found: &mut Named<'s>) {
        found.members |= path.contains('.');
        found.paths.insert(path);
        found.labels.insert(path.split(['[', '.']).next().unwrap_or(path));
    }
    fn element<'s>(element: &'s Element, found: &mut Named<'s>) {
        name(&element.path, found);
        element.indexes.iter().for_each(|index| expr(index, found));
    }
    fn arguments<'s>(args: &'s [Argument], found: &mut Named<'s>) {
        for arg in args {
            let (Argument::Input(_, value) | Argument::InOut(_, value) | Argument::Output(_, value)) = arg;
            expr(value, found);
        }
    }
    fn expr<'s>(value: &'s Expr, found: &mut Named<'s>) {
        match value {
            Expr::Bool(_) | Expr::Number { .. } | Expr::Int(_) | Expr::Word(_) | Expr::Dint(_) | Expr::Real(_) => {}
            Expr::Name(path) => name(path, found),
            Expr::Element(own) => element(own, found),
            Expr::Not(value) | Expr::Negate(value) | Expr::Convert(_, _, value) => expr(value, found),
            Expr::Binary(_, left, right) => {
                expr(left, found);
                expr(right, found);
            }
            Expr::Call(target, args) => {
                found.calls.insert(target);
                arguments(args, found);
            }
        }
    }
    for statement in body {
        match statement {
            Statement::Assign(path, value) | Statement::DiagramSource(path, value) | Statement::DiagramSink(path, value) => {
                name(path, found);
                expr(value, found);
            }
            Statement::AssignElement(own, value) => {
                element(own, found);
                expr(value, found);
            }
            Statement::If(condition, yes, no) => {
                expr(condition, found);
                named(yes, found);
                named(no, found);
            }
            Statement::For { control, first, last, step, body } => {
                name(control, found);
                [first, last, step].into_iter().for_each(|value| expr(value, found));
                named(body, found);
            }
            Statement::Case(selector, arms, otherwise) => {
                expr(selector, found);
                arms.iter().for_each(|(_, body)| named(body, found));
                named(otherwise, found);
            }
            Statement::Call(target, args) => {
                found.calls.insert(target);
                arguments(args, found);
            }
            Statement::BlockType(..) | Statement::Exit => {}
        }
    }
}
