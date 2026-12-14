//! `cgnml://` login links from the website.
//!
//! Format: `cgnml://<uuid>:<accessToken>@<host>?login=<playerName>&token=<clientToken>`.
//! The URL holds an access token: never log it whole.

use crate::endpoints::DEEP_LINK_SCHEME;

/// Login data carried by a deep link.
#[derive(Clone, PartialEq, Eq)]
pub struct DeepLinkLogin {
    /// Userinfo user, as it appears (percent-encoded, not decoded).
    pub uuid: String,
    /// Userinfo password, as it appears; `""` when absent.
    pub access_token: String,
    /// First `login` query value, decoded.
    pub login: String,
    /// First `token` query value, decoded.
    pub client_token: Option<String>,
    /// Host of the link, with the port when there is one: the Yggdrasil
    /// server of the account.
    pub host: String,
    /// First `user` query value, decoded: the website login. Absent in links
    /// of older website versions.
    pub user: Option<String>,
}

impl std::fmt::Debug for DeepLinkLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeepLinkLogin")
            .field("uuid", &self.uuid)
            .field("access_token", &"***")
            .field("host", &self.host)
            .field("login", &self.login)
            .field("user", &self.user)
            .field("client_token", &self.client_token.as_ref().map(|_| "***"))
            .finish()
    }
}

impl DeepLinkLogin {
    /// The link's host when it is a CraftGame host (see
    /// [`crate::endpoints::is_trusted_auth_host`]); `None` otherwise.
    pub fn trusted_host(&self) -> Option<&str> {
        crate::endpoints::is_trusted_auth_host(&self.host).then_some(self.host.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DeepLinkError {
    #[error("deep link is not a valid URL")]
    InvalidUrl,
    #[error("deep link scheme is not '{DEEP_LINK_SCHEME}'")]
    WrongScheme,
    /// A link without a `login` parameter is rejected.
    #[error("deep link has no 'login' parameter")]
    MissingLogin,
}

/// Parses a login link. The scheme check is case-insensitive, as in the
/// URL parser; host and path are ignored.
pub fn parse(raw: &str) -> Result<DeepLinkLogin, DeepLinkError> {
    let url = url::Url::parse(raw).map_err(|_| DeepLinkError::InvalidUrl)?;
    if url.scheme() != DEEP_LINK_SCHEME {
        return Err(DeepLinkError::WrongScheme);
    }
    let first = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    Ok(DeepLinkLogin {
        uuid: url.username().to_owned(),
        access_token: url.password().unwrap_or("").to_owned(),
        login: first("login").ok_or(DeepLinkError::MissingLogin)?,
        host: match (url.host_str(), url.port()) {
            (Some(host), Some(port)) => format!("{host}:{port}"),
            (Some(host), None) => host.to_owned(),
            (None, _) => String::new(),
        },
        client_token: first("token"),
        user: first("user").filter(|u| !u.is_empty()),
    })
}

/// First argument starting with `cgnml://` (case-sensitive prefix).
///
/// Used for both cold start and the second-instance forward. Only an
/// argument with the deep link scheme counts, so a Windows path such as
/// `C:\...\cgnml.exe` is never taken for a link.
pub fn extract_from_argv<I, S>(args: I) -> Option<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let prefix = format!("{DEEP_LINK_SCHEME}://");
    args.into_iter()
        .map(|a| a.as_ref().to_owned())
        .find(|a| a.starts_with(&prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_example_link() {
        let link =
            parse("cgnml://6c9e0b1e7a2b4c1d9f00aa11bb22cc33:eyJhbGciOi...@auth/?login=Nick&token=2f1c0e...").unwrap();
        assert_eq!(link.uuid, "6c9e0b1e7a2b4c1d9f00aa11bb22cc33");
        assert_eq!(link.access_token, "eyJhbGciOi...");
        assert_eq!(link.login, "Nick");
        assert_eq!(link.client_token.as_deref(), Some("2f1c0e..."));
        assert!(!format!("{link:?}").contains("eyJ"));
    }

    #[test]
    fn host_is_kept_and_checked() {
        let link = parse("cgnml://u:t@ygg.mc.craftgame.net/?login=N").unwrap();
        assert_eq!(link.host, "ygg.mc.craftgame.net");
        assert_eq!(link.trusted_host(), Some("ygg.mc.craftgame.net"));
        let port = parse("cgnml://u:t@ygg.craftgame.net:8443/?login=N").unwrap();
        assert_eq!(port.trusted_host(), None);
        assert_eq!(
            parse("cgnml://u:t@evil.example/?login=N")
                .unwrap()
                .trusted_host(),
            None
        );
    }

    #[test]
    fn user_is_optional() {
        let with = parse("cgnml://u:t@a/?login=N&token=c&user=taranovegor").unwrap();
        assert_eq!(with.user.as_deref(), Some("taranovegor"));
        assert_eq!(with.login, "N");
        assert_eq!(parse("cgnml://u:t@a/?login=N").unwrap().user, None);
        assert_eq!(parse("cgnml://u:t@a/?login=N&user=").unwrap().user, None);
    }

    #[test]
    fn missing_login_is_rejected() {
        assert_eq!(
            parse("cgnml://u:t@auth/?token=x"),
            Err(DeepLinkError::MissingLogin)
        );
    }

    #[test]
    fn missing_token_and_password() {
        let link = parse("cgnml://u@auth?login=N").unwrap();
        assert_eq!(link.client_token, None);
        assert_eq!(link.access_token, "");
    }

    #[test]
    fn userinfo_stays_encoded_and_query_is_decoded() {
        let link =
            parse("cgnml://u:a%2Fb%3D@auth/?login=Nick+Name&login=Other&token=a%20b").unwrap();
        assert_eq!(link.access_token, "a%2Fb%3D");
        assert_eq!(link.login, "Nick Name");
        assert_eq!(link.client_token.as_deref(), Some("a b"));
    }

    #[test]
    fn scheme_checks() {
        assert!(parse("CGNML://u:t@auth/?login=N").is_ok());
        assert_eq!(
            parse("https://u:t@auth/?login=N"),
            Err(DeepLinkError::WrongScheme)
        );
        assert_eq!(
            parse(r"C:\Program Files\cgnml.exe"),
            Err(DeepLinkError::WrongScheme)
        );
        assert_eq!(parse("not a url"), Err(DeepLinkError::InvalidUrl));
    }

    #[test]
    fn argv_extraction_ignores_paths() {
        assert_eq!(
            extract_from_argv([r"C:\Users\u\AppData\Local\cgnml\cgnml.exe"]),
            None
        );
        assert_eq!(
            extract_from_argv(["/opt/CraftGame Launcher/cgnml", "--flag"]),
            None
        );
        assert_eq!(
            extract_from_argv(["cgnml.exe", "cgnml://u:t@a/?login=N", "cgnml://second"]).as_deref(),
            Some("cgnml://u:t@a/?login=N")
        );
        assert_eq!(
            extract_from_argv(["cgnml.exe", "CGNML://u:t@a/?login=N"]),
            None
        );
    }
}
