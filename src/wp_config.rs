use regex::Regex;

#[derive(Debug, Clone)]
pub struct WpDefineMatch {
    pub value: String,
    pub value_start: usize,
    pub value_end: usize,
}

pub fn wp_define(source: &str, name: &str) -> Option<WpDefineMatch> {
    let pattern = format!(
        "(?im)^\\s*define\\s*\\(\\s*['\"]{name}['\"]\\s*,\\s*['\"]([^'\"]+)['\"]\\s*\\)\\s*;"
    );
    let re = Regex::new(&pattern).ok()?;
    let caps = re.captures(source)?;
    let g = caps.get(1)?;
    Some(WpDefineMatch {
        value: g.as_str().to_string(),
        value_start: g.start(),
        value_end: g.end(),
    })
}

pub fn replace_define_value(content: &str, name: &str, new_value: &str) -> Option<String> {
    let d = wp_define(content, name)?;
    let mut out = String::with_capacity(content.len() + new_value.len());
    out.push_str(&content[..d.value_start]);
    out.push_str(new_value);
    out.push_str(&content[d.value_end..]);
    Some(out)
}

pub fn has_define(source: &str, name: &str) -> bool {
    // The `regex` crate does not support lookaround, so the "not a comment"
    // check is done per-line in Rust instead of via a `(?!...)` lookahead.
    let pattern = format!("(?i)^\\s*define\\s*\\(\\s*['\"]{name}['\"]");
    let re = match Regex::new(&pattern) {
        Ok(re) => re,
        Err(_) => return false,
    };
    source.lines().any(|line| {
        let t = line.trim_start();
        !(t.starts_with("//") || t.starts_with('#') || t.starts_with("/*")) && re.is_match(line)
    })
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
    fn plain_value_round_trips_unescaped() {
        assert_eq!(sql_literal("wp_clone_test"), "'wp_clone_test'");
    }
}
