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
    spans: BTreeMap<Vec<String>, std::ops::Range<usize>>,
    statements: BTreeMap<Vec<String>, std::ops::Range<usize>>,
    insert_at: usize,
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
                // As in PHP, a line comment also ends at `?>`, which then
                // closes the PHP block: `// x ?> <?php require ...` is code.
                let end = [rest.find('\n'), rest.find("?>")]
                    .into_iter()
                    .flatten()
                    .min()
                    .unwrap_or(rest.len());
                self.advance(end);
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
    pub(crate) fn flat_keys_only(&self) -> bool {
        self.values.keys().all(|p| {
            if p[0] == "Servers" {
                p.len() == 3
            } else {
                p.len() == 1
            }
        })
    }
    pub(crate) fn keys(&self) -> Vec<(bool, String)> {
        self.values
            .keys()
            .filter_map(|p| match p.as_slice() {
                [key] => Some((false, key.clone())),
                [servers, index, key] if servers == "Servers" && index == "1" => {
                    Some((true, key.clone()))
                }
                _ => None,
            })
            .collect()
    }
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
        let mut spans = BTreeMap::new();
        let mut statements = BTreeMap::new();
        let prefix = source.len() - reader.text.len();
        let mut insert_at = source.len();
        let mut counter: Option<i64> = None;
        loop {
            let statement_start = prefix + reader.offset;
            match reader.next()? {
                Token::End => break,
                Token::Close => {
                    insert_at = prefix + reader.offset - 2;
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
                    let start = prefix + reader.offset;
                    let value = reader.literal()?;
                    let end = prefix + reader.offset;
                    reader.expect(Token::Semi)?;
                    spans.insert(path.clone(), start..end);
                    statements.insert(path.clone(), statement_start..prefix + reader.offset);
                    if values.insert(path, value).is_some() { return Err(reader.error("duplicate configuration assignment; remove the duplicate and check again")); }
                }
                _ => return Err(reader.error("only literal configuration assignments are supported; no includes, functions or conditions")),
            }
        }
        if !values.keys().any(|p| p[0] == "Servers") {
            return Err(reader.error("no server configuration was found"));
        }
        Ok(Self {
            values,
            spans,
            statements,
            insert_at,
        })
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

/// Replace exactly the parsed cookie-secret value, or insert it inside PHP.
/// No regex matching, duplicate assignments, evaluation or logging of values.
pub fn regenerate_cookie_secret(source: &str) -> Result<String, ConfigError> {
    use rand::RngCore;
    let config = Config::parse(source)?;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|_| ConfigError {
            line: 1,
            message: "could not obtain secure random bytes",
        })?;
    let literal = format!(" sodium_hex2bin('{}')", hex::encode(bytes));
    let mut result = source.to_string();
    if let Some(span) = config.spans.get(&vec!["blowfish_secret".into()]) {
        result.replace_range(span.clone(), &literal);
    } else {
        result.insert_str(
            config.insert_at,
            &format!("\n$cfg['blowfish_secret'] ={literal};\n"),
        );
    }
    let verified = Config::parse(&result)?;
    if verified.secret_bytes(false, "blowfish_secret") != Some(32) {
        return Err(ConfigError {
            line: 1,
            message: "generated cookie secret did not pass validation",
        });
    }
    Ok(result)
}

/// Deterministic literal edits for the disposable runtime copy and explicit
/// user-selected fixes. Each edit reparses; values are never evaluated.
pub(crate) fn rewrite(
    source: &str,
    changes: &[(bool, &str, Literal)],
) -> Result<String, ConfigError> {
    let mut result = source.to_owned();
    for (server, key, value) in changes {
        if !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(ConfigError {
                line: 1,
                message: "invalid configuration key",
            });
        }
        let parsed = Config::parse(&result)?;
        let path = if *server {
            vec!["Servers".into(), "1".into(), (*key).into()]
        } else {
            vec![(*key).into()]
        };
        let literal = match value {
            Literal::Text(s) => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'")),
            Literal::Number(n) => n.to_string(),
            Literal::Bool(b) => b.to_string(),
            Literal::Null => "null".into(),
            Literal::Bytes(b) => format!("sodium_hex2bin('{}')", hex::encode(b)),
        };
        if let Some(span) = parsed.spans.get(&path) {
            result.replace_range(span.clone(), &format!(" {literal}"));
        } else {
            let left = if *server {
                format!("$cfg['Servers'][1]['{key}']")
            } else {
                format!("$cfg['{key}']")
            };
            result.insert_str(parsed.insert_at, &format!("\n{left} = {literal};\n"));
        }
        Config::parse(&result)?;
    }
    Ok(result)
}

pub(crate) fn comment_retired(
    source: &str,
    defaults: &str,
) -> Result<(String, Vec<String>), ConfigError> {
    let config = Config::parse(source)?;
    let mut edits = Vec::new();
    let mut keys = Vec::new();
    for (server, key) in config.keys() {
        let needle = if server {
            format!("['Servers'][$i]['{key}']")
        } else {
            format!("$cfg['{key}']")
        };
        if defaults.contains(&needle) {
            continue;
        }
        let path = if server {
            vec!["Servers".into(), "1".into(), key.clone()]
        } else {
            vec![key.clone()]
        };
        let span = config.statements[&path].clone();
        let original = source[span.clone()].replace("*/", "* /");
        edits.push((span, format!("\n/* xampp-toolbox: unknown/retired setting {key}; review before re-enabling.\n{original}\n*/\n")));
        keys.push(key);
    }
    edits.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
    let mut result = source.to_owned();
    for (span, replacement) in edits {
        result.replace_range(span, &replacement);
    }
    Config::parse(&result)?;
    Ok((result, keys))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_closing_tag_ends_a_line_comment_as_in_php() {
        // Not literal-only: PHP leaves the block at `?>` and runs the require.
        assert!(
            Config::parse("<?php // note ?> <?php require 'x.php'; $cfg['Lang']='en';").is_err()
        );
        assert!(Config::parse("<?php # note ?> <?php require 'x.php';").is_err());
        // A comment without a closing tag is still only a comment.
        let plain = Config::parse("<?php // closing tags look like ? > here\n$i=0; $i++; $cfg['Servers'][$i]['auth_type']='cookie';");
        assert!(plain.is_ok(), "{:?}", plain.err());
        let closed = Config::parse(
            "<?php $i=0; $i++; $cfg['Servers'][$i]['auth_type']='cookie'; // done\n?>\n",
        );
        assert!(closed.is_ok(), "{:?}", closed.err());
    }

    #[test]
    fn literal_edits_and_retired_comments_preserve_boundaries_and_cannot_emit_php_or_secrets() {
        let source = "\u{feff}<?php $i=0; $i++; $cfg['Servers'][$i]['host']='localhost'; /* keep */ $cfg['OldSetting']='secret */ ?> value'; ?>\n";
        let rewritten = rewrite(
            source,
            &[
                (true, "auth_type", Literal::Text("cookie".into())),
                (false, "ZeroConf", Literal::Bool(false)),
            ],
        )
        .unwrap();
        assert_eq!(
            Config::parse(&rewritten).unwrap().text(true, "auth_type"),
            Some("cookie")
        );
        let (fixed, keys) = comment_retired(
            &rewritten,
            "$cfg['Servers'][$i]['host']; $cfg['Servers'][$i]['auth_type']; $cfg['ZeroConf'];",
        )
        .unwrap();
        assert_eq!(keys, ["OldSetting"]);
        let parsed = Config::parse(&fixed).unwrap();
        assert!(parsed.value(false, "OldSetting").is_none());
        assert_eq!(parsed.text(true, "host"), Some("localhost"));
        assert!(fixed.starts_with('\u{feff}') && fixed.ends_with("?>\n"));
    }

    #[test]
    fn cookie_secret_edits_preserve_other_assignments_comments_bom_and_php_boundaries() {
        for prefix in ["", "\u{feff}"] {
            for ending in ["", "?>\n"] {
                for secret in ["", "$cfg['blowfish_secret'] = 'old-secret';\n"] {
                    let source = format!("{prefix}<?php\n// keep comment\n$cfg['Servers'][1]['password'] = 'OTHER_SECRET';\n{secret}{ending}");
                    let fixed = regenerate_cookie_secret(&source).unwrap();
                    assert!(fixed.starts_with(&format!("{prefix}<?php")));
                    assert!(fixed.contains("// keep comment"));
                    assert!(fixed.contains("$cfg['Servers'][1]['password'] = 'OTHER_SECRET';"));
                    assert_eq!(
                        Config::parse(&fixed)
                            .unwrap()
                            .secret_bytes(false, "blowfish_secret"),
                        Some(32)
                    );
                    assert!(!fixed.contains("old-secret"));
                }
            }
        }
    }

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
