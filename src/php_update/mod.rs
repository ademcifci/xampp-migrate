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
mod preload;
pub mod release;
pub mod switch;
pub mod test_instance;
pub mod support;
mod phpmyadmin_compat;

/// Preserve the PHP API while sharing version ordering with other components.
pub use crate::component_version::ComponentVersion as PhpVersion;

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
