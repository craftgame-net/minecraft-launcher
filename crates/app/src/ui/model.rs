//! View-model: plain state the screens render from. No GPUI types, no I/O.
//!
//! The UI owns one [`AppModel`]. The backend changes it only through
//! [`crate::ui::backend::UiEvent`]; the UI changes it through user input and
//! reports intent with [`crate::ui::backend::UiAction`].

/// Exactly one is visible inside the main area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    LoginOptions,
    Waiting,
    Landing,
    Settings,
}

/// Startup phase: the splash is shown until the backend says it is ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Splash,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Account,
    Minecraft,
    Mods,
    Java,
    Launcher,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 5] = [
        SettingsTab::Account,
        SettingsTab::Minecraft,
        SettingsTab::Mods,
        SettingsTab::Java,
        SettingsTab::Launcher,
    ];
}

/// Result of the last server ping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ServerStatus {
    #[default]
    Unknown,
    Online {
        online: u32,
        max: u32,
    },
    Offline,
}

/// The launch area of the landing screen.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum LaunchState {
    #[default]
    Idle,
    /// The game process is running; launching again is blocked.
    Running,
    Busy {
        /// 0..=100.
        percent: u8,
        /// Status line under the percentage (may be long, ellipsised).
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ServerInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub icon_url: Option<String>,
    pub minecraft_version: String,
    pub version: String,
    pub main_server: bool,
}

/// A player of the signed-in user; the account plays as the selected one.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileInfo {
    pub id: String,
    pub name: String,
    pub selected: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AccountInfo {
    pub uuid: String,
    pub display_name: String,
    /// Website login of the user; empty when unknown.
    pub user_login: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ModEntry {
    /// Versionless maven id, stable key for the toggle.
    pub id: String,
    pub name: String,
    pub version: String,
    pub enabled: bool,
    pub required: bool,
    pub children: Vec<ModEntry>,
    /// Modrinth project id when the module came from a Modrinth source.
    pub project_id: Option<String>,
    /// Project logo (Modrinth modules only).
    pub icon_url: Option<String>,
    /// Added by the resolver as a dependency of another mod.
    pub dependency: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ShaderpackState {
    /// File names without the `OFF` entry.
    pub options: Vec<String>,
    /// `None` means off.
    pub selected: Option<String>,
}

/// State of the Java executable line.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum JavaExecInfo {
    #[default]
    None,
    Valid {
        version: String,
        vendor: String,
    },
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct JavaState {
    /// GiB, steps of 0.5.
    pub min_ram: f32,
    pub max_ram: f32,
    pub range_min: f32,
    pub range_max: f32,
    pub total_gb: f32,
    pub available_gb: f32,
    pub executable: String,
    pub exec_info: JavaExecInfo,
    pub jvm_options: String,
    /// Java major version required by the selected server.
    pub major: u32,
    /// `bin/java` or `bin\javaw.exe`.
    pub path_suffix: String,
    /// Documentation URL for JVM options.
    pub options_url: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct GameState {
    pub width: String,
    pub height: String,
    pub fullscreen: bool,
    pub auto_connect: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct LauncherSettings {
    pub app_version: String,
    pub prerelease: bool,
    pub data_dir: String,
}

/// Everything the settings view shows and edits. Sent back whole on "Save".
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SettingsState {
    pub accounts: Vec<AccountInfo>,
    /// Players of the selected account; the picker shows with two or more.
    pub profiles: Vec<ProfileInfo>,
    pub game: GameState,
    pub required_mods: Vec<ModEntry>,
    pub optional_mods: Vec<ModEntry>,
    pub shaders: ShaderpackState,
    pub java: JavaState,
    pub launcher: LauncherSettings,
}

/// Game version and loader mods are searched for (derived from the server).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModrinthTarget {
    pub game_version: String,
    /// Modrinth loader id: `forge`, `neoforge`, `fabric`, `quilt`.
    pub loader: String,
}

impl ModrinthTarget {
    /// `1.20.1 · Forge`.
    pub fn label(&self) -> String {
        let mut loader = self.loader.clone();
        if let Some(first) = loader.get(..1) {
            loader = first.to_uppercase() + &loader[1..];
        }
        format!("{} · {loader}", self.game_version)
    }
}

/// A search result.
#[derive(Debug, Clone, PartialEq)]
pub struct ModrinthHit {
    pub project_id: String,
    pub title: String,
    pub author: String,
    pub downloads: u64,
    pub description: String,
    /// Project logo on the Modrinth CDN.
    pub icon_url: Option<String>,
}

/// A launcher-managed mod.
#[derive(Debug, Clone, PartialEq)]
pub struct ManagedModEntry {
    pub project_id: String,
    pub title: String,
    pub version: String,
    pub enabled: bool,
    /// Installed only because another mod needs it.
    pub dependency: bool,
    /// Required by the server: cannot be changed or removed.
    pub server: bool,
    /// The file changed after the install: the game will not load it.
    pub modified: bool,
    /// Version number of the available update.
    pub update: Option<String>,
    /// Titles of the managed mods that require this one.
    pub dependents: Vec<String>,
    /// Project logo on the Modrinth CDN.
    pub icon_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IgnoredReason {
    Unknown,
    Modified,
}

/// A jar the game will not load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoredJar {
    pub file: String,
    pub reason: IgnoredReason,
}

/// Install or update in progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModrinthProgress {
    pub label: String,
    /// 0..=100.
    pub percent: u8,
}

/// State of the Modrinth section of the Mods tab.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ModrinthState {
    /// `None`: the selected server has no known loader, search is off.
    pub target: Option<ModrinthTarget>,
    pub hits: Vec<ModrinthHit>,
    /// A search is scheduled or running.
    pub searching: bool,
    pub installed: Vec<ManagedModEntry>,
    pub ignored: Vec<IgnoredJar>,
    pub progress: Option<ModrinthProgress>,
    /// Last failure, shown in the section.
    pub error: Option<String>,
}

/// `1234` -> `1,2 тыс.`, `2500000` -> `2,5 млн`.
pub fn format_downloads(n: u64) -> String {
    fn one(value: f64) -> String {
        let text = format!("{value:.1}");
        text.trim_end_matches(".0").replace('.', ",")
    }
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{} тыс.", one(n as f64 / 1_000.0)),
        1_000_000..=999_999_999 => format!("{} млн", one(n as f64 / 1_000_000.0)),
        _ => format!("{} млрд", one(n as f64 / 1_000_000_000.0)),
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct LandingState {
    /// `None` shows the "no account" text.
    pub user_name: Option<String>,
    /// Account uuid of `user_name`, the key of its skin.
    pub user_uuid: Option<String>,
    /// The account could not be checked for lack of a connection.
    pub offline: bool,
    pub servers: Vec<ServerInfo>,
    pub selected_server: Option<String>,
    pub status: ServerStatus,
    pub launch: LaunchState,
}

impl LandingState {
    pub fn selected(&self) -> Option<&ServerInfo> {
        let id = self.selected_server.as_deref()?;
        self.servers.iter().find(|s| s.id == id)
    }
}

/// Self-updater state shown as a notice above the launch card.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum UpdateState {
    #[default]
    None,
    /// The installer is being downloaded.
    Downloading { version: String, percent: u8 },
    /// Downloaded and ready to install.
    Ready { version: String, prerelease: bool },
    /// The installer is starting; the launcher quits right after.
    Installing,
    /// Download or install failed; "Повторить" tries again.
    Failed,
}

/// Identifies a dialog so the backend can map a button press to behaviour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogKind {
    /// Distribution index missing at startup. Acknowledge closes the app.
    FatalStartup,
    /// Selected account failed validation. Ack: go to login. Dismiss: pick first account.
    AccountValidationFailed,
    /// Logging out of the only account. Ack: log out `uuid`.
    LogoutLastAccount { uuid: String },
    /// No Java found. Ack: install Java. Dismiss: install manually.
    NoJava,
    /// Manual Java install hint. Ack: close. Dismiss: rescan.
    JavaRequired,
    /// Plain message with one "OK" button.
    Message,
    /// This launcher version is blocked by the remote policy. Not
    /// dismissible: Ack updates (or opens the download page), Dismiss quits.
    VersionGate,
}

/// A generic dialog. Texts may contain `<br>`, `<strong>`, `<em>`, `<a href>`.
#[derive(Debug, Clone, PartialEq)]
pub struct DialogSpec {
    pub kind: DialogKind,
    pub title: String,
    pub description: String,
    pub acknowledge: String,
    /// `None` hides the dismiss button (and Escape acts as acknowledge).
    pub dismiss: Option<String>,
    /// The fatal error dialog draws no dim layer.
    pub dim: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Overlay {
    Dialog(DialogSpec),
    ServerSelect {
        /// Row currently highlighted (not yet confirmed).
        highlighted: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogButton {
    Acknowledge,
    Dismiss,
}

/// The whole renderable state.
#[derive(Debug, Clone, PartialEq)]
pub struct AppModel {
    pub phase: Phase,
    pub view: View,
    pub overlay: Option<Overlay>,
    pub landing: LandingState,
    pub settings: SettingsState,
    pub settings_tab: SettingsTab,
    pub update: UpdateState,
    pub modrinth: ModrinthState,
}

impl Default for AppModel {
    fn default() -> Self {
        Self {
            phase: Phase::Splash,
            view: View::Landing,
            overlay: None,
            landing: LandingState::default(),
            settings: SettingsState::default(),
            settings_tab: SettingsTab::default(),
            update: UpdateState::None,
            modrinth: ModrinthState::default(),
        }
    }
}

/// Parses a game window dimension: an integer >= 0.
pub fn parse_dimension(text: &str) -> Option<u32> {
    let text = text.trim();
    if text.is_empty() || !text.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloads_format() {
        assert_eq!(format_downloads(0), "0");
        assert_eq!(format_downloads(999), "999");
        assert_eq!(format_downloads(1_000), "1 тыс.");
        assert_eq!(format_downloads(1_234), "1,2 тыс.");
        assert_eq!(format_downloads(2_500_000), "2,5 млн");
        assert_eq!(format_downloads(3_000_000_000), "3 млрд");
    }

    #[test]
    fn target_label() {
        let t = ModrinthTarget {
            game_version: "1.20.1".into(),
            loader: "neoforge".into(),
        };
        assert_eq!(t.label(), "1.20.1 · Neoforge");
    }

    #[test]
    fn dimension_parsing() {
        assert_eq!(parse_dimension("854"), Some(854));
        assert_eq!(parse_dimension("0"), Some(0));
        assert_eq!(parse_dimension(""), None);
        assert_eq!(parse_dimension("-1"), None);
        assert_eq!(parse_dimension("1.5"), None);
        assert_eq!(parse_dimension("1e3"), None);
    }
}
