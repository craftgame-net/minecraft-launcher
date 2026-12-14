//! Player switch on the website: one Drasl token is bound to one player, so
//! the website signs in as the chosen player and hands back a fresh link.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::deeplink::{self, DeepLinkLogin};
use crate::{endpoints, http};

const TARGET: &str = "cgnml::profile";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SwitchError {
    /// The tokens are rejected: the user has to sign in again.
    #[error("the session is no longer valid")]
    SignInAgain,
    #[error("the player does not belong to the account")]
    NotFound,
    /// Network, website or Drasl failure; worth a retry later.
    #[error("the website is unavailable")]
    Unavailable,
}

#[derive(Deserialize)]
struct SwitchResponse {
    uri: String,
}

/// Maps an `error.code` of the website to what the launcher does about it.
pub fn error_for(code: Option<&str>) -> SwitchError {
    match code {
        Some("missing_token" | "invalid_token" | "unknown_user") => SwitchError::SignInAgain,
        Some("profile_not_found") => SwitchError::NotFound,
        _ => SwitchError::Unavailable,
    }
}

fn error_code(body: &Option<Value>) -> Option<&str> {
    body.as_ref()?.get("error")?.get("code")?.as_str()
}

/// `POST /minecraft/launcher/profile`. The old access token stops working
/// even when the call fails after the token check.
pub async fn switch(
    access_token: &str,
    client_token: &str,
    profile: &str,
) -> Result<DeepLinkLogin, SwitchError> {
    let url = &endpoints::launcher_profile_url();
    let request = http::client()
        .post(url)
        .bearer_auth(access_token)
        .header("X-Client-Token", client_token)
        .json(&json!({ "profile": profile }));
    let text = match http::send_text(request, url).await {
        Ok((_, text)) => text,
        Err(http::HttpError::Status { code, body, .. }) => {
            let err = error_for(error_code(&body));
            tracing::warn!(target: TARGET, "Player switch refused (HTTP {code}): {err}");
            return Err(err);
        }
        Err(e) => {
            tracing::warn!(target: TARGET, "Player switch failed: {e}");
            return Err(SwitchError::Unavailable);
        }
    };
    let response: SwitchResponse = serde_json::from_str(&text).map_err(|_| {
        tracing::warn!(target: TARGET, "Player switch returned an unexpected body.");
        SwitchError::Unavailable
    })?;
    deeplink::parse(&response.uri).map_err(|e| {
        tracing::warn!(target: TARGET, "Player switch returned a bad link: {e}");
        SwitchError::Unavailable
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_map_to_actions() {
        assert_eq!(error_for(Some("invalid_token")), SwitchError::SignInAgain);
        assert_eq!(error_for(Some("missing_token")), SwitchError::SignInAgain);
        assert_eq!(error_for(Some("unknown_user")), SwitchError::SignInAgain);
        assert_eq!(error_for(Some("profile_not_found")), SwitchError::NotFound);
        assert_eq!(error_for(Some("auth_failed")), SwitchError::Unavailable);
        assert_eq!(error_for(Some("invalid_request")), SwitchError::Unavailable);
        assert_eq!(error_for(None), SwitchError::Unavailable);
    }

    #[test]
    fn code_is_read_from_the_error_body() {
        let body = Some(json!({"error": {"code": "profile_not_found", "message": "x"}}));
        assert_eq!(error_code(&body), Some("profile_not_found"));
        assert_eq!(error_code(&None), None);
    }
}
