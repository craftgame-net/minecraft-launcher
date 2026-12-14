//! Platform names and Minecraft version comparison.

/// Current platform name as used in the index: `win32`, `darwin` or `linux`.
pub fn current_platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        std::env::consts::OS
    }
}

/// Current architecture name as used in the index: `x64`, `arm64`, `ia32`...
pub fn current_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    }
}

/// Mojang OS name for an index platform name: `darwin`→`osx`, `win32`→`windows`.
pub fn mojang_os_for(platform: &str) -> &str {
    match platform {
        "darwin" => "osx",
        "win32" => "windows",
        other => other,
    }
}

/// Mojang OS name of the current platform.
pub fn mojang_os() -> &'static str {
    mojang_os_for(current_platform())
}

/// Parses a version part like `parseInt`: leading digits after optional
/// whitespace and sign, `None` when there are none.
fn parse_int(s: &str) -> Option<i64> {
    let s = s.trim_start();
    let (neg, rest) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let value: i64 = digits.parse().ok()?;
    Some(if neg { -value } else { value })
}

/// True if `actual` is at least `desired` (`mcVersionAtLeast`).
///
/// Parts are compared with `parseInt` semantics; a part that is not a
/// number compares as equal, so `"abc"` is at least anything (kept as is).
pub fn mc_version_at_least(desired: &str, actual: &str) -> bool {
    let actual: Vec<&str> = actual.split('.').collect();
    for (i, d) in desired.split('.').enumerate() {
        let d = parse_int(d);
        let a = parse_int(actual.get(i).copied().unwrap_or("0"));
        if let (Some(a), Some(d)) = (a, d) {
            if a > d {
                return true;
            }
            if a < d {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_mojang_os_maps_the_platform() {
        assert_eq!(mojang_os_for("darwin"), "osx");
        assert_eq!(mojang_os_for("win32"), "windows");
        assert_eq!(mojang_os_for("linux"), "linux");
        assert_eq!(mojang_os_for("freebsd"), "freebsd");
        let expected = if cfg!(windows) {
            "windows"
        } else if cfg!(target_os = "macos") {
            "osx"
        } else {
            "linux"
        };
        assert_eq!(mojang_os(), expected);
    }

    #[test]
    fn mc_version_at_least_handles_major_version_jumps() {
        assert!(mc_version_at_least("1.13", "26.1.2"));
        assert!(!mc_version_at_least("1.17", "1.16.5"));
        assert!(mc_version_at_least("1.17", "1.17"));
        assert!(!mc_version_at_least("1.20.5", "1.20.4"));
        assert!(mc_version_at_least("1.20.5", "1.20.6"));
        assert!(mc_version_at_least("8", "17.0.2"));
        assert!(!mc_version_at_least("1.20.5", "1.20"));
        assert!(mc_version_at_least("1.20.5", "26.3"));
    }

    #[test]
    fn mc_version_at_least_uses_parse_int_semantics() {
        assert!(mc_version_at_least("17", "17-pre1"));
        assert!(!mc_version_at_least("18", "17-pre1"));
        assert!(mc_version_at_least("26", "abc"));
        // The missing second part reads as 0.
        assert!(!mc_version_at_least("1.20", "abc"));
    }
}
