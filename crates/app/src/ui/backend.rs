//! Boundary between the UI and the rest of the launcher.
//!
//! The UI never calls core directly. It sends [`UiAction`]s through
//! [`Backend::dispatch`] and receives [`UiEvent`]s through the [`EventSink`]
//! handed to [`Backend::connect`]. The Shell/orchestrator implements
//! [`Backend`]; [`crate::ui::mock::MockBackend`] is a demo implementation.
//!
//! Rules:
//! - The UI opens external URLs itself (website login, links); the backend
//!   must not open them again.
//! - The UI owns native file dialogs, window minimise/close and view fades.
//! - The backend owns config, auth, launch and all long-running work.

use std::path::PathBuf;
use std::sync::Arc;

use super::model::*;

/// Thread-safe sink for events. The UI forwards them to the GPUI thread.
pub type EventSink = Arc<dyn Fn(UiEvent) + Send + Sync>;

/// User intent, UI to backend.
#[derive(Debug, Clone, PartialEq)]
pub enum UiAction {
    /// "Авторизация" pressed. The UI already switched to the waiting view and
    /// opened `endpoints::WEBSITE_AUTH`.
    LoginWithWebsite,
    /// Play pressed.
    Launch,
    /// Gear pressed. The UI already shows the settings view; answer with
    /// [`UiEvent::SettingsLoaded`] holding fresh values.
    OpenSettings,
    /// "Сохранить" pressed. The UI returns to the landing view by itself.
    SaveSettings(Box<SettingsState>),
    /// Server chosen in the server select overlay. When settings were open the
    /// UI sent [`UiAction::SaveSettings`] just before.
    SelectServer(String),
    /// Button of a generic dialog. The UI closes the overlay first; the
    /// backend may answer with a new [`UiEvent::ShowDialog`].
    Dialog {
        kind: DialogKind,
        button: DialogButton,
    },
    /// A Java executable was picked in the native dialog. Answer with
    /// [`UiEvent::JavaExecInfo`].
    ValidateJava(PathBuf),
    /// Shaderpack "+" pressed: create and open `<instance>/shaderpacks`.
    OpenShaderpacksFolder,
    /// Files dropped on the shaderpack "+" button.
    ImportShaderpacks(Vec<PathBuf>),
    /// "Выйти" pressed (after the last-account warning when it applies).
    /// Answer with [`UiEvent::SetView`] (the original always showed login).
    Logout(String),
    /// A player picked on the account card (player id). Answer with
    /// [`UiEvent::SetUser`] and [`UiEvent::SettingsLoaded`], or a dialog.
    SwitchProfile(String),
    /// Refresh button of the offline notice: check the account at once
    /// instead of waiting for the next retry.
    CheckConnection,
    /// Replacement for the DevTools link: open the log folder.
    /// No UI entry point at the moment; the backend handler stays.
    #[allow(dead_code)]
    OpenLogFolder,
    /// Search Modrinth for the selected server's game version and loader.
    /// The UI debounces; `seq` grows with every request and the answer
    /// carries it back. The backend drops the search still running.
    ModrinthSearch { query: String, seq: u64 },
    /// Install a project with its required dependencies.
    ModrinthInstall(String),
    /// "Установить" of the update notice: start the downloaded installer.
    InstallUpdate,
    /// "Повторить" of the update notice after a failure.
    RetryUpdate,
    /// Update a managed mod to the best compatible version.
    ModrinthUpdate(String),
    /// Uninstall a managed mod (the UI already warned about dependents).
    ModrinthUninstall(String),
}

/// State changes, backend to UI. Safe to send from any thread.
#[derive(Debug, Clone, PartialEq)]
pub enum UiEvent {
    /// Startup finished: fade out the splash and fade in `view`.
    Ready(View),
    /// Switch view with the standard fade (deep link arrived, logout, ...).
    SetView(View),
    /// User name on the landing screen; `None` shows "no account".
    SetUser(Option<AccountInfo>),
    /// The auth server cannot be reached: the account stays, the landing
    /// screen says so.
    SetOffline(bool),
    /// Server list and the configured server.
    SetServers {
        servers: Vec<ServerInfo>,
        selected: Option<String>,
    },
    SetServerStatus(ServerStatus),
    /// Verified local background image, chosen once per run. `None` keeps
    /// the plain dark background.
    Background(Option<PathBuf>),
    /// Launch progress (landing bottom area).
    SetLaunch(LaunchState),
    /// All settings values, after `OpenSettings` or a server change.
    SettingsLoaded(Box<SettingsState>),
    /// Select a settings tab (the UI keeps the tab across visits itself).
    SetSettingsTab(SettingsTab),
    /// Result of [`UiAction::ValidateJava`].
    JavaExecInfo {
        path: String,
        info: JavaExecInfo,
    },
    SetShaderpacks(ShaderpackState),
    SetUpdate(UpdateState),
    /// Target, managed mods and ignored jars of the selected server. Sent
    /// when settings open, the server changes and after every change on disk.
    ModrinthOverview {
        target: Option<ModrinthTarget>,
        installed: Vec<ManagedModEntry>,
        ignored: Vec<IgnoredJar>,
    },
    /// Answer to [`UiAction::ModrinthSearch`].
    ModrinthResults {
        seq: u64,
        hits: Vec<ModrinthHit>,
    },
    /// A search failed (offline, rate limit). Text is ready to show.
    ModrinthSearchFailed {
        seq: u64,
        message: String,
    },
    /// Install progress; `None` when it ended.
    ModrinthProgress(Option<ModrinthProgress>),
    /// Failure of an install, update or uninstall; `None` clears it.
    ModrinthError(Option<String>),
    ShowDialog(DialogSpec),
    /// Open the server select overlay.
    ShowServerSelect,
    #[allow(dead_code)] // no backend flow closes an overlay by itself yet
    CloseOverlay,
}

/// Implemented by the Shell/orchestrator adapter.
pub trait Backend {
    /// Called once when the window exists. The backend keeps the sink and
    /// pushes the initial state (servers, user, ...) and finally
    /// [`UiEvent::Ready`].
    fn connect(&self, sink: EventSink);

    /// Handle a user action. Must not block: start work and answer with events.
    fn dispatch(&self, action: UiAction);
}
