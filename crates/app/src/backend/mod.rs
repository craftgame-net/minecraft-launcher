//! The real [`Backend`]: Shell and core behind the UI's action/event API.
//!
//! One worker task on the tokio runtime handles [`Msg`]s in order, so a
//! `SaveSettings` is always applied before the `SelectServer` that follows
//! it. Slow work (launch, Java probes, pings, updates) runs in tasks of its
//! own and reports through the event sink.
//!
//! ```text
//! dialogs.rs   dialog texts
//! launch.rs    orchestrator events and outcomes -> UI events
//! modrinth.rs  Modrinth search, install, update and mod overview
//! settings.rs  config <-> SettingsState, startup sync
//! ```

mod dialogs;
mod launch;
mod modrinth;
mod settings;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use cgnml_core::auth::{AccountCheck, AuthManager};
use cgnml_core::config::{Config, SharedConfig};
use cgnml_core::discord::{DiscordRpc, Stage};
use cgnml_core::distribution::{Distribution, DistributionApi, Server};
use cgnml_core::orchestrator::{
    self, CancelToken, DefaultEnv, LaunchEvent, LaunchRequest, Orchestrator,
};
use cgnml_core::{deeplink, lang, paths, server_status, updater};
use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use crate::shell::Shell;
use crate::ui::backend::{Backend, EventSink, UiAction, UiEvent};
use crate::ui::model::*;
use crate::ui::strings;

const TARGET: &str = "Backend";
/// Server list ping protocol of the 1.8 client.
const PING_PROTOCOL: i32 = 47;
/// Pause between account checks while the auth server is unreachable.
const OFFLINE_RETRY: Duration = Duration::from_secs(30);
const STATUS_INTERVAL: Duration = Duration::from_secs(300);
const UPDATE_INTERVAL: Duration = Duration::from_secs(1800);

enum Msg {
    Connect,
    Action(UiAction),
    DeepLink(String),
}

#[derive(Default)]
struct State {
    /// Background picked per list owner (`""` for the global list), once per run.
    bg_picks: std::collections::HashMap<String, cgnml_core::background::BackgroundEntry>,
    /// Background file the UI shows now.
    bg_current: Option<PathBuf>,
    /// Set while a launch runs.
    launch: Option<CancelToken>,
    /// Java major of the last "no Java" outcome, for the follow-up dialogs.
    java_major: u32,
    /// Downloaded update installer.
    installer: Option<PathBuf>,
    /// Players of the selected account, from the last token refresh.
    profiles: Vec<cgnml_core::auth::Profile>,
    /// A player switch runs.
    switching: bool,
    /// The retry loop of an offline account check runs.
    offline_retry: bool,
    /// An install, update or uninstall of a Modrinth mod runs.
    modrinth_busy: bool,
    /// The running Modrinth search, aborted by the next one.
    search: Option<tokio::task::AbortHandle>,
    /// The remote policy blocks this version: launching is refused.
    gate: Option<cgnml_core::policy::Gate>,
}

struct Inner {
    config: SharedConfig,
    distribution: Arc<DistributionApi>,
    runtime: Handle,
    tx: UnboundedSender<Msg>,
    sink: Mutex<Option<EventSink>>,
    deep_links: Mutex<Option<UnboundedReceiver<String>>>,
    state: Mutex<State>,
    discord: Arc<Mutex<Option<DiscordRpc>>>,
    status_wake: Notify,
    update_wake: Notify,
    /// Cuts the pause between offline account checks short.
    account_wake: Notify,
}

/// [`Backend`] over the shell. Create once, before the window opens.
pub struct AppBackend {
    inner: Arc<Inner>,
}

impl AppBackend {
    pub fn new(shell: &Shell) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let inner = Arc::new(Inner {
            config: shell.config.clone(),
            distribution: shell.distribution.clone(),
            runtime: shell.runtime.clone(),
            tx,
            sink: Mutex::new(None),
            deep_links: Mutex::new(shell.take_deep_links()),
            state: Mutex::new(State::default()),
            discord: Arc::new(Mutex::new(None)),
            status_wake: Notify::new(),
            update_wake: Notify::new(),
            account_wake: Notify::new(),
        });
        shell.runtime.spawn(inner.clone().run(rx));
        Self { inner }
    }
}

impl Backend for AppBackend {
    fn connect(&self, sink: EventSink) {
        *lock(&self.inner.sink) = Some(sink);
        let _ = self.inner.tx.send(Msg::Connect);
    }

    fn dispatch(&self, action: UiAction) {
        let _ = self.inner.tx.send(Msg::Action(action));
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Player ids come with or without dashes.
fn normalize_id(id: &str) -> String {
    id.replace('-', "").to_lowercase()
}

/// First view after startup (`showMainUI`).
fn start_view(logged_in: bool) -> View {
    if logged_in {
        View::Landing
    } else {
        View::LoginOptions
    }
}

fn server_infos(distribution: &Distribution) -> Vec<ServerInfo> {
    distribution
        .servers
        .iter()
        .map(|s| ServerInfo {
            id: s.id.clone(),
            name: s.name.clone(),
            description: s.description.clone(),
            icon_url: s.icon.clone(),
            minecraft_version: s.minecraft_version.clone(),
            version: s.version.clone(),
            main_server: s.main_server,
        })
        .collect()
}

fn status_of(
    result: Result<server_status::ServerStatus, server_status::StatusError>,
) -> ServerStatus {
    match result {
        Ok(status) => match status.players {
            Some(p) => ServerStatus::Online {
                online: p.online.clamp(0, i64::from(u32::MAX)) as u32,
                max: p.max.clamp(0, i64::from(u32::MAX)) as u32,
            },
            // No player counts: offline.
            None => ServerStatus::Offline,
        },
        Err(_) => ServerStatus::Offline,
    }
}

impl Inner {
    fn emit(&self, event: UiEvent) {
        let sink = lock(&self.sink).clone();
        if let Some(sink) = sink {
            sink(event);
        }
    }

    fn config(&self) -> MutexGuard<'_, Config> {
        lock(&self.config)
    }

    fn save_config(&self, config: &Config) {
        if let Err(e) = config.save() {
            tracing::error!(target: TARGET, "Failed to save the configuration: {e}");
        }
    }

    fn selected_server(&self) -> Option<String> {
        self.config().selected_server()
    }

    fn user_name(&self) -> Option<String> {
        self.user().map(|a| a.display_name)
    }

    /// The selected account as the landing screen shows it.
    fn user(&self) -> Option<AccountInfo> {
        let config = self.config();
        let key = config.selected_account_key()?;
        let a = config.auth_account(&key)?;
        Some(AccountInfo {
            uuid: if a.uuid.is_empty() { key } else { a.uuid },
            display_name: a.display_name,
            user_login: a.user_login,
        })
    }

    async fn selected_server_in(&self) -> Option<(Arc<Distribution>, String)> {
        let dist = self.distribution.current().await?;
        let id = self.selected_server()?;
        dist.server_by_id(&id)?;
        Some((dist, id))
    }

    /// Handles messages in order until the backend is dropped.
    async fn run(self: Arc<Self>, mut rx: UnboundedReceiver<Msg>) {
        while let Some(msg) = rx.recv().await {
            match msg {
                Msg::Connect => self.startup().await,
                Msg::Action(action) => self.action(action).await,
                Msg::DeepLink(url) => {
                    self.login_from_link(&url, true);
                }
            }
        }
    }

    /// Hands the UI the background of `selected`: its own list when it has
    /// one, else the global list. The pick is made once per run and list.
    /// With `wait` the call holds for a cached file (at most 2 s) so it is
    /// there before the splash ends; a slow download is delivered later.
    async fn emit_background(
        self: &Arc<Self>,
        dist: &Distribution,
        selected: Option<&str>,
        wait: bool,
    ) {
        use cgnml_core::background;
        let list = selected.map_or(&dist.backgrounds[..], |id| dist.backgrounds_for(id));
        let owner = selected
            .and_then(|id| dist.server_by_id(id))
            .filter(|s| !s.backgrounds.is_empty())
            .map_or(String::new(), |s| s.id.clone());
        let entry = {
            let mut state = lock(&self.state);
            match state.bg_picks.get(&owner).filter(|e| list.contains(e)) {
                Some(e) => Some(e.clone()),
                None => {
                    let picked = background::pick(list, background::random_seed()).cloned();
                    if let Some(e) = &picked {
                        state.bg_picks.insert(owner, e.clone());
                    }
                    picked
                }
            }
        };
        // Files of every list stay cached, only the active one is fetched.
        let all = dist.all_backgrounds();
        let dir = self.config().launcher_directory().to_path_buf();
        let mut job = self.runtime.spawn(async move {
            match entry {
                Some(e) => background::ensure(&dir, &e, &all).await,
                None => background::offline_fallback(&dir),
            }
        });
        let first = if wait {
            tokio::time::timeout(Duration::from_secs(2), &mut job).await
        } else {
            Ok((&mut job).await)
        };
        match first {
            Ok(done) => self.set_background(done.ok().flatten()),
            Err(_) => {
                let this = self.clone();
                self.runtime.spawn(async move {
                    if let Ok(path) = job.await {
                        this.set_background(path);
                    }
                });
            }
        }
    }

    /// Emits the background unless the UI already shows that file.
    fn set_background(&self, path: Option<PathBuf>) {
        {
            let mut state = lock(&self.state);
            if state.bg_current == path || path.is_none() && state.bg_current.is_some() {
                return;
            }
            state.bg_current.clone_from(&path);
        }
        self.emit(UiEvent::Background(path));
    }

    // ----- startup -----

    async fn startup(self: &Arc<Self>) {
        tracing::info!(target: TARGET, "Starting");
        // The version gate comes first, before the distribution is used.
        if self.check_gate().await {
            self.runtime.spawn(self.clone().update_loop());
            return;
        }
        let dist = match self.distribution.get_distribution().await {
            Ok(d) => d,
            Err(e) => {
                tracing::error!(target: TARGET, "No distribution index: {e}");
                self.emit(UiEvent::ShowDialog(dialogs::fatal_startup()));
                return;
            }
        };
        tracing::info!(target: TARGET, "Distribution loaded");
        let selected = {
            let mut config = self.config();
            let selected = settings::sync_with_distribution(&mut config, &dist);
            self.save_config(&config);
            selected
        };

        // A link from the command line is already queued.
        let rx = lock(&self.deep_links).take();
        let mut rx = rx;
        if let Some(rx) = rx.as_mut() {
            while let Ok(url) = rx.try_recv() {
                self.login_from_link(&url, false);
            }
        }

        let selected_id = selected.clone();
        self.emit(UiEvent::SetServers {
            servers: server_infos(&dist),
            selected,
        });
        let user = self.user();
        self.emit(UiEvent::SetUser(user.clone()));
        self.emit_background(&dist, selected_id.as_deref(), true)
            .await;
        self.emit(UiEvent::Ready(start_view(user.is_some())));

        if let Some(mut rx) = rx {
            let tx = self.tx.clone();
            self.runtime.spawn(async move {
                while let Some(url) = rx.recv().await {
                    if tx.send(Msg::DeepLink(url)).is_err() {
                        break;
                    }
                }
            });
        }
        self.runtime.spawn(self.clone().status_loop());
        self.runtime.spawn(self.clone().update_loop());
        if user.is_some() {
            self.spawn_validate_account();
        }
    }

    /// Reads the version policy (fail-open). When this version is blocked,
    /// remembers it, shows the gate dialog and returns true.
    async fn check_gate(&self) -> bool {
        let dir = self.config().launcher_directory().to_path_buf();
        let gate = cgnml_core::policy::check(&dir).await;
        let blocked = gate.is_some();
        if let Some(g) = &gate {
            tracing::warn!(target: TARGET, "This launcher version is blocked by the policy: {:?}", g.reason);
            self.emit(UiEvent::ShowDialog(dialogs::version_gate(g)));
        }
        lock(&self.state).gate = gate;
        blocked
    }

    /// Update flow of the gate dialog: install a downloaded update, else
    /// download one, else open the download page.
    fn gate_update(self: &Arc<Self>) {
        let this = self.clone();
        self.runtime.spawn(async move {
            if lock(&this.state).installer.is_some() {
                return this.install_update();
            }
            let allow_prerelease = this.config().allow_prerelease();
            if let Ok(Some(update)) = updater::check(cgnml_core::VERSION, allow_prerelease).await {
                let dir = std::env::temp_dir().join("cgnml-update");
                if let Ok(path) = updater::download(&update, &dir, |_, _| {}).await {
                    lock(&this.state).installer = Some(path);
                    return this.install_update();
                }
            }
            let url = lock(&this.state)
                .gate
                .as_ref()
                .and_then(|g| g.url.clone())
                .unwrap_or_else(|| cgnml_core::endpoints::RELEASES.to_owned());
            if let Err(e) = open::that_detached(&url) {
                tracing::warn!(target: TARGET, "Cannot open {url}: {e}");
            }
        });
    }

    /// Validates the selected account. A refused token asks to log in
    /// again. Without a connection the account stays: the launcher shows the
    /// offline mark and checks again until the server answers.
    async fn validate_account(self: Arc<Self>) {
        while let Some(name) = self.user_name() {
            match AuthManager::new(self.config.clone()).check_account().await {
                AccountCheck::Valid(profiles) => {
                    lock(&self.state).profiles = profiles;
                    self.emit(UiEvent::SetOffline(false));
                    if let Some(fresh) = self.user() {
                        // The refresh may bring a new player name.
                        self.emit(UiEvent::SetUser(Some(fresh)));
                    }
                    break;
                }
                AccountCheck::Rejected => {
                    self.emit(UiEvent::SetOffline(false));
                    self.emit(UiEvent::ShowDialog(dialogs::account_validation_failed(
                        &name,
                    )));
                    break;
                }
                AccountCheck::Offline => {
                    tracing::info!(target: TARGET, "The auth server is unreachable, staying offline");
                    self.emit(UiEvent::SetOffline(true));
                    tokio::select! {
                        () = tokio::time::sleep(OFFLINE_RETRY) => {}
                        () = self.account_wake.notified() => {}
                    }
                }
            }
        }
        lock(&self.state).offline_retry = false;
    }

    /// Starts the account check unless one already runs.
    fn spawn_validate_account(self: &Arc<Self>) {
        if std::mem::replace(&mut lock(&self.state).offline_retry, true) {
            return;
        }
        self.runtime.spawn(self.clone().validate_account());
    }

    /// The players of the selected account for the picker.
    fn profile_infos(&self) -> Vec<ProfileInfo> {
        let current = self.user().map(|a| normalize_id(&a.uuid));
        lock(&self.state)
            .profiles
            .iter()
            .map(|p| ProfileInfo {
                id: p.id.clone(),
                name: p.name.clone(),
                selected: current.as_deref() == Some(normalize_id(&p.id).as_str()),
            })
            .collect()
    }

    /// Plays as another player of the account: the website returns a link
    /// with fresh tokens, which replaces the stored account.
    async fn switch_profile(self: Arc<Self>, profile: String) {
        use cgnml_core::profile::{self, SwitchError};
        if std::mem::replace(&mut lock(&self.state).switching, true) {
            return;
        }
        let result = async {
            let (key, access_token, client_token) = {
                let config = self.config();
                let key = config
                    .selected_account_key()
                    .ok_or(SwitchError::SignInAgain)?;
                let account = config.auth_account(&key).ok_or(SwitchError::SignInAgain)?;
                let client_token = config.client_token().ok_or(SwitchError::SignInAgain)?;
                (key, account.access_token, client_token)
            };
            let link = profile::switch(&access_token, &client_token, &profile).await?;
            AuthManager::new(self.config.clone())
                .replace_account(&key, &link)
                .map_err(|e| {
                    tracing::error!(target: TARGET, "Failed to save the account: {e}");
                    SwitchError::Unavailable
                })
        }
        .await;
        lock(&self.state).switching = false;
        match result {
            Ok(account) => {
                tracing::info!(target: TARGET, "Switched to {}", account.display_name);
                self.emit(UiEvent::SetUser(self.user()));
                self.clone().send_settings().await;
            }
            Err(SwitchError::SignInAgain) => {
                let name = self.user_name().unwrap_or_default();
                self.emit(UiEvent::ShowDialog(dialogs::account_validation_failed(
                    &name,
                )));
            }
            Err(e) => {
                let text = if e == SwitchError::NotFound {
                    strings::PROFILE_NOT_FOUND
                } else {
                    strings::PROFILE_SITE_UNAVAILABLE
                };
                self.emit(UiEvent::ShowDialog(dialogs::message(
                    strings::PROFILE_SWITCH_FAILED.to_owned(),
                    text.to_owned(),
                )));
            }
        }
    }

    // ----- login -----

    /// Stores the account of a `cgnml://` link. The link holds a token and
    /// is never logged.
    fn login_from_link(&self, url: &str, notify: bool) -> bool {
        let link = match deeplink::parse(url) {
            Ok(link) => link,
            Err(e) => {
                tracing::warn!(target: TARGET, "Ignoring a deep link: {e}");
                return false;
            }
        };
        match AuthManager::new(self.config.clone()).add_from_deep_link(&link) {
            Ok(account) => {
                tracing::info!(target: TARGET, "Logged in as {}", account.display_name);
                if notify {
                    self.emit(UiEvent::SetUser(Some(AccountInfo {
                        uuid: account.uuid,
                        display_name: account.display_name,
                        user_login: account.user_login,
                    })));
                    self.emit(UiEvent::SetView(View::Landing));
                }
                true
            }
            Err(e) => {
                tracing::error!(target: TARGET, "Failed to save the account: {e}");
                false
            }
        }
    }

    fn logout(&self, uuid: &str) {
        let removed = {
            let config = self.config();
            config
                .auth_accounts()
                .into_iter()
                .find(|(key, a)| key == uuid || a.uuid == uuid)
                .map(|(key, _)| key)
        };
        if let Some(key) = removed
            && let Err(e) = AuthManager::new(self.config.clone()).remove_account(&key)
        {
            tracing::error!(target: TARGET, "Failed to remove the account: {e}");
        }
        self.emit(UiEvent::SetUser(self.user()));
        self.emit(UiEvent::SetView(View::LoginOptions));
    }

    // ----- actions -----

    async fn action(self: &Arc<Self>, action: UiAction) {
        match action {
            UiAction::LoginWithWebsite => {
                tracing::info!(target: TARGET, "Waiting for the login deep link");
            }
            UiAction::Launch => self.start_launch(false),
            UiAction::OpenSettings => {
                self.runtime.spawn(self.clone().send_settings());
            }
            UiAction::SaveSettings(state) => self.save_settings(&state).await,
            UiAction::SelectServer(id) => self.select_server(&id).await,
            UiAction::Dialog { kind, button } => self.dialog(kind, button),
            UiAction::ValidateJava(path) => {
                let this = self.clone();
                self.runtime.spawn(async move {
                    let supported = this.supported_java().await;
                    let path = path.to_string_lossy().into_owned();
                    let info = settings::probe_java(&path, &supported).await;
                    this.emit(UiEvent::JavaExecInfo { path, info });
                });
            }
            UiAction::OpenShaderpacksFolder => {
                if let Some(dir) = self.shaderpack_dir() {
                    match std::fs::create_dir_all(&dir) {
                        Ok(()) => open_folder(&dir),
                        Err(e) => {
                            tracing::error!(target: TARGET, "Cannot create {}: {e}", dir.display())
                        }
                    }
                }
            }
            UiAction::ImportShaderpacks(files) => {
                if let Some(inst) = self.instance_dir() {
                    match cgnml_core::mods::shaderpacks::add_shaderpacks(&files, &inst) {
                        Ok(skipped) if !skipped.is_empty() => tracing::warn!(
                            target: TARGET,
                            "{} shaderpack(s) already exist and were skipped",
                            skipped.len()
                        ),
                        Ok(_) => {}
                        Err(e) => {
                            tracing::error!(target: TARGET, "Failed to import shaderpacks: {e}")
                        }
                    }
                    self.emit(UiEvent::SetShaderpacks(settings::shaderpack_state(&inst)));
                }
            }
            UiAction::Logout(uuid) => self.logout(&uuid),
            UiAction::CheckConnection => self.account_wake.notify_one(),
            UiAction::SwitchProfile(profile) => {
                self.runtime.spawn(self.clone().switch_profile(profile));
            }
            UiAction::InstallUpdate => self.install_update_action(),
            UiAction::RetryUpdate => {
                if lock(&self.state).installer.is_some() {
                    self.install_update_action();
                } else {
                    self.update_wake.notify_one();
                }
            }
            UiAction::ModrinthSearch { query, seq } => self.modrinth_search(query, seq),
            UiAction::ModrinthInstall(id) => self.modrinth_install(id),
            UiAction::ModrinthUpdate(id) => self.modrinth_update(id),
            UiAction::ModrinthUninstall(id) => self.modrinth_uninstall(id),
            UiAction::OpenLogFolder => {
                let dir = paths::logs_dir();
                let _ = std::fs::create_dir_all(&dir);
                open_folder(&dir);
            }
        }
    }

    fn instance_dir(&self) -> Option<PathBuf> {
        let config = self.config();
        let id = config.selected_server()?;
        Some(settings::instance_dir(&config, &id))
    }

    fn shaderpack_dir(&self) -> Option<PathBuf> {
        Some(
            self.instance_dir()?
                .join(cgnml_core::mods::shaderpacks::SHADER_DIR),
        )
    }

    /// Version range of the selected server's Java.
    async fn supported_java(&self) -> String {
        match self.selected_server_in().await {
            Some((dist, id)) => dist
                .server_by_id(&id)
                .map(|s| s.effective_java_options.supported.clone())
                .unwrap_or_default(),
            None => String::new(),
        }
    }

    // ----- settings -----

    async fn send_settings(self: Arc<Self>) {
        let Some((dist, id)) = self.selected_server_in().await else {
            return;
        };
        let memory = settings::Memory::read();
        let inst = settings::instance_dir(&self.config(), &id);
        let shaders = settings::shaderpack_state(&inst);
        let mut state = settings::build(&self.config(), &dist, &id, memory, shaders);
        state.profiles = self.profile_infos();
        let executable = state.java.executable.clone();
        self.emit(UiEvent::SettingsLoaded(Box::new(state)));
        self.runtime.spawn(self.clone().modrinth_refresh());
        if !executable.is_empty() {
            let supported = self.supported_java().await;
            let info = settings::probe_java(&executable, &supported).await;
            self.emit(UiEvent::JavaExecInfo {
                path: executable,
                info,
            });
        }
    }

    async fn save_settings(&self, state: &SettingsState) {
        let Some((_, id)) = self.selected_server_in().await else {
            return;
        };
        let inst = {
            let mut config = self.config();
            settings::apply(&mut config, &id, state);
            self.save_config(&config);
            settings::instance_dir(&config, &id)
        };
        if let Err(e) = settings::save_shaderpack(&inst, state.shaders.selected.as_deref()) {
            tracing::error!(target: TARGET, "Failed to save the shaderpack choice: {e}");
        }
    }

    async fn select_server(self: &Arc<Self>, id: &str) {
        let Some(dist) = self.distribution.current().await else {
            return;
        };
        if dist.server_by_id(id).is_none() {
            tracing::warn!(target: TARGET, "Unknown server {id}");
            return;
        }
        {
            let mut config = self.config();
            config.set_selected_server(Some(id));
            self.save_config(&config);
        }
        self.emit(UiEvent::SetServers {
            servers: server_infos(&dist),
            selected: Some(id.to_owned()),
        });
        self.emit(UiEvent::SetServerStatus(ServerStatus::Unknown));
        self.status_wake.notify_one();
        let this = self.clone();
        let id = id.to_owned();
        self.runtime.spawn(async move {
            this.emit_background(&dist, Some(&id), false).await;
        });
        self.runtime.spawn(self.clone().send_settings());
    }

    // ----- dialogs -----

    fn dialog(self: &Arc<Self>, kind: DialogKind, button: DialogButton) {
        use DialogButton::{Acknowledge, Dismiss};
        match (kind, button) {
            (DialogKind::NoJava, Acknowledge) => self.start_launch(true),
            (DialogKind::NoJava, Dismiss) => {
                let major = lock(&self.state).java_major;
                self.emit(UiEvent::ShowDialog(dialogs::java_required(major)));
            }
            (DialogKind::JavaRequired, Dismiss) => self.start_launch(false),
            (DialogKind::AccountValidationFailed, Acknowledge) => {
                self.emit(UiEvent::SetView(View::LoginOptions));
            }
            (DialogKind::AccountValidationFailed, Dismiss) => {
                let first = self.config().auth_accounts().into_iter().next();
                if let Some((key, _)) = first {
                    self.config().set_selected_account(&key);
                    self.emit(UiEvent::SetUser(self.user()));
                    self.spawn_validate_account();
                }
            }
            (DialogKind::VersionGate, Acknowledge) => self.gate_update(),
            _ => {}
        }
    }

    // ----- launch -----

    fn start_launch(self: &Arc<Self>, install_java: bool) {
        if lock(&self.state).gate.is_some() {
            return;
        }
        let Some(server_id) = self.selected_server() else {
            return;
        };
        let cancel = {
            let mut state = lock(&self.state);
            if state.launch.is_some() {
                return;
            }
            let cancel = CancelToken::new();
            state.launch = Some(cancel.clone());
            cancel
        };
        self.emit(UiEvent::SetLaunch(LaunchState::Busy {
            percent: 0,
            text: orchestrator::Phase::PleaseWait.text(),
        }));

        let request = LaunchRequest::new(server_id.clone()).with_install_java(install_java);
        let (events_tx, mut events_rx) = orchestrator::channel();
        let env = DefaultEnv::new(self.config.clone(), self.distribution.clone());
        let gate_check = self.clone();
        self.runtime.spawn(async move {
            // Re-read the policy right before the distribution refresh.
            if gate_check.check_gate().await {
                gate_check.emit(UiEvent::SetLaunch(LaunchState::Idle));
                return;
            }
            Orchestrator::new(env)
                .run(&request, &events_tx, &cancel)
                .await;
        });

        let this = self.clone();
        self.runtime.spawn(async move {
            let mut view = launch::LaunchView::default();
            while let Some(event) = events_rx.recv().await {
                this.on_launch_event(&server_id, &mut view, event).await;
            }
            lock(&this.state).launch = None;
            this.shutdown_discord();
        });
    }

    async fn on_launch_event(
        &self,
        server_id: &str,
        view: &mut launch::LaunchView,
        event: LaunchEvent,
    ) {
        for ui in view.map(&event) {
            self.emit(ui);
        }
        match event {
            LaunchEvent::Spawned { .. } => self.init_discord(server_id).await,
            LaunchEvent::GameStage(stage) => self.set_discord_stage(stage),
            LaunchEvent::GameOutput { stream, line } => {
                tracing::info!(target: "Minecraft", "{stream:?}: {line}");
            }
            LaunchEvent::Finished(outcome) => {
                if let orchestrator::LaunchOutcome::NeedsJava(req) = &outcome {
                    lock(&self.state).java_major = req.major;
                }
                let account = self.user_name().unwrap_or_default();
                for ui in launch::outcome_events(&outcome, &account) {
                    self.emit(ui);
                }
                self.shutdown_discord();
            }
            _ => {}
        }
    }

    // ----- Discord -----

    async fn init_discord(&self, server_id: &str) {
        let Some(dist) = self.distribution.current().await else {
            return;
        };
        let general = dist.discord.clone();
        let server = dist.server_by_id(server_id).and_then(|s| s.discord.clone());
        let (Some(general), Some(server)) = (general, server) else {
            return;
        };
        let slot = self.discord.clone();
        let _ = self
            .runtime
            .spawn_blocking(move || {
                let rpc = DiscordRpc::init(&general, &server, |k| lang::query_js(k, &[]), None);
                *lock(&slot) = rpc;
            })
            .await;
    }

    fn set_discord_stage(&self, stage: Stage) {
        let slot = self.discord.clone();
        self.runtime.spawn_blocking(move || {
            if let Some(rpc) = lock(&slot).as_mut() {
                rpc.set_stage(stage);
            }
        });
    }

    fn shutdown_discord(&self) {
        let slot = self.discord.clone();
        self.runtime.spawn_blocking(move || {
            let rpc = lock(&slot).take();
            if let Some(rpc) = rpc {
                tracing::info!(target: TARGET, "Shutting down Discord Rich Presence");
                rpc.shutdown();
            }
        });
    }

    // ----- server status -----

    async fn ping_selected(&self) -> Option<(String, ServerStatus)> {
        let (dist, id) = self.selected_server_in().await?;
        let server: &Server = dist.server_by_id(&id)?;
        let result =
            server_status::get_server_status(PING_PROTOCOL, &server.hostname, server.port).await;
        if let Err(e) = &result {
            tracing::warn!(target: TARGET, "Unable to refresh server status, assuming offline: {e}");
        }
        Some((id, status_of(result)))
    }

    async fn status_loop(self: Arc<Self>) {
        loop {
            if let Some((id, status)) = self.ping_selected().await
                // The user may have switched servers during the ping.
                && self.selected_server().as_deref() == Some(id.as_str())
            {
                self.emit(UiEvent::SetServerStatus(status));
            }
            tokio::select! {
                () = tokio::time::sleep(STATUS_INTERVAL) => {}
                () = self.status_wake.notified() => {}
            }
        }
    }

    // ----- updates -----

    async fn update_loop(self: Arc<Self>) {
        // Dev builds would query GitHub on every run.
        if cfg!(debug_assertions) && std::env::var_os("CGNML_UPDATE_CHECK").is_none() {
            return;
        }
        loop {
            let allow_prerelease = self.config().allow_prerelease();
            match updater::check(cgnml_core::VERSION, allow_prerelease).await {
                Ok(Some(update)) => {
                    tracing::info!(target: TARGET, "Update {} is available", update.version);
                    let dir = std::env::temp_dir().join("cgnml-update");
                    let version = update.version.clone();
                    self.emit(UiEvent::SetUpdate(UpdateState::Downloading {
                        version: version.clone(),
                        percent: 0,
                    }));
                    let mut last = 0u8;
                    let progress = |done: u64, total: Option<u64>| {
                        let Some(total) = total.filter(|t| *t > 0) else {
                            return;
                        };
                        let percent = (done.saturating_mul(100) / total).min(100) as u8;
                        if percent != last {
                            last = percent;
                            self.emit(UiEvent::SetUpdate(UpdateState::Downloading {
                                version: version.clone(),
                                percent,
                            }));
                        }
                    };
                    match updater::download(&update, &dir, progress).await {
                        Ok(path) => {
                            lock(&self.state).installer = Some(path);
                            self.emit(UiEvent::SetUpdate(UpdateState::Ready {
                                version: update.version,
                                prerelease: update.prerelease,
                            }));
                            return;
                        }
                        Err(e) => {
                            tracing::warn!(target: TARGET, "Update download failed: {e}");
                            self.emit(UiEvent::SetUpdate(UpdateState::Failed));
                        }
                    }
                }
                Ok(None) => tracing::info!(target: TARGET, "No update available"),
                Err(e) => tracing::warn!(target: TARGET, "Update check failed: {e}"),
            }
            tokio::select! {
                () = tokio::time::sleep(UPDATE_INTERVAL) => {}
                () = self.update_wake.notified() => {}
            }
        }
    }

    /// "Установить" of the update notice: a failure shows in the notice.
    fn install_update_action(&self) {
        self.emit(UiEvent::SetUpdate(UpdateState::Installing));
        if self.start_installer().is_err() {
            self.emit(UiEvent::SetUpdate(UpdateState::Failed));
        }
    }

    /// Starts the silent installer and quits, so it can replace the app.
    fn install_update(&self) {
        if let Err(e) = self.start_installer() {
            self.emit(UiEvent::ShowDialog(dialogs::message(
                lang::query_js("landing.launch.failureTitle", &[]),
                e.to_string(),
            )));
        }
    }

    /// Starts the downloaded installer and quits the process when it
    /// started; returns only on failure (or when nothing was downloaded).
    fn start_installer(&self) -> Result<(), updater::UpdateError> {
        let Some(installer) = lock(&self.state).installer.clone() else {
            return Ok(());
        };
        match updater::install(&installer) {
            Ok(()) => {
                tracing::info!(target: TARGET, "Installer started, quitting");
                std::process::exit(0);
            }
            Err(e) => {
                tracing::error!(target: TARGET, "Failed to start the installer: {e}");
                Err(e)
            }
        }
    }
}

fn open_folder(dir: &std::path::Path) {
    if let Err(e) = open::that_detached(dir) {
        tracing::warn!(target: TARGET, "Cannot open {}: {e}", dir.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_view_follows_the_account() {
        assert_eq!(start_view(true), View::Landing);
        assert_eq!(start_view(false), View::LoginOptions);
    }

    #[test]
    fn status_mapping() {
        let ok = server_status::ServerStatus::from_json(
            serde_json::json!({"players": {"online": 3, "max": 20}}),
            0,
        );
        assert_eq!(
            status_of(Ok(ok)),
            ServerStatus::Online { online: 3, max: 20 }
        );
        let no_players = server_status::ServerStatus::from_json(serde_json::json!({}), 0);
        assert_eq!(status_of(Ok(no_players)), ServerStatus::Offline);
        assert_eq!(
            status_of(Err(server_status::StatusError::Closed)),
            ServerStatus::Offline
        );
    }
}
