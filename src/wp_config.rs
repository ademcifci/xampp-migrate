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
    let pattern = format!(
        "(?im)^\\s*(?!//|#|/\\*)define\\s*\\(\\s*['\"]{name}['\"]"
    );
    Regex::new(&pattern)
        .ok()
        .map(|re| re.is_match(source))
        .unwrap_or(false)
}

pub fn sql_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}
