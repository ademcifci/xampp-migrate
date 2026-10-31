//! PHP-only update mode: replace XAMPP's `php` folder with a newer official
//! windows.php.net build, leaving Apache, MariaDB and the sites in place.
//! See docs/PHP_ONLY_MODE_PLAN.md.
//!
//! So far: the read-only check (`inventory`, P1); PHP builds from
//! windows.php.net, pinned, downloaded, verified and extracted (`release`,
//! P2); and preparing one to replace XAMPP's, tested without touching the
//! XAMPP folder (`prepare`, P3).

pub mod inventory;
pub mod prepare;
pub mod release;
pub mod switch;
pub mod test_instance;
pub mod support;
mod phpmyadmin_compat;

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;

/// A PHP version as windows.php.net names builds: `8.2.35`, or `8.2.35-1`
/// for a rebuild of the same PHP version (P0 findings). `build` is 0 when
/// there is no suffix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PhpVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    pub build: u32,
}

impl PhpVersion {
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

fn leading_number(part: &str) -> Option<u32> {
    let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

impl Ord for PhpVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch, self.build).cmp(&(
            other.major,
            other.minor,
            other.patch,
            other.build,
        ))
    }
}

impl PartialOrd for PhpVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for PhpVersion {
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
    fn parses_plain_rebuilt_and_tagged_versions() {
        let v = PhpVersion::parse("8.2.12").unwrap();
        assert_eq!((v.major, v.minor, v.patch, v.build), (8, 2, 12, 0));
        let v = PhpVersion::parse("8.2.35-1").unwrap();
        assert_eq!((v.major, v.minor, v.patch, v.build), (8, 2, 35, 1));
        assert_eq!(v.to_string(), "8.2.35-1");
        assert_eq!(v.line(), "8.2");
        let v = PhpVersion::parse("8.3.0RC1").unwrap();
        assert_eq!((v.major, v.minor, v.patch), (8, 3, 0));
        assert!(PhpVersion::parse("8.2").is_none());
        let v = PhpVersion::from_php_v("PHP 8.2.12 (cli) (built: Oct 24 2023) (ZTS Visual C++ 2019 x64)").unwrap();
        assert_eq!(v.to_string(), "8.2.12");
        assert!(PhpVersion::from_php_v("not php").is_none());
        assert!(PhpVersion::parse("PHP").is_none());
    }

    #[test]
    fn orders_numerically_with_rebuilds_last() {
        let v = |s| PhpVersion::parse(s).unwrap();
        assert!(v("8.2.9") < v("8.2.12"));
        assert!(v("8.2.35") < v("8.2.35-1"));
        assert!(v("8.2.35-1") < v("8.3.0"));
        assert!(v("8.2.35").same_release(&v("8.2.35-1")));
    }
}
