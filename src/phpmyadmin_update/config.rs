//! Literal-only PHP configuration reader. Never executes PHP and never
//! includes source text or values in errors. Secrets are deliberately
//! neither Debug nor Serialize, so reports must explicitly select fields.
use std::collections::BTreeMap;

#[derive(Clone)]
pub(crate) enum Literal {
    Text(String),
    Number(i64),
    Bool(bool),
    Null,
    Bytes(Vec<u8>),
}

pub struct Config {
    values: BTreeMap<Vec<String>, Literal>,
}

#[derive(Debug, serde::Serialize)]
pub struct ConfigError {
    pub line: usize,
    pub message: &'static str,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}
impl std::error::Error for ConfigError {}

#[derive(PartialEq)]
enum Token {
    Open,
    Close,
    Variable(String),
    Text(String),
    Number(i64),
    Word(String),
    Left,
    Right,
    Equal,
    Semi,
    Increment,
    LParen,
    RParen,
    End,
}

struct Reader<'a> {
    text: &'a str,
    offset: usize,
    line: usize,
}

impl<'a> Reader<'a> {
    fn error(&self, message: &'static str) -> ConfigError {
        ConfigError {
            line: self.line,
            message,
        }
    }
    fn rest(&self) -> &'a str {
        &self.text[self.offset..]
    }
    fn advance(&mut self, count: usize) {
        self.line += self.text[self.offset..self.offset + count]
            .bytes()
            .filter(|b| *b == b'\n')
            .count();
        self.offset += count;
    }
    fn next(&mut self) -> Result<Token, ConfigError> {
        loop {
            let rest = self.rest();
            if rest.is_empty() {
                return Ok(Token::End);
            }
            let c = rest.chars().next().unwrap();
            if c.is_whitespace() {
                self.advance(c.len_utf8());
                continue;
            }
            if rest.starts_with("//") || rest.starts_with('#') {
                self.advance(rest.find('\n').unwrap_or(rest.len()));
                continue;
            }
            if rest.starts_with("/*") {
                let end = rest
                    .find("*/")
                    .ok_or_else(|| self.error("unterminated comment"))?;
                self.advance(end + 2);
                continue;
            }
            break;
        }
        let rest = self.rest();
        if rest.starts_with("<?php") {
            self.advance(5);
            return Ok(Token::Open);
        }
        if rest.starts_with("?>") {
            self.advance(2);
            return Ok(Token::Close);
        }
        if rest.starts_with("++") {
            self.advance(2);
            return Ok(Token::Increment);
        }
        let c = rest.chars().next().unwrap();
        let punctuation = match c {
            '[' => Some(Token::Left),
            ']' => Some(Token::Right),
            '=' => Some(Token::Equal),
            ';' => Some(Token::Semi),
            '(' => Some(Token::LParen),
            ')' => Some(Token::RParen),
            _ => None,
        };
        if let Some(token) = punctuation {
            self.advance(1);
            return Ok(token);
        }
        if c == '\'' || c == '"' {
            self.advance(1);
            let mut value = String::new();
            loop {
                let ch = self
                    .rest()
                    .chars()
                    .next()
                    .ok_or_else(|| self.error("unterminated string literal"))?;
                self.advance(ch.len_utf8());
                if ch == c {
                    break;
                }
                if c == '"' && ch == '$' {
                    return Err(self.error("interpolated strings need manual review"));
                }
                if ch != '\\' {
                    value.push(ch);
                    continue;
                }
                let escaped = self
                    .rest()
                    .chars()
                    .next()
                    .ok_or_else(|| self.error("unterminated string escape"))?;
                self.advance(escaped.len_utf8());
                if c == '\'' {
                    if !matches!(escaped, '\'' | '\\') {
                        value.push('\\');
                    }
                    value.push(escaped);
                } else {
                    value.push(match escaped {
                        '\\' => '\\',
                        '"' => '"',
                        '$' => '$',
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        _ => {
                            return Err(
                                self.error("unsupported double-quoted escape; use a plain literal")
                            )
                        }
                    });
                }
            }
            return Ok(Token::Text(value));
        }
        if c == '$' || c.is_ascii_alphabetic() || c == '_' {
            let variable = c == '$';
            let skip = usize::from(variable);
            let len = rest[skip..]
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            if len == 0 {
                return Err(self.error("unsupported variable"));
            }
            let name = rest[skip..skip + len].to_string();
            self.advance(skip + len);
            return Ok(if variable {
                Token::Variable(name)
            } else {
                Token::Word(name)
            });
        }
        if c.is_ascii_digit() {
            let len = rest.bytes().take_while(u8::is_ascii_digit).count();
            if len > 1 && rest.starts_with('0') {
                return Err(self.error("non-decimal numeric literals need manual review"));
            }
            let n = rest[..len]
                .parse()
                .map_err(|_| self.error("numeric literal is too large"))?;
            self.advance(len);
            return Ok(Token::Number(n));
        }
        Err(self
            .error("unsupported PHP expression; edit the configuration by hand, then check again"))
    }
    fn expect(&mut self, token: Token) -> Result<(), ConfigError> {
        if self.next()? == token {
            Ok(())
        } else {
            Err(self.error("expected a literal assignment or server counter"))
        }
    }
    fn literal(&mut self) -> Result<Literal, ConfigError> {
        Ok(match self.next()? {
            Token::Text(s) => Literal::Text(s),
            Token::Number(n) => Literal::Number(n),
            Token::Word(s) if s.eq_ignore_ascii_case("true") => Literal::Bool(true),
            Token::Word(s) if s.eq_ignore_ascii_case("false") => Literal::Bool(false),
            Token::Word(s) if s.eq_ignore_ascii_case("null") => Literal::Null,
            // The one deterministic literal encoding the planned secret fix uses.
            Token::Word(s) if s == "sodium_hex2bin" => {
                self.expect(Token::LParen)?;
                let Token::Text(s) = self.next()? else {
                    return Err(self.error("secret encoding must contain literal hex"));
                };
                let bytes = hex::decode(s)
                    .map_err(|_| self.error("secret encoding must contain literal hex"))?;
                self.expect(Token::RParen)?;
                Literal::Bytes(bytes)
            }
            _ => return Err(self.error("configuration values must be plain literals")),
        })
    }
}

impl Config {
    pub fn parse(source: &str) -> Result<Self, ConfigError> {
        if source.len() > 1_048_576 {
            return Err(ConfigError {
                line: 1,
                message: "configuration exceeds the 1 MiB inspection limit",
            });
        }
        let mut reader = Reader {
            text: source.strip_prefix('\u{feff}').unwrap_or(source),
            offset: 0,
            line: 1,
        };
        if !reader.rest().trim_start().starts_with("<?php") {
            return Err(reader
                .error("configuration must start with a PHP opening tag, without emitted text"));
        }
        reader.expect(Token::Open)?;
        let mut values = BTreeMap::new();
        let mut counter: Option<i64> = None;
        loop {
            match reader.next()? {
                Token::End => break,
                Token::Close => {
                    // Outside PHP, even comment-like text would be emitted.
                    if !reader.rest().trim().is_empty() { return Err(reader.error("text after the closing PHP tag needs manual review")); }
                    break;
                }
                Token::Semi => continue,
                Token::Variable(name) if name == "i" => {
                    match reader.next()? {
                        Token::Equal if counter.is_none() => {
                            let Token::Number(n @ (0 | 1)) = reader.next()? else { return Err(reader.error("server counter must start at zero or one")); };
                            counter = Some(n);
                        }
                        Token::Increment => counter = Some(counter.and_then(|n| n.checked_add(1)).ok_or_else(|| reader.error("server counter is not initialized"))?),
                        _ => return Err(reader.error("unsupported server counter assignment")),
                    }
                    reader.expect(Token::Semi)?;
                }
                Token::Variable(name) if name == "cfg" => {
                    let mut path = Vec::new();
                    let mut token = reader.next()?;
                    while token == Token::Left {
                        path.push(match reader.next()? {
                            Token::Text(s) => s,
                            Token::Number(n) => n.to_string(),
                            Token::Variable(s) if s == "i" => counter.ok_or_else(|| reader.error("server counter is not initialized"))?.to_string(),
                            _ => return Err(reader.error("configuration keys must be literal names or the server counter")),
                        });
                        reader.expect(Token::Right)?;
                        token = reader.next()?;
                    }
                    if path.is_empty() || token != Token::Equal { return Err(reader.error("expected a configuration assignment")); }
                    if path[0] == "Servers" && (path.len() < 3 || path[1] != "1") {
                        return Err(reader.error("only one server, numbered one, is supported"));
                    }
                    let value = reader.literal()?;
                    reader.expect(Token::Semi)?;
                    if values.insert(path, value).is_some() { return Err(reader.error("duplicate configuration assignment; remove the duplicate and check again")); }
                }
                _ => return Err(reader.error("only literal configuration assignments are supported; no includes, functions or conditions")),
            }
        }
        if !values.keys().any(|p| p[0] == "Servers") {
            return Err(reader.error("no server configuration was found"));
        }
        Ok(Self { values })
    }

    pub(crate) fn value(&self, server: bool, key: &str) -> Option<&Literal> {
        let path = if server {
            vec!["Servers".into(), "1".into(), key.into()]
        } else {
            vec![key.into()]
        };
        self.values.get(&path)
    }
    pub(crate) fn text(&self, server: bool, key: &str) -> Option<&str> {
        match self.value(server, key)? {
            Literal::Text(s) => Some(s),
            _ => None,
        }
    }
    pub(crate) fn boolean(&self, server: bool, key: &str) -> Option<bool> {
        match self.value(server, key)? {
            Literal::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub(crate) fn secret_bytes(&self, server: bool, key: &str) -> Option<usize> {
        match self.value(server, key)? {
            Literal::Text(s) => Some(s.len()),
            Literal::Bytes(b) => Some(b.len()),
            _ => None,
        }
    }
    pub(crate) fn port(&self) -> Option<u16> {
        match self.value(true, "port")? {
            Literal::Text(s) => s.parse().ok(),
            Literal::Number(n) => u16::try_from(*n).ok(),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_stock_counter_and_literals_without_exposing_secrets() {
        let config = Config::parse("<?php /* stock */ $i = 0; $i++; $cfg['Servers'][$i]['auth_type']='cookie'; $cfg['Servers'][1]['port']=3307; $cfg['blowfish_secret']=sodium_hex2bin('6162'); ?>").unwrap();
        assert_eq!(config.text(true, "auth_type"), Some("cookie"));
        assert_eq!(config.port(), Some(3307));
        assert_eq!(config.secret_bytes(false, "blowfish_secret"), Some(2));
    }

    #[test]
    fn refuses_executable_php_duplicates_multiple_servers_and_interpolation() {
        for tail in [
            "require 'SECRET';",
            "echo 'SECRET';",
            "$cfg['Servers'][2]['host']='SECRET';",
            "$cfg['Servers'][1]['host']='SECRET';",
            "$cfg['x']=getenv('SECRET');",
            "$cfg['x']=\"$SECRET\";",
            "$cfg['x']='a'.'SECRET';",
            "?> SECRET",
        ] {
            let result = Config::parse(&format!(
                "<?php $cfg['Servers'][1]['host']='localhost'; {tail}"
            ));
            let error = match result {
                Ok(_) => panic!("unsafe config accepted"),
                Err(e) => e,
            };
            assert!(!error.to_string().contains("SECRET"));
        }
    }

    #[test]
    fn refuses_emitted_prefixes_and_php_octal_literals() {
        assert!(
            Config::parse("// emitted text\n<?php $cfg['Servers'][1]['host']='localhost';")
                .is_err()
        );
        assert!(Config::parse("<?php $cfg['Servers'][1]['port']=03306;").is_err());
    }
}
