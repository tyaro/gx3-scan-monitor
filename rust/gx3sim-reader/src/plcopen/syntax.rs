use crate::Result;
use gx3sim_ir::plcopen::Binary;

#[derive(Clone)]
pub(super) enum Expr {
    Bool(bool),
    Int(i16),
    Name(String),
    Not(Box<Expr>),
    Binary(Binary, Box<Expr>, Box<Expr>),
    Call(String, Vec<Argument>),
}

impl Expr {
    pub(super) fn binary(op: Binary, left: Self, right: Self) -> Self {
        Self::Binary(op, Box::new(left), Box::new(right))
    }
}

#[derive(Clone)]
pub(super) enum Argument {
    Input(Option<String>, Expr),
    InOut(Option<String>, Expr),
    Output(String, String),
}

pub(super) enum Statement {
    Assign(String, Expr),
    DiagramSource(String, Expr),
    DiagramSink(String, Expr),
    Call(String, Vec<Argument>),
    BlockType(String, String),
    If(Expr, Vec<Statement>, Vec<Statement>),
}

pub(super) fn diagram_operator(name: &str) -> Option<(Binary, gx3sim_ir::plcopen::Type)> {
    use gx3sim_ir::plcopen::Type;
    Some(match name {
        "ADD" => (Binary::Add, Type::Int),
        "AND" => (Binary::And, Type::Bool),
        "OR" => (Binary::Or, Type::Bool),
        _ => return None,
    })
}

struct Parser<'a> {
    tokens: Vec<&'a str>,
    at: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(mut text: &'a str) -> Result<Self> {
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
            let length = if text.starts_with(":=") || text.starts_with("=>") {
                2
            } else if text.as_bytes()[0].is_ascii_alphanumeric() || text.starts_with('_') {
                text.bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                    .count()
            } else if "(),;+-*=<>[].".contains(text.as_bytes()[0] as char) {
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
            at: 0,
            depth: 0,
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

    /// The rest of `LABEL[1].MEMBER[2]`, spelled without spaces.
    fn path(&mut self, name: String) -> Result<String> {
        let mut path = name;
        loop {
            if self.peek() == Some("[") {
                path = self.indexed_name(path)?;
            } else if self.peek() == Some(".") {
                if crate::device::parse(&path).is_some() {
                    return Err(format!("ST: デバイス {path} のビット指定は未対応です"));
                }
                self.expect(".")?;
                path = format!("{path}.{}", self.name()?);
            } else {
                return Ok(path);
            }
        }
    }

    fn indexed_name(&mut self, name: String) -> Result<String> {
        self.expect("[")?;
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
        let token = self.next()?;
        if negative || token.as_bytes()[0].is_ascii_digit() {
            let number = token
                .parse::<i32>()
                .map_err(|_| format!("不正な INT リテラル {token}"))?;
            return i16::try_from(if negative { -number } else { number })
                .map(Expr::Int)
                .map_err(|_| format!("INT リテラルの範囲外 {token}"));
        }
        match ident(token)?.as_str() {
            "TRUE" => Ok(Expr::Bool(true)),
            "FALSE" => Ok(Expr::Bool(false)),
            name if self.take("(") => Ok(Expr::Call(name.into(), self.args()?)),
            name => self.path(name.into()).map(Expr::Name),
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
                        let actual = self.name()?;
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
                if until.iter().any(|end| token.eq_ignore_ascii_case(end)) {
                    break;
                }
                if parser.take(";") {
                    continue;
                }
                let statement = if parser.take("IF") {
                    let branch = parser.if_branch()?;
                    parser.expect("END_IF")?;
                    branch
                } else {
                    let name = parser.name()?;
                    if parser.take("(") {
                        Statement::Call(name, parser.args()?)
                    } else {
                        let target = parser.path(name)?;
                        parser.expect(":=")?;
                        Statement::Assign(target, parser.expr(0)?)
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
        "+" => (Add, 4),
        "-" => (Subtract, 4),
        "*" => (Multiply, 5),
        "=" => (Equal, 3),
        "<" => (Less, 3),
        ">" => (Greater, 3),
        _ if token.eq_ignore_ascii_case("AND") => (And, 2),
        _ if token.eq_ignore_ascii_case("OR") => (Or, 1),
        _ => return None,
    })
}

pub(super) fn ident(name: &str) -> Result<String> {
    let mut bytes = name.bytes();
    if !bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(format!("不正な識別子 {name:?}"));
    }
    Ok(name.to_ascii_uppercase())
}

pub(super) fn st(source: &str) -> Result<Vec<Statement>> {
    Parser::new(source)?.statements(&[])
}

/// A label, a member or a device that a coil or a data sink writes.
pub(super) fn target(source: &str) -> Result<String> {
    let mut parser = Parser::new(source)?;
    let name = parser.name()?;
    let path = parser.path(name)?;
    if parser.peek().is_some() {
        return Err(format!("未対応の書込み先 {source}"));
    }
    Ok(path)
}

pub(super) fn expression(source: &str) -> Result<Expr> {
    let mut parser = Parser::new(source)?;
    let result = parser.expr(0)?;
    if parser.peek().is_some() {
        return Err(format!("未対応の式 {source}"));
    }
    Ok(result)
}
