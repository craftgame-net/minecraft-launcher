//! Yggdrasil auth at `ygg.mc.craftgame.net` and the account flow.
//!
//! Request bodies and response handling are plain functions so they can be
//! tested offline; [`AuthApi`] abstracts the network for [`AuthManager`].

use std::future::Future;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::config::{Account, SharedConfig};
use crate::deeplink::DeepLinkLogin;
use crate::http::{self, HttpError, RequestCode};
use crate::{endpoints, lang};

const TARGET: &str = "Mojang";
const MANAGER_TARGET: &str = "AuthManager";

/// Mojang-style error codes, in wire order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum MojangErrorCode {
    MethodNotAllowed = 0,
    NotFound = 1,
    UserMigrated = 2,
    InvalidCredentials = 3,
    RateLimit = 4,
    InvalidToken = 5,
    AccessTokenHasProfile = 6,
    CredentialsMissing = 7,
    InvalidSaltVersion = 8,
    UnsupportedMediaType = 9,
    Gone = 10,
    Unreachable = 11,
    /// Never produced; kept for the enum order.
    NotPaid = 12,
    Unknown = 13,
}

impl MojangErrorCode {
    /// Problems in the launcher itself rather than the user's account.
    pub fn is_internal(self) -> bool {
        matches!(
            self,
            Self::MethodNotAllowed
                | Self::NotFound
                | Self::AccessTokenHasProfile
                | Self::CredentialsMissing
                | Self::InvalidSaltVersion
                | Self::UnsupportedMediaType
        )
    }

    /// Key prefix under `auth.mojang.error` in the language file.
    fn lang_key(self) -> &'static str {
        match self {
            Self::MethodNotAllowed => "methodNotAllowed",
            Self::NotFound => "notFound",
            Self::UserMigrated => "accountMigrated",
            Self::InvalidCredentials => "invalidCredentials",
            Self::RateLimit => "tooManyAttempts",
            Self::InvalidToken => "invalidToken",
            Self::AccessTokenHasProfile => "tokenHasProfile",
            Self::CredentialsMissing => "credentialsMissing",
            Self::InvalidSaltVersion => "invalidSaltVersion",
            Self::UnsupportedMediaType => "unsupportedMediaType",
            Self::Gone => "accountGone",
            Self::Unreachable => "unreachable",
            Self::NotPaid => "gameNotPurchased",
            Self::Unknown => "unknownError",
        }
    }

    /// Title and description for an error overlay.
    ///
    /// The strings live in the top-level `[auth.mojang.error]` table of
    /// `en_US.toml`, so they are queried without the `js.` prefix.
    pub fn displayable(self) -> DisplayableError {
        let key = self.lang_key();
        DisplayableError {
            title: lang::query(&format!("auth.mojang.error.{key}Title"), &[]),
            desc: lang::query(&format!("auth.mojang.error.{key}Desc"), &[]),
        }
    }
}

/// `isInternalError`.
pub fn is_internal_error(code: MojangErrorCode) -> bool {
    code.is_internal()
}

/// Error text for the UI (may contain `<br>` and `<a>` tags).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayableError {
    pub title: String,
    pub desc: String,
}

/// `decipherErrorCode` for an error response body.
///
/// A missing or non-object body gives `Unknown`.
pub fn decipher_error_code(body: Option<&Value>) -> MojangErrorCode {
    use MojangErrorCode::*;
    let Some(Value::Object(body)) = body else {
        return Unknown;
    };
    let field = |k: &str| body.get(k).and_then(Value::as_str);
    let message = field("errorMessage");
    match field("error") {
        Some("Method Not Allowed") => MethodNotAllowed,
        Some("Not Found") => NotFound,
        Some("Unsupported Media Type") => UnsupportedMediaType,
        Some("ForbiddenOperationException") => {
            if field("cause") == Some("UserMigratedException") {
                return UserMigrated;
            }
            match message {
                Some("Invalid credentials. Invalid username or password.") => InvalidCredentials,
                Some("Invalid credentials.") => RateLimit,
                Some("Invalid token.") => InvalidToken,
                Some("Forbidden") => CredentialsMissing,
                _ => Unknown,
            }
        }
        Some("IllegalArgumentException") => match message {
            Some("Access token already has a profile assigned.") => AccessTokenHasProfile,
            Some("Invalid salt version") => InvalidSaltVersion,
            _ => Unknown,
        },
        Some("ResourceException" | "GoneException") => Gone,
        _ => Unknown,
    }
}

/// Error code for any request failure: HTTP errors by body, DNS failures
/// as `Unreachable` (`ENOTFOUND`), everything else `Unknown`.
pub fn error_code_for(err: &HttpError) -> MojangErrorCode {
    match err {
        HttpError::Status { body, .. } => decipher_error_code(body.as_ref()),
        HttpError::Request {
            code: RequestCode::Dns,
            ..
        } => MojangErrorCode::Unreachable,
        _ => MojangErrorCode::Unknown,
    }
}

/// A failed auth request with its Mojang error code.
#[derive(Debug, thiserror::Error)]
#[error("{source}")]
pub struct AuthError {
    pub code: MojangErrorCode,
    #[source]
    pub source: Box<HttpError>,
}

impl AuthError {
    pub fn new(source: HttpError) -> AuthError {
        AuthError {
            code: error_code_for(&source),
            source: Box::new(source),
        }
    }

    pub fn is_internal(&self) -> bool {
        self.code.is_internal()
    }

    /// The server could not be asked: no connection, a timeout, a server
    /// failure or a body that is not the auth server's (a captive portal).
    /// The account may still be fine, so the user stays signed in.
    pub fn is_unreachable(&self) -> bool {
        match &*self.source {
            HttpError::Request { .. } | HttpError::Timeout { .. } | HttpError::Parse { .. } => true,
            HttpError::Status { code, .. } => *code >= 500 || matches!(*code, 408 | 429),
        }
    }

    pub fn displayable(&self) -> DisplayableError {
        self.code.displayable()
    }
}

/// Outcome of checking the selected account against the auth server.
#[derive(Debug, Clone, PartialEq)]
pub enum AccountCheck {
    /// Valid and refreshed; holds the players of the user.
    Valid(Vec<Profile>),
    /// The server refused the token, or there is no usable account.
    Rejected,
    /// The server could not be reached: keep the account, try again later.
    Offline,
}

impl AccountCheck {
    fn failed(err: &AuthError) -> AccountCheck {
        if err.is_unreachable() {
            AccountCheck::Offline
        } else {
            AccountCheck::Rejected
        }
    }
}

/// Session returned by `refresh` and `authenticate`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Session {
    #[serde(rename = "accessToken")]
    pub access_token: String,
    #[serde(rename = "clientToken", default)]
    pub client_token: Option<String>,
    #[serde(rename = "selectedProfile", default)]
    pub selected_profile: Option<Profile>,
    /// Every player of the user (Drasl sends it with each refresh).
    #[serde(rename = "availableProfiles", default)]
    pub available_profiles: Vec<Profile>,
    #[serde(default)]
    pub user: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
}

/// Outcome of a POST: status and JSON body (`None` when empty).
pub type RawResponse = http::Result<(u16, Option<Value>)>;

// --- request bodies ---

/// Body of `/validate`. A missing client token is sent as `null`.
pub fn validate_body(access_token: &str, client_token: Option<&str>) -> Value {
    json!({ "accessToken": access_token, "clientToken": client_token })
}

/// Body of `/refresh`.
pub fn refresh_body(access_token: &str, client_token: Option<&str>, request_user: bool) -> Value {
    json!({ "accessToken": access_token, "clientToken": client_token, "requestUser": request_user })
}

/// Body of `/authenticate`; `clientToken` is omitted when `None`.
pub fn authenticate_body(
    username: &str,
    password: &str,
    client_token: Option<&str>,
    request_user: bool,
) -> Value {
    let mut body = Map::new();
    body.insert("agent".into(), json!({ "name": "Minecraft", "version": 1 }));
    body.insert("username".into(), json!(username));
    body.insert("password".into(), json!(password));
    body.insert("requestUser".into(), json!(request_user));
    if let Some(ct) = client_token {
        body.insert("clientToken".into(), json!(ct));
    }
    Value::Object(body)
}

/// Body of `/invalidate`.
pub fn invalidate_body(access_token: &str, client_token: Option<&str>) -> Value {
    json!({ "accessToken": access_token, "clientToken": client_token })
}

// --- response handling ---

fn expect_status(op: &str, expected: u16, actual: u16) {
    if expected != actual {
        tracing::warn!(target: TARGET, "{op} expected {expected} response, received {actual}.");
    }
}

/// Error logging: response bodies and headers
/// are not logged, since auth responses may carry tokens or cookies.
fn log_error(op: &str, err: &HttpError) {
    match err {
        HttpError::Status { code, url, .. } => {
            tracing::error!(target: TARGET, "Error during {op} request (HTTP Response {code}): {err}");
            tracing::debug!(target: TARGET, "URL: {url}");
        }
        HttpError::Request { code, message, .. } => {
            tracing::error!(target: TARGET, "{op} request received no response ({code:?}): {message}")
        }
        HttpError::Timeout { .. } => tracing::error!(target: TARGET, "{op} request timed out."),
        HttpError::Parse { .. } => {
            tracing::error!(target: TARGET, "{op} request received unexpected body (Parse Error).")
        }
    }
}

fn fail(op: &str, err: HttpError) -> AuthError {
    log_error(op, &err);
    AuthError::new(err)
}

/// `validate` result: 2xx gives `status == 204`, 403 gives `false`.
pub fn interpret_validate(response: RawResponse) -> Result<bool, AuthError> {
    match response {
        Ok((status, _)) => {
            expect_status("Mojang Validate", 204, status);
            Ok(status == 204)
        }
        Err(HttpError::Status { code: 403, .. }) => Ok(false),
        Err(e) => Err(fail("Mojang Validate", e)),
    }
}

/// `refresh` / `authenticate` result: a 2xx body parsed as a [`Session`].
pub fn interpret_session(op: &str, response: RawResponse, url: &str) -> Result<Session, AuthError> {
    let (status, body) = response.map_err(|e| fail(op, e))?;
    expect_status(op, 200, status);
    serde_json::from_value(body.unwrap_or(Value::Null)).map_err(|e| {
        fail(
            op,
            HttpError::Parse {
                message: e.to_string(),
                url: url.to_owned(),
            },
        )
    })
}

/// `invalidate` result: any 2xx is success.
pub fn interpret_invalidate(response: RawResponse) -> Result<(), AuthError> {
    let (status, _) = response.map_err(|e| fail("Mojang Invalidate", e))?;
    expect_status("Mojang Invalidate", 204, status);
    Ok(())
}

// --- network ---

/// Network side of the auth flow; [`Yggdrasil`] in production.
pub trait AuthApi: Send + Sync {
    fn validate(
        &self,
        access_token: &str,
        client_token: Option<&str>,
    ) -> impl Future<Output = Result<bool, AuthError>> + Send;

    fn refresh(
        &self,
        access_token: &str,
        client_token: Option<&str>,
    ) -> impl Future<Output = Result<Session, AuthError>> + Send;
}

/// Yggdrasil REST client. Requests use the shared client timeouts (auth
/// requests never hang).
#[derive(Debug, Clone)]
pub struct Yggdrasil {
    base: String,
}

impl Yggdrasil {
    /// Client for the Yggdrasil server at `host`.
    pub fn for_host(host: &str) -> Yggdrasil {
        Yggdrasil::new(endpoints::auth_url(host))
    }

    /// Client for another base URL (e.g. a test server).
    pub fn new(base: impl Into<String>) -> Yggdrasil {
        Yggdrasil {
            base: base.into().trim_end_matches('/').to_owned(),
        }
    }

    pub fn url(&self, endpoint: &str) -> String {
        format!("{}/{endpoint}", self.base)
    }

    async fn post(&self, url: &str, body: &Value) -> RawResponse {
        let request = http::client()
            .post(url)
            .header(reqwest::header::ACCEPT, "application/json")
            .json(body);
        let (status, text) = http::send_text(request, url).await?;
        if text.is_empty() {
            return Ok((status, None));
        }
        Ok((status, Some(http::parse_json(&text, url)?)))
    }

    /// `POST /authenticate`. Unused by the launcher (password login was
    /// removed).
    pub async fn authenticate(
        &self,
        username: &str,
        password: &str,
        client_token: Option<&str>,
    ) -> Result<Session, AuthError> {
        let url = self.url("authenticate");
        let body = authenticate_body(username, password, client_token, true);
        interpret_session("Mojang Authenticate", self.post(&url, &body).await, &url)
    }

    /// `POST /invalidate`. Unused by the launcher (logout keeps the token
    /// valid server-side).
    pub async fn invalidate(
        &self,
        access_token: &str,
        client_token: Option<&str>,
    ) -> Result<(), AuthError> {
        let url = self.url("invalidate");
        interpret_invalidate(
            self.post(&url, &invalidate_body(access_token, client_token))
                .await,
        )
    }
}

impl AuthApi for Yggdrasil {
    async fn validate(
        &self,
        access_token: &str,
        client_token: Option<&str>,
    ) -> Result<bool, AuthError> {
        let url = self.url("validate");
        interpret_validate(
            self.post(&url, &validate_body(access_token, client_token))
                .await,
        )
    }

    async fn refresh(
        &self,
        access_token: &str,
        client_token: Option<&str>,
    ) -> Result<Session, AuthError> {
        let url = self.url("refresh");
        let body = refresh_body(access_token, client_token, true);
        interpret_session("Mojang Refresh", self.post(&url, &body).await, &url)
    }
}

// --- account flow ---

/// Account flow over the shared config.
pub struct AuthManager<A = Yggdrasil> {
    config: SharedConfig,
    api: A,
}

impl AuthManager<Yggdrasil> {
    /// Manager whose API is the Yggdrasil server of the selected account.
    pub fn new(config: SharedConfig) -> Self {
        let api = {
            let config = config.lock().unwrap_or_else(|e| e.into_inner());
            let account = config
                .selected_account_key()
                .and_then(|key| config.auth_account(&key));
            // Without a host nothing is sent: `check_account` stops first.
            let host = account.as_ref().and_then(Account::auth_host);
            Yggdrasil::for_host(host.unwrap_or_default())
        };
        AuthManager { config, api }
    }
}

impl<A: AuthApi> AuthManager<A> {
    pub fn with_api(config: SharedConfig, api: A) -> Self {
        AuthManager { config, api }
    }

    pub fn api(&self) -> &A {
        &self.api
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, crate::config::Config> {
        self.config.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `addCgnAccount`: stores and selects the account, sets the global
    /// client token, saves.
    pub fn add_cgn_account(
        &self,
        uuid: &str,
        access_token: &str,
        username: &str,
        client_token: Option<&str>,
    ) -> std::io::Result<Account> {
        let mut config = self.lock();
        let account = config.add_cgn_account(uuid, access_token, username);
        config.set_client_token(client_token);
        config.save()?;
        Ok(account)
    }

    /// Stores the account from a deep link. Used for cold and warm start
    /// alike, including the client token.
    pub fn add_from_deep_link(&self, link: &DeepLinkLogin) -> std::io::Result<Account> {
        self.store_link(None, link)
    }

    /// Replaces the account under `old_key` with the one of a switch link:
    /// both tokens change, the new account becomes the selected one.
    pub fn replace_account(&self, old_key: &str, link: &DeepLinkLogin) -> std::io::Result<Account> {
        self.store_link(Some(old_key), link)
    }

    fn store_link(&self, old_key: Option<&str>, link: &DeepLinkLogin) -> std::io::Result<Account> {
        let Some(host) = link.trusted_host() else {
            tracing::warn!(target: MANAGER_TARGET, "Refusing a login link for the host {}.", link.host);
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the login link names a host that is not CraftGame's",
            ));
        };
        let mut config = self.lock();
        if let Some(old) = old_key {
            config.remove_auth_account(old);
        }
        let mut account = config.add_cgn_account(&link.uuid, &link.access_token, &link.login);
        config.set_account_auth_host(&link.uuid, host);
        account.auth_host = host.to_owned();
        config.set_client_token(link.client_token.as_deref());
        if let Some(user) = &link.user {
            config.set_account_user(&link.uuid, user);
            account.user_login = user.clone();
        }
        config.save()?;
        Ok(account)
    }

    /// `removeCgnAccount`: removes the account and saves. Does not invalidate
    /// the token server-side.
    pub fn remove_account(&self, key: &str) -> std::io::Result<bool> {
        let mut config = self.lock();
        let removed = config.remove_auth_account(key);
        config.save()?;
        Ok(removed)
    }

    /// `validateCGNAccount`: validates the selected account, then always
    /// refreshes it and stores the new token and player name. `false` means
    /// the user has to sign in again; with no connection the account stays
    /// usable and the result is `true`.
    ///
    /// The result of `validate` is ignored when the request succeeds (a 403
    /// counts as success); only a network or non-403 HTTP error stops the
    /// flow. No selected account gives `false`; a refresh without
    /// `selectedProfile` gives `false`; the account is updated under its map
    /// key, not its trimmed `uuid` field.
    pub async fn validate_account(&self) -> bool {
        !matches!(self.check_account().await, AccountCheck::Rejected)
    }

    /// The flow of [`Self::validate_account`] with the outcome spelled out.
    pub async fn check_account(&self) -> AccountCheck {
        let Some((key, account, client_token)) = ({
            let config = self.lock();
            config.selected_account_key().and_then(|key| {
                let account = config.auth_account(&key)?;
                Some((key, account, config.client_token()))
            })
        }) else {
            return AccountCheck::Rejected;
        };
        if account.auth_host().is_none() {
            tracing::warn!(target: MANAGER_TARGET, "The account has no auth host, it has to sign in again.");
            return AccountCheck::Rejected;
        }
        let client_token = client_token.as_deref();

        if let Err(e) = self.api.validate(&account.access_token, client_token).await {
            return AccountCheck::failed(&e);
        }
        let session = match self.api.refresh(&account.access_token, client_token).await {
            Ok(session) => session,
            Err(e) => {
                tracing::error!(target: MANAGER_TARGET, "Error while validating selected profile: {e}");
                if !e.is_unreachable() {
                    tracing::info!(target: MANAGER_TARGET, "Account access token is invalid.");
                }
                return AccountCheck::failed(&e);
            }
        };
        let Some(profile) = session.selected_profile else {
            tracing::error!(target: MANAGER_TARGET, "Refresh response has no selected profile.");
            return AccountCheck::Rejected;
        };

        let mut config = self.lock();
        if config
            .update_cgn_auth_account(&key, &profile.name, &session.access_token)
            .is_none()
        {
            tracing::warn!(target: MANAGER_TARGET, "The account was removed during validation.");
            return AccountCheck::Rejected;
        }
        if let Err(e) = config.save() {
            tracing::error!(target: MANAGER_TARGET, "Failed to save the configuration: {e}");
        }
        AccountCheck::Valid(session.available_profiles)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use MojangErrorCode::*;
    use std::sync::{Arc, Mutex};

    fn status(code: u16, body: Option<Value>) -> HttpError {
        HttpError::Status {
            code,
            message: String::new(),
            body,
            url: "u".into(),
        }
    }

    // decipherErrorCode maps response bodies.
    #[test]
    fn decipher_error_code_maps_response_bodies() {
        let d = |v: Value| decipher_error_code(Some(&v));
        assert_eq!(d(json!({"error": "Method Not Allowed"})), MethodNotAllowed);
        assert_eq!(d(json!({"error": "Not Found"})), NotFound);
        assert_eq!(
            d(json!({"error": "Unsupported Media Type"})),
            UnsupportedMediaType
        );
        assert_eq!(
            d(json!({"error": "ForbiddenOperationException", "errorMessage": "Invalid token."})),
            InvalidToken
        );
        assert_eq!(
            d(json!({"error": "ForbiddenOperationException", "cause": "UserMigratedException"})),
            UserMigrated
        );
        assert_eq!(
            d(
                json!({"error": "IllegalArgumentException", "errorMessage": "Access token already has a profile assigned."})
            ),
            AccessTokenHasProfile
        );
        assert_eq!(d(json!({"error": "GoneException"})), Gone);
        assert_eq!(d(json!({"error": "Something Else"})), Unknown);
        assert_eq!(
            d(
                json!({"error": "ForbiddenOperationException", "errorMessage": "Invalid credentials."})
            ),
            RateLimit
        );
    }

    #[test]
    fn decipher_handles_missing_bodies() {
        assert_eq!(decipher_error_code(None), Unknown);
        assert_eq!(decipher_error_code(Some(&Value::Null)), Unknown);
        assert_eq!(decipher_error_code(Some(&json!("oops"))), Unknown);
    }

    // isInternalError flags code problems only.
    #[test]
    fn is_internal_error_flags_code_problems_only() {
        assert!(is_internal_error(NotFound));
        assert!(is_internal_error(MethodNotAllowed));
        assert!(!is_internal_error(InvalidToken));
        assert!(!is_internal_error(Unknown));
        assert_eq!(Unknown as u8, 13);
    }

    #[test]
    fn error_codes_for_transport_errors() {
        let dns = HttpError::Request {
            code: RequestCode::Dns,
            message: "error sending request: dns error".into(),
            url: "u".into(),
        };
        assert_eq!(error_code_for(&dns), Unreachable);
        let refused = HttpError::Request {
            code: RequestCode::Refused,
            message: "connection refused".into(),
            url: "u".into(),
        };
        assert_eq!(error_code_for(&refused), Unknown);
        assert_eq!(
            error_code_for(&HttpError::Timeout { url: "u".into() }),
            Unknown
        );
        assert_eq!(error_code_for(&status(500, None)), Unknown);
    }

    #[test]
    fn displayable_errors_come_from_lang() {
        let d = InvalidToken.displayable();
        assert_eq!(d.title, "Ошибка входа:<br>Неверный токен");
        assert_eq!(d.desc, "Токен доступа недействителен");
        assert_eq!(Unknown.displayable().title, "Неизвестная ошибка входа");
        assert_eq!(
            NotPaid.displayable().title,
            "Ошибка входа:<br>Игра не куплена"
        );
    }

    #[test]
    fn request_bodies() {
        assert_eq!(
            validate_body("a", None).to_string(),
            r#"{"accessToken":"a","clientToken":null}"#
        );
        assert_eq!(
            refresh_body("a", Some("c"), true).to_string(),
            r#"{"accessToken":"a","clientToken":"c","requestUser":true}"#
        );
        assert_eq!(
            authenticate_body("u", "p", None, true).to_string(),
            r#"{"agent":{"name":"Minecraft","version":1},"username":"u","password":"p","requestUser":true}"#
        );
        assert!(
            authenticate_body("u", "p", Some("c"), true)
                .to_string()
                .ends_with(r#""requestUser":true,"clientToken":"c"}"#)
        );
        assert_eq!(
            invalidate_body("a", Some("c")),
            json!({"accessToken": "a", "clientToken": "c"})
        );
    }

    #[test]
    fn interprets_responses() {
        assert!(interpret_validate(Ok((204, None))).unwrap());
        assert!(!interpret_validate(Ok((200, None))).unwrap());
        assert!(!interpret_validate(Err(status(403, None))).unwrap());
        let err = interpret_validate(Err(status(
            401,
            Some(json!({"error": "ForbiddenOperationException", "errorMessage": "Invalid token."})),
        )))
        .unwrap_err();
        assert_eq!(err.code, InvalidToken);
        // RestResponse handles errors without throwing.
        let err = interpret_validate(Err(HttpError::Request {
            code: RequestCode::Other,
            message: "boom".into(),
            url: "u".into(),
        }))
        .unwrap_err();
        assert_eq!(err.code, Unknown);

        // Same port through `fail` (the `handleGotError` counterpart): the
        // error is kept and mapped to a code, nothing panics.
        let failed = fail(
            "Test Operation",
            HttpError::Request {
                code: RequestCode::Other,
                message: "boom".into(),
                url: "u".into(),
            },
        );
        assert_eq!(failed.code, Unknown);
        assert!(matches!(*failed.source, HttpError::Request { .. }));

        let body = json!({"accessToken": "new", "clientToken": "ct", "selectedProfile": {"id": "x", "name": "Nick"}, "user": {"id": "y"}});
        let session = interpret_session("Mojang Refresh", Ok((200, Some(body))), "u").unwrap();
        assert_eq!(session.access_token, "new");
        assert_eq!(session.selected_profile.unwrap().name, "Nick");
        let err = interpret_session("Mojang Refresh", Ok((200, None)), "u").unwrap_err();
        assert!(matches!(*err.source, HttpError::Parse { .. }));
        assert!(interpret_invalidate(Ok((204, None))).is_ok());
    }

    /// Scripted [`AuthApi`] for the flow tests.
    struct FakeApi {
        validate: Mutex<Option<Result<bool, AuthError>>>,
        refresh: Mutex<Option<Result<Session, AuthError>>>,
        seen: Mutex<Vec<(String, Option<String>)>>,
    }

    impl FakeApi {
        fn new(
            validate: Result<bool, AuthError>,
            refresh: Option<Result<Session, AuthError>>,
        ) -> Self {
            FakeApi {
                validate: Mutex::new(Some(validate)),
                refresh: Mutex::new(refresh),
                seen: Mutex::default(),
            }
        }
    }

    impl AuthApi for FakeApi {
        async fn validate(
            &self,
            access_token: &str,
            client_token: Option<&str>,
        ) -> Result<bool, AuthError> {
            self.seen
                .lock()
                .unwrap()
                .push((access_token.into(), client_token.map(Into::into)));
            self.validate
                .lock()
                .unwrap()
                .take()
                .expect("validate called once")
        }
        async fn refresh(&self, _: &str, _: Option<&str>) -> Result<Session, AuthError> {
            self.refresh
                .lock()
                .unwrap()
                .take()
                .expect("unexpected refresh")
        }
    }

    fn session(name: Option<&str>) -> Session {
        Session {
            access_token: "tok2".into(),
            client_token: Some("other".into()),
            selected_profile: name.map(|n| Profile {
                id: "id".into(),
                name: n.into(),
            }),
            available_profiles: vec![
                Profile {
                    id: "id".into(),
                    name: "Nick".into(),
                },
                Profile {
                    id: "id2".into(),
                    name: "Second".into(),
                },
            ],
            user: None,
        }
    }

    fn manager(api: FakeApi) -> (tempfile::TempDir, AuthManager<FakeApi>) {
        let tmp = tempfile::tempdir().unwrap();
        let config = Config::load_from(
            &tmp.path().join("ud"),
            &tmp.path().join("legacy.json"),
            &tmp.path().join("data"),
        );
        let m = AuthManager::with_api(Arc::new(Mutex::new(config)), api);
        m.add_cgn_account(" uuid-1 ", "tok1", "Login", Some("ct"))
            .unwrap();
        m.config
            .lock()
            .unwrap()
            .set_account_auth_host(" uuid-1 ", "ygg.mc.craftgame.net");
        (tmp, m)
    }

    fn run<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn refresh_returns_the_players_of_the_user() {
        let (_tmp, m) = manager(FakeApi::new(Ok(true), Some(Ok(session(Some("Nick"))))));
        let AccountCheck::Valid(profiles) = run(m.check_account()) else {
            panic!("the account is valid");
        };
        assert_eq!(
            profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["Nick", "Second"]
        );
    }

    #[test]
    fn missing_available_profiles_is_an_empty_list() {
        let body = json!({"accessToken": "a", "selectedProfile": {"id": "x", "name": "N"}});
        let session = interpret_session("Mojang Refresh", Ok((200, Some(body))), "u").unwrap();
        assert!(session.available_profiles.is_empty());
    }

    #[test]
    fn switch_link_replaces_the_account_and_both_tokens() {
        let (_tmp, m) = manager(FakeApi::new(Ok(true), None));
        let link = DeepLinkLogin {
            uuid: "uuid-2".into(),
            access_token: "tok9".into(),
            host: "ygg.mc.craftgame.net".into(),
            login: "Second".into(),
            client_token: Some("ct9".into()),
            user: Some("owner".into()),
        };
        m.replace_account("uuid-1", &link).unwrap();
        let config = m.lock();
        assert!(config.auth_account("uuid-1").is_none());
        assert_eq!(config.selected_account_key().as_deref(), Some("uuid-2"));
        assert_eq!(config.auth_account("uuid-2").unwrap().access_token, "tok9");
        assert_eq!(config.client_token().as_deref(), Some("ct9"));
        assert_eq!(config.auth_account("uuid-2").unwrap().user_login, "owner");
    }

    #[test]
    fn validate_then_refresh_updates_account() {
        for validate in [Ok(true), Ok(false)] {
            let (_tmp, m) = manager(FakeApi::new(validate, Some(Ok(session(Some("Nick"))))));
            assert!(run(m.validate_account()));
            assert_eq!(
                m.api().seen.lock().unwrap()[0],
                ("tok1".into(), Some("ct".into()))
            );
            let config = m.config.lock().unwrap();
            let account = config.account().unwrap();
            assert_eq!(account.access_token, "tok2");
            assert_eq!(account.display_name, "Nick");
            assert_eq!(account.username, "Login");
            // The refreshed client token is not stored.
            assert_eq!(config.client_token().as_deref(), Some("ct"));
            // Saved to disk.
            let saved = std::fs::read_to_string(config.path()).unwrap();
            assert!(saved.contains("tok2"));
        }
    }

    #[test]
    fn unreachable_server_keeps_the_account() {
        let (_tmp, m) = manager(FakeApi::new(Err(AuthError::new(status(500, None))), None));
        assert_eq!(run(m.check_account()), AccountCheck::Offline);
        let network = HttpError::Request {
            code: RequestCode::Dns,
            message: "dns error".into(),
            url: "u".into(),
        };
        let (_tmp, m) = manager(FakeApi::new(Err(AuthError::new(network)), None));
        assert!(run(m.validate_account()));
        let timeout = HttpError::Timeout { url: "u".into() };
        let (_tmp, m) = manager(FakeApi::new(Ok(true), Some(Err(AuthError::new(timeout)))));
        assert_eq!(run(m.check_account()), AccountCheck::Offline);
        // The stored token is untouched.
        assert_eq!(
            m.config.lock().unwrap().account().unwrap().access_token,
            "tok1"
        );
    }

    #[test]
    fn refused_token_is_rejected() {
        let (_tmp, m) = manager(FakeApi::new(Err(AuthError::new(status(401, None))), None));
        assert_eq!(run(m.check_account()), AccountCheck::Rejected);
    }

    #[test]
    fn refresh_failures_return_false() {
        let (_tmp, m) = manager(FakeApi::new(
            Ok(true),
            Some(Err(AuthError::new(status(403, None)))),
        ));
        assert!(!run(m.validate_account()));
        assert_eq!(
            m.config.lock().unwrap().account().unwrap().access_token,
            "tok1"
        );

        let (_tmp, m) = manager(FakeApi::new(Ok(true), Some(Ok(session(None)))));
        assert!(!run(m.validate_account()));
    }

    #[test]
    fn no_selected_account_returns_false() {
        let (_tmp, m) = manager(FakeApi::new(Ok(true), None));
        assert!(m.remove_account(" uuid-1 ").unwrap());
        assert!(!run(m.validate_account()));
    }

    #[test]
    fn link_for_a_foreign_host_is_refused() {
        let (_tmp, m) = manager(FakeApi::new(Ok(true), None));
        for host in [
            "evil.example",
            "craftgame.net.evil.example",
            "evilcraftgame.net",
        ] {
            let link =
                crate::deeplink::parse(&format!("cgnml://u2:t2@{host}/?login=Nick")).unwrap();
            assert!(m.add_from_deep_link(&link).is_err(), "{host}");
        }
        // The stored account is untouched.
        assert_eq!(
            m.config.lock().unwrap().selected_account_key().as_deref(),
            Some(" uuid-1 ")
        );
    }

    #[test]
    fn account_without_a_host_has_to_sign_in_again() {
        let (_tmp, m) = manager(FakeApi::new(Ok(true), None));
        m.config
            .lock()
            .unwrap()
            .set_account_auth_host(" uuid-1 ", "");
        assert_eq!(run(m.check_account()), AccountCheck::Rejected);
        assert!(!run(m.validate_account()));
    }

    #[test]
    fn link_host_is_stored_with_the_account() {
        let (_tmp, m) = manager(FakeApi::new(Ok(true), None));
        let link = crate::deeplink::parse("cgnml://u2:t2@ygg2.craftgame.net/?login=Nick").unwrap();
        let account = m.add_from_deep_link(&link).unwrap();
        assert_eq!(account.auth_host(), Some("ygg2.craftgame.net"));
        let config = m.config.lock().unwrap();
        assert_eq!(
            config.auth_account("u2").unwrap().auth_host,
            "ygg2.craftgame.net"
        );
    }

    #[test]
    fn manager_talks_to_the_host_of_the_selected_account() {
        let (_tmp, m) = manager(FakeApi::new(Ok(true), None));
        let link = crate::deeplink::parse("cgnml://u2:t2@ygg2.craftgame.net/?login=Nick").unwrap();
        m.add_from_deep_link(&link).unwrap();
        let again = AuthManager::new(m.config.clone());
        assert_eq!(
            again.api().url("refresh"),
            "https://ygg2.craftgame.net/auth/refresh"
        );
    }

    #[test]
    fn deep_link_login_stores_client_token() {
        let (_tmp, m) = manager(FakeApi::new(Ok(true), None));
        let link =
            crate::deeplink::parse("cgnml://u2:t2@ygg.mc.craftgame.net/?login=Nick&token=ct2")
                .unwrap();
        m.add_from_deep_link(&link).unwrap();
        let config = m.config.lock().unwrap();
        assert_eq!(config.selected_account_key().as_deref(), Some("u2"));
        assert_eq!(config.client_token().as_deref(), Some("ct2"));
        assert_eq!(config.account().unwrap().display_name, "Nick");
    }
}
