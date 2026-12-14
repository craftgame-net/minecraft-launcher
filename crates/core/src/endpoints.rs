//! CraftGame.net service endpoints.

// The Yggdrasil host is not listed here: every sign-in brings it in the
// login link and the account keeps it.

/// Only CraftGame hosts may hold a token: a `cgnml://` link can be opened by
/// any page, and its host decides where the token is sent.
pub fn is_trusted_auth_host(host: &str) -> bool {
    let plain = !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
    plain && (host == "craftgame.net" || host.ends_with(".craftgame.net"))
}

/// Yggdrasil API of `host` (`validate`, `refresh`, ...).
pub fn auth_url(host: &str) -> String {
    format!("https://{host}/auth")
}

/// authlib-injector endpoint of `host`, given to the game.
pub fn authlib_injector_url(host: &str) -> String {
    format!("https://{host}/authlib-injector")
}
pub const WEBSITE_AUTH: &str = "https://craftgame.net/launcher/auth";
/// Base of the CraftGame API; every path below hangs on it.
pub const API: &str = "https://api.craftgame.net/v1";

/// Switch of the active profile.
pub fn launcher_profile_url() -> String {
    format!("{API}/minecraft/launcher/profile")
}

pub const SERVER_LIST: &str = "https://api.craftgame.net/v1/minecraft/server-list";
/// Launcher version policy (see `policy`): a small JSON file read before
/// and independently of the server list. Change the URL here to move it.
pub const LAUNCHER_POLICY: &str = "https://api.craftgame.net/v1/minecraft/launcher/policy";
/// Raw skin texture of a profile (the API looks the name up).
pub fn skin_url(name: &str) -> String {
    format!("{API}/minecraft/skins/{name}.png")
}
pub const RELEASES: &str = "https://github.com/craftgame-net/minecraft-launcher/releases";

/// Deep-link scheme registered by the launcher (`cgnml://...`).
pub const DEEP_LINK_SCHEME: &str = "cgnml";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_craftgame_hosts_are_trusted() {
        for ok in ["craftgame.net", "ygg.mc.craftgame.net", "a-b.craftgame.net"] {
            assert!(is_trusted_auth_host(ok), "{ok}");
        }
        for bad in [
            "",
            "evil.example",
            "craftgame.net.evil.example",
            "evilcraftgame.net",
            "ygg.craftgame.net:8443",
            "ygg.craftgame.net/x",
            "user@craftgame.net",
            ".craftgame.net.",
        ] {
            assert!(!is_trusted_auth_host(bad), "{bad}");
        }
    }

    #[test]
    fn urls_follow_the_host() {
        assert_eq!(
            auth_url("ygg.craftgame.net"),
            "https://ygg.craftgame.net/auth"
        );
        assert_eq!(
            authlib_injector_url("ygg.craftgame.net"),
            "https://ygg.craftgame.net/authlib-injector"
        );
    }
}
