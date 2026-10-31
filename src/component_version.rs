use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;

/// A component release with numeric ordering. The optional build supports
/// windows.php.net rebuilds while phpMyAdmin and MariaDB normally use zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ComponentVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    pub build: u32,
}

impl ComponentVersion {
    /// Strict identity for release metadata and filesystem names. Inventory
    /// banners can use `parse`; an untrusted release name must use this.
    pub fn parse_release(text: &str) -> Option<Self> {
        let (main, build) = text.split_once('-').unwrap_or((text, "0"));
        if build.is_empty() || !build.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let parts = main.split('.').collect::<Vec<_>>();
        if parts.len() != 3
            || parts
                .iter()
                .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        Some(Self {
            major: parts[0].parse().ok()?,
            minor: parts[1].parse().ok()?,
            patch: parts[2].parse().ok()?,
            build: build.parse().ok()?,
        })
    }

    /// Parses `8.2.12`, `8.2.35-1`, and tolerates a trailing pre-release or
    /// distro tag after the patch number (`8.3.0RC1`, `8.2.12-dev` are read as
    /// 8.3.0 and 8.2.12): only the numeric prefix of each part counts.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let (main, build) = match text.split_once('-') {
            Some((main, rest)) => (main, rest.parse::<u32>().unwrap_or(0)),
            None => (text, 0),
        };
        let mut parts = main.split('.');
        let major = leading_number(parts.next()?)?;
        let minor = leading_number(parts.next()?)?;
        let patch = leading_number(parts.next()?)?;
        Some(Self {
            major,
            minor,
            patch,
            build,
        })
    }

    /// The version in `php -v` output (`PHP 8.2.12 (cli) ...`), or in
    /// discovery's `version_hint`, which is the first lines of it.
    pub fn from_php_v(output: &str) -> Option<Self> {
        let rest = output.trim_start().strip_prefix("PHP ")?;
        Self::parse(rest.split_whitespace().next()?)
    }

    /// The release line, e.g. `8.2`.
    pub fn line(&self) -> String {
        format!("{}.{}", self.major, self.minor)
    }

    /// Same PHP release, ignoring the windows.php.net rebuild number.
    pub fn same_release(&self, other: &Self) -> bool {
        (self.major, self.minor, self.patch) == (other.major, other.minor, other.patch)
    }
}

/// Conjunction of numeric bounds, as published in phpMyAdmin's version.json.
/// Unsupported syntax is an error; it must never imply compatibility.
pub fn range_contains(range: &str, version: &ComponentVersion) -> Option<bool> {
    let actual = (version.major, version.minor, version.patch);
    let mut contains = true;
    for clause in range.split(',') {
        let clause = clause.trim();
        let (op, number) = [">=", "<=", ">", "<", "="]
            .iter()
            .find_map(|op| clause.strip_prefix(op).map(|n| (*op, n.trim())))?;
        let parts = number
            .split('.')
            .map(str::parse::<u32>)
            .collect::<std::result::Result<Vec<_>, _>>()
            .ok()?;
        if !(2..=3).contains(&parts.len()) {
            return None;
        }
        let bound = (parts[0], parts[1], parts.get(2).copied().unwrap_or(0));
        contains &= match op {
            ">=" => actual >= bound,
            "<=" => actual <= bound,
            ">" => actual > bound,
            "<" => actual < bound,
            "=" => actual == bound,
            _ => return None,
        };
    }
    Some(contains)
}

fn leading_number(part: &str) -> Option<u32> {
    let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

impl Ord for ComponentVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch, self.build).cmp(&(
            other.major,
            other.minor,
            other.patch,
            other.build,
        ))
    }
}

impl PartialOrd for ComponentVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for ComponentVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if self.build > 0 {
            write!(f, "-{}", self.build)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_identity_refuses_paths_and_non_numeric_suffixes() {
        for s in [
            "../5.2.3",
            "5.2.3/evil",
            "5.2.3RC1",
            "5.2",
            "5.2.3-",
            "5.2.3-1-2",
        ] {
            assert!(ComponentVersion::parse_release(s).is_none());
        }
        assert!(ComponentVersion::parse_release("5.2.3").is_some());
        assert!(ComponentVersion::parse_release("8.2.35-1").is_some());
    }
}
