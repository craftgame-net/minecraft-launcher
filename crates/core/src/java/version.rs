//! Java version parsing and semver range checks.

use std::fmt;
use std::sync::LazyLock;

use regex::Regex;

/// A Java runtime version reduced to `major.minor.patch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JavaVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl JavaVersion {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Whether this version is inside a semver range such as `>=17.x`
    /// or `8.x`. An unparsable range matches nothing.
    pub fn satisfies(&self, range: &str) -> bool {
        satisfies(&self.to_string(), range)
    }
}

/// `javaVersionToString`: `major.minor.patch`.
impl fmt::Display for JavaVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

// Dots are unescaped and the patterns unanchored.
static LEGACY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"1.(\d+).(\d+)_(\d+)(?:-b(\d+))?").unwrap());
static SEMVER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+)\.(\d+).(\d+)(?:[+.](\d+))?").unwrap());
static SHORT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d+)(?:\.(\d+))?(?:$|[-+])").unwrap());

/// Parses a runtime version: legacy `1.8.0_152-b16` → 8.0.152, otherwise
/// semver `17.0.2+8` → 17.0.2.
///
/// GA builds report `java.version` as `21` or `21.0` (JEP 223 drops
/// trailing zeros), so missing parts count as 0.
pub fn parse_java_runtime_version(s: &str) -> Option<JavaVersion> {
    let parsed = if s.starts_with("1.") {
        parse_legacy(s)
    } else {
        parse_semver(s)
    };
    if parsed.is_none() {
        tracing::error!("Unsupported Java version format: {s}");
    }
    parsed
}

fn parse_legacy(s: &str) -> Option<JavaVersion> {
    let c = LEGACY.captures(s)?;
    Some(JavaVersion::new(
        c[1].parse().ok()?,
        c[2].parse().ok()?,
        c[3].parse().ok()?,
    ))
}

fn parse_semver(s: &str) -> Option<JavaVersion> {
    if let Some(c) = SEMVER.captures(s) {
        return Some(JavaVersion::new(
            c[1].parse().ok()?,
            c[2].parse().ok()?,
            c[3].parse().ok()?,
        ));
    }
    let c = SHORT.captures(s)?;
    let minor = c.get(2).map_or(Some(0), |m| m.as_str().parse().ok())?;
    Some(JavaVersion::new(c[1].parse().ok()?, minor, 0))
}

/// `semver.satisfies(version, range)` with semver semantics.
pub fn satisfies(version: &str, range: &str) -> bool {
    let (Ok(version), Ok(range)) = (
        nodejs_semver::Version::parse(version),
        nodejs_semver::Range::parse(range),
    ) else {
        return false;
    };
    version.satisfies(&range)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_legacy_and_semver_formats() {
        assert_eq!(
            parse_java_runtime_version("1.8.0_152-b16"),
            Some(JavaVersion::new(8, 0, 152))
        );
        assert_eq!(
            parse_java_runtime_version("1.8.0_292"),
            Some(JavaVersion::new(8, 0, 292))
        );
        assert_eq!(
            parse_java_runtime_version("17.0.2+8"),
            Some(JavaVersion::new(17, 0, 2))
        );
        assert_eq!(
            parse_java_runtime_version("21.0.1"),
            Some(JavaVersion::new(21, 0, 1))
        );
        assert_eq!(
            parse_java_runtime_version("10.0.2.13"),
            Some(JavaVersion::new(10, 0, 2))
        );
        assert_eq!(parse_java_runtime_version("not-a-version"), None);
    }

    #[test]
    fn parses_ga_versions_without_trailing_zeros() {
        assert_eq!(
            parse_java_runtime_version("21"),
            Some(JavaVersion::new(21, 0, 0))
        );
        assert_eq!(
            parse_java_runtime_version("21.0"),
            Some(JavaVersion::new(21, 0, 0))
        );
        assert_eq!(
            parse_java_runtime_version("25-ea"),
            Some(JavaVersion::new(25, 0, 0))
        );
        assert_eq!(
            parse_java_runtime_version("17+35"),
            Some(JavaVersion::new(17, 0, 0))
        );
        assert_eq!(parse_java_runtime_version("1.8"), None);
    }

    #[test]
    fn formats_a_version() {
        assert_eq!(JavaVersion::new(17, 0, 2).to_string(), "17.0.2");
    }

    #[test]
    fn ranges_follow_node_semver() {
        assert!(satisfies("17.0.0", ">=17.x"));
        assert!(satisfies("21.0.1", ">=17.x"));
        assert!(!satisfies("16.9.9", ">=17.x"));
        assert!(satisfies("8.0.292", "8.x"));
        assert!(!satisfies("9.0.0", "8.x"));
        assert!(!satisfies("17.0.2", "8.x"));
        assert!(satisfies("17.0.2", ">=16 <20"));
        assert!(!satisfies("21.0.0", ">=16 <20"));
        assert!(satisfies("25.0.1", ">=25"));
        assert!(!satisfies("17.0.0", "not a range"));
    }
}
