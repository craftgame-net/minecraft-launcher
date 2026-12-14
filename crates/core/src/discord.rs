//! Discord Rich Presence.
//!
//! The client id and texts come from the distribution index. Calls block on
//! the Discord IPC socket for a moment; run them off the UI thread.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::distribution::{DistroDiscord, ServerDiscord};
use discord_rich_presence::activity::{Activity, Assets, Timestamps};
use discord_rich_presence::{DiscordIpc, DiscordIpcClient};

/// Presence stage shown in the `details` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Waiting,
    Loading,
    Joining,
    Joined,
}

impl Stage {
    /// Lang key used when neither the server nor the distribution sets a text.
    pub fn lang_key(self) -> &'static str {
        match self {
            Stage::Waiting => "discord.waiting",
            Stage::Loading => "landing.discord.loading",
            Stage::Joining => "landing.discord.joining",
            Stage::Joined => "landing.discord.joined",
        }
    }
}

/// Lang key of the state line (`На сервере {shortId}`).
pub const STATE_LANG_KEY: &str = "discord.state";

/// Resolved presence texts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTexts {
    pub waiting: String,
    pub state: String,
    pub loading: String,
    pub joining: String,
    pub joined: String,
}

impl ResolvedTexts {
    /// Server value, else distribution value, else `lang(key)`. `{shortId}`
    /// is replaced once.
    pub fn resolve(
        general: &DistroDiscord,
        server: &ServerDiscord,
        lang: impl Fn(&str) -> String,
    ) -> Self {
        let short_id = server.short_id.clone().unwrap_or_default();
        let pick = |s: &Option<String>, g: &Option<String>, key: &str| {
            let text = s.clone().or_else(|| g.clone()).unwrap_or_else(|| lang(key));
            text.replacen("{shortId}", &short_id, 1)
        };
        let (s, g) = (server, general);
        Self {
            waiting: pick(&s.waiting_text, &g.waiting_text, Stage::Waiting.lang_key()),
            state: pick(&s.state_text, &g.state_text, STATE_LANG_KEY),
            loading: pick(&s.loading_text, &g.loading_text, Stage::Loading.lang_key()),
            joining: pick(&s.joining_text, &g.joining_text, Stage::Joining.lang_key()),
            joined: pick(&s.joined_text, &g.joined_text, Stage::Joined.lang_key()),
        }
    }

    pub fn for_stage(&self, stage: Stage) -> &str {
        match stage {
            Stage::Waiting => &self.waiting,
            Stage::Loading => &self.loading,
            Stage::Joining => &self.joining,
            Stage::Joined => &self.joined,
        }
    }
}

/// Presence data independent of the IPC client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Presence {
    pub details: String,
    pub state: String,
    pub large_image_key: Option<String>,
    pub large_image_text: Option<String>,
    pub small_image_key: Option<String>,
    pub small_image_text: Option<String>,
    /// Ms since the Unix epoch.
    pub start_timestamp: i64,
}

impl Presence {
    fn activity(&self) -> Activity<'_> {
        let mut assets = Assets::new();
        if let Some(v) = &self.large_image_key {
            assets = assets.large_image(v.as_str());
        }
        if let Some(v) = &self.large_image_text {
            assets = assets.large_text(v.as_str());
        }
        if let Some(v) = &self.small_image_key {
            assets = assets.small_image(v.as_str());
        }
        if let Some(v) = &self.small_image_text {
            assets = assets.small_text(v.as_str());
        }
        Activity::new()
            .details(self.details.as_str())
            .state(self.state.as_str())
            .assets(assets)
            .timestamps(Timestamps::new().start(self.start_timestamp))
    }
}

/// A connected Rich Presence session (`initRPC` .. `shutdownRPC`).
pub struct DiscordRpc {
    client: DiscordIpcClient,
    texts: ResolvedTexts,
    presence: Presence,
}

impl DiscordRpc {
    /// Connects to the local Discord client and shows the `waiting` stage
    /// (or `initial_details`). Returns `None` when Discord is not running
    /// or the handshake fails; the error is logged, not retried.
    pub fn init(
        general: &DistroDiscord,
        server: &ServerDiscord,
        lang: impl Fn(&str) -> String,
        initial_details: Option<String>,
    ) -> Option<Self> {
        let texts = ResolvedTexts::resolve(general, server, lang);
        let presence = Presence {
            details: initial_details.unwrap_or_else(|| texts.waiting.clone()),
            state: texts.state.clone(),
            large_image_key: server.large_image_key.clone(),
            large_image_text: server.large_image_text.clone(),
            small_image_key: general.small_image_key.clone(),
            small_image_text: general.small_image_text.clone(),
            start_timestamp: now_ms(),
        };
        let Some(client_id) = general.client_id.as_deref() else {
            tracing::info!("Discord Rich Presence is not configured (no clientId)");
            return None;
        };
        let mut client = DiscordIpcClient::new(client_id);
        if let Err(e) = client.connect() {
            tracing::info!("Unable to initialize Discord Rich Presence: {e}");
            return None;
        }
        let mut rpc = Self {
            client,
            texts,
            presence,
        };
        rpc.push();
        Some(rpc)
    }

    /// Shows the text for `stage` in the details line.
    pub fn set_stage(&mut self, stage: Stage) {
        self.presence.details = self.texts.for_stage(stage).to_owned();
        self.push();
    }

    pub fn presence(&self) -> &Presence {
        &self.presence
    }

    fn push(&mut self) {
        if let Err(e) = self.client.set_activity(self.presence.activity()) {
            tracing::warn!("Failed to set Discord activity: {e}");
        }
    }

    /// Clears the activity and closes the connection.
    pub fn shutdown(mut self) {
        let _ = self.client.clear_activity();
        let _ = self.client.close();
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lang(key: &str) -> String {
        match key {
            "discord.state" => "На сервере {shortId}".into(),
            other => format!("<{other}>"),
        }
    }

    #[test]
    fn server_text_wins_over_distribution_and_lang() {
        let general: DistroDiscord = serde_json::from_value(serde_json::json!({
            "clientId": "1", "smallImageKey": "logo", "smallImageText": "CraftGame.net",
            "waitingText": "general waiting", "joinedText": "general joined"
        }))
        .unwrap();
        let server: ServerDiscord = serde_json::from_value(serde_json::json!({
            "shortId": "Vanilla", "largeImageKey": "logo", "largeImageText": "CraftGame.net",
            "joinedText": "server joined {shortId} {shortId}"
        }))
        .unwrap();
        let texts = ResolvedTexts::resolve(&general, &server, lang);
        assert_eq!(texts.waiting, "general waiting");
        assert_eq!(texts.state, "На сервере Vanilla");
        assert_eq!(texts.loading, "<landing.discord.loading>");
        assert_eq!(texts.joining, "<landing.discord.joining>");
        assert_eq!(texts.joined, "server joined Vanilla {shortId}");
        assert_eq!(texts.for_stage(Stage::Joined), texts.joined);
    }

    #[test]
    fn presence_serialises_into_an_activity() {
        let p = Presence {
            details: "d".into(),
            state: "s".into(),
            large_image_key: Some("logo".into()),
            large_image_text: None,
            small_image_key: None,
            small_image_text: None,
            start_timestamp: 5,
        };
        let json = serde_json::to_value(p.activity()).unwrap();
        assert_eq!(json["details"], "d");
        assert_eq!(json["state"], "s");
        assert_eq!(json["assets"]["large_image"], "logo");
        assert_eq!(json["timestamps"]["start"], 5);
    }
}
