use regex::Regex;

#[derive(Debug, Clone)]
pub struct WpDefineMatch {
    pub value: String,
    pub value_start: usize,
    pub value_end: usize,
}

/// The first active `define('NAME', '...');` whose value is a plain PHP
/// string literal. `value` is what PHP would see (escapes resolved);
/// `value_start..value_end` spans the literal's text between its quotes.
/// `None` when the value isn't a literal this can read exactly (a
/// constant, `getenv()`, concatenation, `$` interpolation, octal or hex
/// escapes): guessing would hand callers a wrong password.
pub fn wp_define(source: &str, name: &str) -> Option<WpDefineMatch> {
    let pattern = format!(
        "(?im)^\\s*define\\s*\\(\\s*['\"]{}['\"]\\s*,\\s*",
        regex::escape(name)
    );
    let re = Regex::new(&pattern).ok()?;
    // Matched on a copy with comments blanked out (same byte offsets), so a
    // commented-out older define isn't read instead of the live one.
    let masked = without_comments(source);
    let found = re.find(&masked)?.end();
    let (value, value_start, value_end) = php_string_literal(source, found)?;
    let tail = Regex::new(r"^\s*\)\s*;").ok()?;
    tail.is_match(&source[value_end + 1..])
        .then_some(WpDefineMatch {
            value,
            value_start,
            value_end,
        })
}

/// The raw value text (after the name's comma, up to the closing
/// parenthesis, with any comments blanked) of every active `define('NAME', ...)` call — wherever it
/// sits in the code, not only at the start of a line, so a one-line
/// `if (!defined('NAME')) define('NAME', ...);` counts too. Commented-out
/// calls are ignored. Used to vet constants whose *every* definition
/// matters, whatever form its value takes.
pub fn define_value_sources(source: &str, name: &str) -> Vec<String> {
    let pattern = format!(
        "(?i)\\bdefine\\s*\\(\\s*['\"]{}['\"]\\s*,",
        regex::escape(name)
    );
    let Ok(re) = Regex::new(&pattern) else {
        return Vec::new();
    };
    let masked = without_comments(source);
    let bytes = masked.as_bytes();
    let mut values = Vec::new();
    for found in re.find_iter(&masked) {
        let start = found.end();
        let mut depth = 0usize;
        let mut quote: Option<u8> = None;
        let mut i = start;
        let mut end = None;
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = quote {
                if b == b'\\' {
                    i += 2;
                    continue;
                }
                if b == q {
                    quote = None;
                }
            } else {
                match b {
                    b'\'' | b'"' => quote = Some(b),
                    b'(' => depth += 1,
                    b')' if depth == 0 => {
                        end = Some(i);
                        break;
                    }
                    b')' => depth -= 1,
                    _ => {}
                }
            }
            i += 1;
        }
        // An unterminated call still counts: its text runs to the end.
        let end = end.unwrap_or(bytes.len());
        values.push(masked[start..end].trim().to_string());
    }
    values
}

/// The path expression of every active `require`, `require_once`, `include`
/// and `include_once` statement in the code (comments and string contents
/// ignored), with whitespace trimmed and one pair of wrapping parentheses
/// removed: `require_once( ABSPATH . 'wp-settings.php' );` gives
/// `ABSPATH . 'wp-settings.php'`.
pub fn include_expressions(source: &str) -> Vec<String> {
    const KEYWORDS: [&str; 4] = ["require_once", "include_once", "require", "include"];
    let masked = without_comments(source);
    let bytes = masked.as_bytes();
    let lower = masked.to_ascii_lowercase();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80;
    let mut out = Vec::new();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'\'' || b == b'"' {
            quote = Some(b);
            i += 1;
            continue;
        }
        // Not part of a longer name, a `$variable`, or a `->`/`::` member.
        let starts_word = i == 0 || {
            let prev = bytes[i - 1];
            !(word(prev) || prev == b'$' || prev == b'>' || prev == b':')
        };
        let keyword = starts_word
            .then(|| {
                KEYWORDS.iter().find(|k| {
                    lower.as_bytes()[i..].starts_with(k.as_bytes())
                        && !bytes.get(i + k.len()).is_some_and(|&next| word(next))
                })
            })
            .flatten();
        let Some(keyword) = keyword else {
            i += 1;
            continue;
        };
        // The expression runs to the `;` (or `?>`) that ends the statement.
        let start = i + keyword.len();
        let mut j = start;
        let mut inner_quote: Option<u8> = None;
        while j < bytes.len() {
            let c = bytes[j];
            if let Some(q) = inner_quote {
                if c == b'\\' {
                    j += 2;
                    continue;
                }
                if c == q {
                    inner_quote = None;
                }
            } else if c == b'\'' || c == b'"' {
                inner_quote = Some(c);
            } else if c == b';' || bytes[j..].starts_with(b"?>") {
                break;
            }
            j += 1;
        }
        let end = j.min(bytes.len());
        out.push(strip_wrapping_parens(masked[start..end].trim()).to_string());
        i = end;
    }
    out
}

/// `inner` for `(inner)` when that first parenthesis closes at the end.
fn strip_wrapping_parens(expr: &str) -> &str {
    let Some(inner) = expr.strip_prefix('(').and_then(|e| e.strip_suffix(')')) else {
        return expr;
    };
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for c in inner.chars() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    // `(a) . (b)`: the outer pair doesn't wrap the whole.
                    return expr;
                }
            }
            _ => {}
        }
    }
    inner.trim()
}

/// `source` with the text of PHP comments (`//`, `#`, `/* */`) replaced by
/// spaces byte for byte, so offsets still match `source`. Strings are kept.
fn without_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        let blank = |out: &mut Vec<u8>, from: usize, to: usize| {
            for byte in &mut out[from..to] {
                if *byte != b'\n' && *byte != b'\r' {
                    *byte = b' ';
                }
            }
        };
        match b {
            b'\'' | b'"' => {
                quote = Some(b);
                i += 1;
            }
            b'#' => {
                let end = bytes[i..]
                    .iter()
                    .position(|&c| c == b'\n')
                    .map_or(bytes.len(), |n| i + n);
                blank(&mut out, i, end);
                i = end;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                let end = bytes[i..]
                    .iter()
                    .position(|&c| c == b'\n')
                    .map_or(bytes.len(), |n| i + n);
                blank(&mut out, i, end);
                i = end;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let end = source[i + 2..]
                    .find("*/")
                    .map_or(bytes.len(), |n| i + 2 + n + 2);
                blank(&mut out, i, end);
                i = end;
            }
            _ => i += 1,
        }
    }
    // Only ASCII bytes were replaced, by ASCII spaces: still valid UTF-8.
    String::from_utf8(out).unwrap_or_else(|_| source.to_owned())
}

/// Reads the PHP string literal opening at byte `at`: (value, start of its
/// text, end of its text, before the closing quote).
fn php_string_literal(source: &str, at: usize) -> Option<(String, usize, usize)> {
    let quote = source[at..]
        .chars()
        .next()
        .filter(|c| *c == '\'' || *c == '"')?;
    let start = at + 1;
    let mut value = String::new();
    let mut chars = source[start..].char_indices();
    while let Some((i, c)) = chars.next() {
        if c == quote {
            return Some((value, start, start + i));
        }
        if quote == '"' && c == '$' {
            return None;
        }
        if c != '\\' {
            value.push(c);
            continue;
        }
        let (_, next) = chars.next()?;
        match (quote, next) {
            ('\'', '\'' | '\\') => value.push(next),
            // PHP keeps any other backslash in a single-quoted string.
            ('\'', _) => {
                value.push('\\');
                value.push(next);
            }
            ('"', '"' | '\\' | '$') => value.push(next),
            ('"', 'n') => value.push('\n'),
            ('"', 'r') => value.push('\r'),
            ('"', 't') => value.push('\t'),
            ('"', 'v') => value.push('\u{0B}'),
            ('"', 'e') => value.push('\u{1B}'),
            ('"', 'f') => value.push('\u{0C}'),
            ('"', '0'..='7' | 'x' | 'u') => return None,
            ('"', _) => {
                value.push('\\');
                value.push(next);
            }
            _ => return None,
        }
    }
    None
}

pub fn replace_define_value(content: &str, name: &str, new_value: &str) -> Option<String> {
    let d = wp_define(content, name)?;
    let mut out = String::with_capacity(content.len() + new_value.len());
    out.push_str(&content[..d.value_start]);
    out.push_str(new_value);
    out.push_str(&content[d.value_end..]);
    Some(out)
}

/// Whether the code defines `name` anywhere: a `define('NAME', …)` call
/// wherever it sits (a one-line `if (!defined(…)) define(…);` counts), or a
/// top-level `const NAME =`. Commented-out code, including `/* … */`
/// blocks, doesn't count.
pub fn has_define(source: &str, name: &str) -> bool {
    !define_value_sources(source, name).is_empty() || const_declared(source, name)
}

/// The value of every active `define('NAME', …)` call: `Some(text)` for a
/// plain PHP string literal (escapes resolved, as `wp_define` reads it),
/// `None` for anything this can't read exactly (an expression, a constant,
/// `getenv()`, concatenation).
pub fn define_literals(source: &str, name: &str) -> Vec<Option<String>> {
    define_value_sources(source, name)
        .iter()
        .map(|raw| {
            let (value, _, end) = php_string_literal(raw, 0)?;
            raw[end + 1..].trim().is_empty().then_some(value)
        })
        .collect()
}

/// `const NAME = …;` outside comments, which defines the constant as
/// `define()` does.
pub fn const_declared(source: &str, name: &str) -> bool {
    let pattern = format!("(?i)\\bconst\\s+{}\\s*=", regex::escape(name));
    Regex::new(&pattern).is_ok_and(|re| re.is_match(&without_comments(source)))
}

/// Escapes a value for use inside a single-quoted MySQL string literal or
/// quoted identifier. MySQL's default SQL mode treats `\` as an escape
/// character inside quoted strings, so it must be escaped first — doubling
/// only the quote character is not sufficient on its own.
pub fn escape_sql_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('\'', "\\'")
}

pub fn sql_literal(value: &str) -> String {
    format!("'{}'", escape_sql_string(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_commented_out_define_is_not_read_instead_of_the_live_one() {
        let source = "<?php\n/*\ndefine('DB_PASSWORD', 'old');\n*/\n// define('DB_PASSWORD', 'older');\ndefine('DB_PASSWORD', 'live /* not a comment */ // either');\n";
        let found = wp_define(source, "DB_PASSWORD").unwrap();
        assert_eq!(found.value, "live /* not a comment */ // either");
        assert_eq!(&source[found.value_start..found.value_end], found.value);
        let replaced = replace_define_value(source, "DB_PASSWORD", "new").unwrap();
        assert!(replaced.contains("define('DB_PASSWORD', 'new');") && replaced.contains("'old'"));
    }

    #[test]
    fn escapes_backslash_before_quote_so_literal_cannot_break_out() {
        // A naive "double the quotes only" escaper turns `o'brien\` into
        // `o''brien\`, whose trailing backslash then escapes the closing
        // quote under MySQL's default SQL mode. Backslash must be escaped
        // first so the literal stays closed.
        let value = r"o'brien\";
        let literal = sql_literal(value);
        assert_eq!(literal, r"'o\'brien\\'");
    }

    #[test]
    fn define_values_are_read_as_php_sees_them() {
        let value = |src: &str| wp_define(src, "DB_PASSWORD").map(|m| m.value);
        assert_eq!(
            value("define('DB_PASSWORD', 'plain');").as_deref(),
            Some("plain")
        );
        assert_eq!(value("define( 'DB_PASSWORD', '' );").as_deref(), Some(""));
        assert_eq!(
            value(r"define('DB_PASSWORD', 'ab\'cd');").as_deref(),
            Some("ab'cd")
        );
        assert_eq!(
            value(r"define('DB_PASSWORD', 'a\\b');").as_deref(),
            Some(r"a\b")
        );
        assert_eq!(
            value(r"define('DB_PASSWORD', 'a\nb');").as_deref(),
            Some(r"a\nb")
        );
        assert_eq!(
            value(r#"define('DB_PASSWORD', 'say "hi"');"#).as_deref(),
            Some(r#"say "hi""#)
        );
        assert_eq!(
            value(r#"define("DB_PASSWORD", "it's \"x\" \$5");"#).as_deref(),
            Some(r#"it's "x" $5"#)
        );
        // Not a literal this can read exactly: no guess.
        assert_eq!(value(r#"define('DB_PASSWORD', "p$var");"#), None);
        assert_eq!(value(r#"define('DB_PASSWORD', "\x41");"#), None);
        assert_eq!(value("define('DB_PASSWORD', getenv('X'));"), None);
        assert_eq!(value("define('DB_PASSWORD', 'a' . 'b');"), None);
        assert_eq!(value("// define('DB_PASSWORD', 'x');"), None);
        // Replacing keeps the quotes and everything around the value.
        let src = r"define('DB_PASSWORD', 'ab\'cd'); // keep";
        assert_eq!(
            replace_define_value(src, "DB_PASSWORD", "new").unwrap(),
            "define('DB_PASSWORD', 'new'); // keep"
        );
    }

    #[test]
    fn plain_value_round_trips_unescaped() {
        assert_eq!(sql_literal("wp_clone_test"), "'wp_clone_test'");
    }
}
