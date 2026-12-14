//! Launch state machine.
//!
//! [`Orchestrator::run`] drives one launch:
//!
//! ```text
//! refresh distribution -> account check -> Java scan (or install)
//!   -> validate files -> download (only if invalid) -> version JSONs
//!   -> session revalidation -> spawn -> watch the game
//! ```
//!
//! It reports through a tokio channel of [`LaunchEvent`] and returns a
//! [`LaunchOutcome`]; the same outcome is the last event
//! ([`LaunchEvent::Finished`]). It has no UI dependency: the UI maps
//! phases, progress and failures to widgets.
//!
//! Mods: right before the spawn the mods folder is filtered
//! ([`LaunchEnv::guard_mods`]): files that are not launcher-managed and not
//! on Modrinth are moved out of the game's reach and reported with
//! [`LaunchEvent::ModsIgnored`]; they come back when the game exits
//! ([`LaunchEnv::restore_mods`]). See `modrinth::guard_mods` for the policy.
//!
//! Flow notes (the Java scan comes first, so a missing Java is reported
//! before gigabytes are downloaded):
//! - A missing Java does not open a dialog. The run ends with
//!   [`LaunchOutcome::NeedsJava`]; the UI asks the user and, on "install",
//!   runs again with [`LaunchRequest::install_java`] set.
//! - Version JSON failures end the run with a failure.
//! - Cancel stops the run at the next await. After the spawn it only stops
//!   watching: the game is not killed.

mod env;
#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{Notify, mpsc};
use tokio::time::Instant;

pub use env::{DefaultEnv, LaunchEnv, ProgressFn, RepairError, RepairFn, RepairStage, SpawnedGame};

use crate::discord::Stage;
use crate::distribution::{
    EffectiveJavaOptions, JdkDistribution, MODRINTH_ERROR, MODRINTH_OFFLINE_ERROR,
    MODRINTH_PIN_ERROR,
};
use crate::download::RepairEvent;
use crate::lang;
use crate::launch::{GameEvent, MIN_LINGER, OutputWatcher, WatchEvent};
use crate::modrinth::IgnoredMod;

/// Receiving end of the event channel.
pub type EventReceiver = mpsc::UnboundedReceiver<LaunchEvent>;
/// Sending end of the event channel.
pub type EventSender = mpsc::UnboundedSender<LaunchEvent>;

/// Creates the event channel for [`Orchestrator::run`].
pub fn channel() -> (EventSender, EventReceiver) {
    mpsc::unbounded_channel()
}

/// Cancels a run. Cheap to clone; all clones share the state.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    inner: Arc<CancelInner>,
}

#[derive(Debug, Default)]
struct CancelInner {
    cancelled: AtomicBool,
    notify: Notify,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.inner.cancelled.store(true, Ordering::SeqCst);
        self.inner.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    /// Completes once [`Self::cancel`] was called.
    pub async fn cancelled(&self) {
        loop {
            let notified = self.inner.notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

/// Status line / stage of the launch area. [`Self::lang_key`] is the text
/// to show (resolve it with [`lang::query_js`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    LoadingServerInfo,
    PleaseWait,
    SystemScan,
    InstallingJava,
    Validating,
    Downloading,
    Preparing,
    LaunchingGame,
    /// Game started (`doneEnjoyServer`).
    Running,
}

impl Phase {
    /// Lang key for [`lang::query_js`].
    pub fn lang_key(self) -> &'static str {
        match self {
            Phase::LoadingServerInfo => "landing.dlAsync.loadingServerInfo",
            Phase::PleaseWait => "landing.dlAsync.pleaseWait",
            Phase::SystemScan => "landing.systemScan.checking",
            Phase::InstallingJava => "landing.systemScan.javaDownloadPrepare",
            Phase::Validating => "landing.dlAsync.validatingFileIntegrity",
            Phase::Downloading => "landing.dlAsync.downloadingFiles",
            Phase::Preparing => "landing.dlAsync.preparingToLaunch",
            Phase::LaunchingGame => "landing.dlAsync.launchingGame",
            Phase::Running => "landing.dlAsync.doneEnjoyServer",
        }
    }

    /// The text in the current language.
    pub fn text(self) -> String {
        lang::query_js(self.lang_key(), &[])
    }
}

/// Description of a failure: a lang key, or text that came from an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailureText {
    /// Lang key for [`lang::query_js`].
    Key(&'static str),
    /// Displayable error text (already user-facing).
    Text(String),
}

/// An error overlay: title and description (`showLaunchFailure`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchFailure {
    /// Lang key for [`lang::query_js`].
    pub title_key: &'static str,
    pub desc: FailureText,
}

const KEY_LAUNCH_TITLE: &str = "landing.dlAsync.errorDuringLaunchTitle";
const KEY_SEE_CONSOLE: &str = "landing.dlAsync.seeConsoleForDetails";

impl LaunchFailure {
    fn key(title: &'static str, desc: &'static str) -> Self {
        Self {
            title_key: title,
            desc: FailureText::Key(desc),
        }
    }

    /// Displayable text if the error has one, else "see console".
    fn displayable(title: &'static str, text: Option<String>) -> Self {
        Self {
            title_key: title,
            desc: text.map_or(FailureText::Key(KEY_SEE_CONSOLE), FailureText::Text),
        }
    }

    pub fn title(&self) -> String {
        lang::query_js(self.title_key, &[])
    }

    pub fn description(&self) -> String {
        match &self.desc {
            FailureText::Key(key) => lang::query_js(key, &[]),
            FailureText::Text(text) => text.clone(),
        }
    }
}

/// The overlay for a failed distribution refresh. A Modrinth failure gets its
/// own text, anything else the generic "unable to load" one.
fn distribution_failure(error: &str) -> LaunchFailure {
    let desc = if error.starts_with(MODRINTH_OFFLINE_ERROR) {
        "landing.dlAsync.modsOffline"
    } else if error.starts_with(MODRINTH_PIN_ERROR) {
        "landing.dlAsync.modsPinMismatch"
    } else if error.starts_with(MODRINTH_ERROR) {
        "landing.dlAsync.modsUnresolved"
    } else {
        return LaunchFailure::key(
            "landing.dlAsync.fatalError",
            "landing.dlAsync.unableToLoadDistributionIndex",
        );
    };
    LaunchFailure::key(KEY_LAUNCH_TITLE, desc)
}

/// Which stream a game output line came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputStream {
    Stdout,
    Stderr,
}

/// What the launch needs before it can go on (no compatible Java).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JavaRequirement {
    /// Major version to install (`suggestedMajor`).
    pub major: u32,
    /// Semver range that was searched.
    pub supported: String,
    pub distribution: JdkDistribution,
}

impl From<&EffectiveJavaOptions> for JavaRequirement {
    fn from(o: &EffectiveJavaOptions) -> Self {
        Self {
            major: o.suggested_major,
            supported: o.supported.clone(),
            distribution: o.distribution,
        }
    }
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchOutcome {
    /// The game ran and exited (`None`: killed by a signal).
    GameExited {
        code: Option<i32>,
    },
    Cancelled,
    /// Show the failure overlay.
    Failed(LaunchFailure),
    /// No compatible Java. Offer to install it
    /// (`landing.systemScan.noCompatibleJava`, `installJavaMessage {major}`),
    /// then run again with `install_java: true`.
    NeedsJava(JavaRequirement),
    /// The session could not be refreshed: show the "session expired" overlay.
    SessionExpired,
    /// No account is selected.
    NoAccount,
}

/// Progress and state, in the order they happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchEvent {
    /// Status text changed.
    Phase(Phase),
    /// Percent (0..=100) of `Validating`, `Downloading` or `InstallingJava`.
    Progress { phase: Phase, percent: u8 },
    /// Validation finished; this many files will be downloaded (0: none).
    FilesInvalid { count: usize },
    /// The Java executable that will be used.
    JavaSelected { executable: String },
    /// Mod files that will not be loaded this run: not launcher-managed and
    /// unknown to Modrinth (or Modrinth was unreachable and they were not
    /// verified before), or launcher-managed but modified. They are moved
    /// to `<instance>/mods-ignored/` while the game runs and moved back
    /// after. Sent once, before the game starts, only when not empty.
    ModsIgnored { files: Vec<IgnoredMod> },
    /// The game process started.
    Spawned {
        pid: Option<u32>,
        display_name: String,
    },
    /// A line of game output.
    GameOutput { stream: OutputStream, line: String },
    /// The game finished loading (after [`LaunchOptions::min_linger`]):
    /// the launch area can give way to the launch button.
    GameLoaded,
    /// Rich presence stage (`Loading` comes with [`Self::GameLoaded`]).
    GameStage(Stage),
    /// A problem seen while the game runs; the run goes on
    /// (launchwrapper missing).
    GameProblem(LaunchFailure),
    /// Always the last event.
    Finished(LaunchOutcome),
}

/// What to launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchRequest {
    pub server_id: String,
    /// Download a JDK when none fits instead of ending with
    /// [`LaunchOutcome::NeedsJava`].
    pub install_java: bool,
}

impl LaunchRequest {
    pub fn new(server_id: impl Into<String>) -> Self {
        Self {
            server_id: server_id.into(),
            install_java: false,
        }
    }

    pub fn with_install_java(mut self, install: bool) -> Self {
        self.install_java = install;
        self
    }
}

/// Tunables.
#[derive(Debug, Clone)]
pub struct LaunchOptions {
    /// Least time between spawn and [`LaunchEvent::GameLoaded`].
    pub min_linger: Duration,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        Self {
            min_linger: MIN_LINGER,
        }
    }
}

/// The launch state machine over an environment.
pub struct Orchestrator<E> {
    env: E,
    options: LaunchOptions,
}

/// How far the mods guard got in a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModsState {
    Untouched,
    /// Files may have been moved out of the mods folder.
    Guarded,
    /// The game process exists.
    GameStarted,
}

fn mods_state(m: &Mutex<ModsState>) -> ModsState {
    *m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Internal early exit.
enum Stop {
    Cancelled,
    End(LaunchOutcome),
}

impl<E: LaunchEnv> Orchestrator<E> {
    pub fn new(env: E) -> Self {
        Self::with_options(env, LaunchOptions::default())
    }

    pub fn with_options(env: E, options: LaunchOptions) -> Self {
        Self { env, options }
    }

    /// Runs one launch to its end: until the game exits, the run is
    /// cancelled or a step fails. Events go to `events`; the outcome is also
    /// the last event.
    pub async fn run(
        &self,
        request: &LaunchRequest,
        events: &EventSender,
        cancel: &CancelToken,
    ) -> LaunchOutcome {
        let mods = Mutex::new(ModsState::Untouched);
        let outcome = match self.run_steps(request, events, cancel, &mods).await {
            Ok(outcome) => outcome,
            Err(Stop::Cancelled) => LaunchOutcome::Cancelled,
            Err(Stop::End(outcome)) => outcome,
        };
        // Put the files back unless the game may still be running (a cancel
        // after the spawn only stops watching; the next run restores them).
        let game_may_run = mods_state(&mods) == ModsState::GameStarted
            && !matches!(outcome, LaunchOutcome::GameExited { .. });
        if mods_state(&mods) != ModsState::Untouched && !game_may_run {
            self.env.restore_mods(&request.server_id).await;
        }
        tracing::info!("Launch ended: {outcome:?}");
        let _ = events.send(LaunchEvent::Finished(outcome.clone()));
        outcome
    }

    async fn run_steps(
        &self,
        request: &LaunchRequest,
        events: &EventSender,
        cancel: &CancelToken,
        mods: &Mutex<ModsState>,
    ) -> Result<LaunchOutcome, Stop> {
        let send = |event: LaunchEvent| {
            let _ = events.send(event);
        };
        let fail = |failure: LaunchFailure| Stop::End(LaunchOutcome::Failed(failure));
        let server_id = request.server_id.as_str();

        // 1. Distribution.
        send(LaunchEvent::Phase(Phase::LoadingServerInfo));
        let distribution = match guard(cancel, self.env.refresh_distribution()).await? {
            Ok(d) => d,
            Err(e) => {
                tracing::error!("Unable to refresh the distribution index: {e}");
                return Err(fail(distribution_failure(&e)));
            }
        };
        let Some(server) = distribution.server_by_id(server_id) else {
            tracing::error!("Invalid server id {server_id}");
            return Err(fail(LaunchFailure::key(KEY_LAUNCH_TITLE, KEY_SEE_CONSOLE)));
        };

        // 2. Account.
        if !self.env.has_account() {
            tracing::error!("You must be logged into an account.");
            return Err(Stop::End(LaunchOutcome::NoAccount));
        }

        // 3. Java.
        send(LaunchEvent::Phase(Phase::SystemScan));
        let java_options = &server.effective_java_options;
        tracing::info!(
            "Scanning for Java {} (range {}, distribution {:?})",
            java_options.suggested_major,
            java_options.supported,
            java_options.distribution
        );
        let configured = self.env.java_executable(server_id);
        let mut executable = guard(
            cancel,
            self.env.find_java(configured.as_deref(), java_options),
        )
        .await?;
        if executable.is_none() {
            if !request.install_java {
                return Err(Stop::End(LaunchOutcome::NeedsJava(java_options.into())));
            }
            send(LaunchEvent::Phase(Phase::InstallingJava));
            let progress = |percent: u8| {
                send(LaunchEvent::Progress {
                    phase: Phase::InstallingJava,
                    percent,
                })
            };
            match guard(cancel, self.env.install_java(java_options, &progress)).await? {
                Ok(path) => executable = Some(path),
                Err(e) => {
                    tracing::error!("Java download failed: {e}");
                    return Err(fail(LaunchFailure::key(
                        "landing.systemScan.javaDownloadFailureTitle",
                        "landing.systemScan.javaDownloadFailureText",
                    )));
                }
            }
        }
        let executable = executable
            .expect("set above")
            .to_string_lossy()
            .into_owned();
        if configured.as_deref() != Some(executable.as_str()) {
            self.env.set_java_executable(server_id, &executable);
        }
        send(LaunchEvent::JavaSelected { executable });

        // 4. Validate and download.
        send(LaunchEvent::Phase(Phase::PleaseWait));
        send(LaunchEvent::Phase(Phase::Validating));
        let on_repair = |event: RepairEvent| match event {
            RepairEvent::ValidateProgress { percent } => send(LaunchEvent::Progress {
                phase: Phase::Validating,
                percent,
            }),
            RepairEvent::ValidateComplete { invalid_count } => {
                send(LaunchEvent::Progress {
                    phase: Phase::Validating,
                    percent: 100,
                });
                send(LaunchEvent::FilesInvalid {
                    count: invalid_count,
                });
                if invalid_count > 0 {
                    send(LaunchEvent::Phase(Phase::Downloading));
                    send(LaunchEvent::Progress {
                        phase: Phase::Downloading,
                        percent: 0,
                    });
                }
            }
            RepairEvent::DownloadProgress { percent, .. } => send(LaunchEvent::Progress {
                phase: Phase::Downloading,
                percent,
            }),
            RepairEvent::DownloadComplete => send(LaunchEvent::Progress {
                phase: Phase::Downloading,
                percent: 100,
            }),
        };
        if let Err(e) = guard(
            cancel,
            self.env.repair(distribution.clone(), server_id, &on_repair),
        )
        .await?
        {
            tracing::error!("File repair failed ({:?}): {}", e.stage, e.source);
            let title = match e.stage {
                RepairStage::Validate => "landing.dlAsync.errorDuringFileVerificationTitle",
                RepairStage::Download => "landing.dlAsync.errorDuringFileDownloadTitle",
            };
            return Err(fail(LaunchFailure::displayable(
                title,
                e.source.displayable(),
            )));
        }

        // 5. Version JSONs.
        send(LaunchEvent::Phase(Phase::Preparing));
        let (vanilla, mod_loader) =
            match guard(cancel, self.env.load_versions(&distribution, server_id)).await? {
                Ok(pair) => pair,
                Err(e) => {
                    tracing::error!("Unable to load the version JSONs: {e}");
                    return Err(fail(LaunchFailure::displayable(
                        KEY_LAUNCH_TITLE,
                        e.displayable(),
                    )));
                }
            };

        // 6. Session.
        if !guard(cancel, self.env.revalidate_session()).await? {
            tracing::warn!("Session validation failed, the account must log in again.");
            return Err(Stop::End(LaunchOutcome::SessionExpired));
        }

        // 7. Mods the game must not see. Not cancellable: it moves files.
        if cancel.is_cancelled() {
            return Err(Stop::Cancelled);
        }
        *mods.lock().unwrap() = ModsState::Guarded;
        let ignored = match self.env.guard_mods(server_id).await {
            Ok(files) => files,
            Err(e) => {
                tracing::error!("Unable to filter the mods folder: {e}");
                return Err(fail(LaunchFailure::displayable(KEY_LAUNCH_TITLE, Some(e))));
            }
        };
        if !ignored.is_empty() {
            send(LaunchEvent::ModsIgnored { files: ignored });
        }

        // 8. Spawn.
        send(LaunchEvent::Phase(Phase::LaunchingGame));
        let spawned = guard(
            cancel,
            self.env
                .spawn_game(distribution.clone(), server_id, vanilla, mod_loader),
        )
        .await?;
        let SpawnedGame {
            process,
            display_name,
        } = match spawned {
            Ok(game) => game,
            Err(e) => {
                tracing::error!("Error during launch: {e}");
                return Err(fail(LaunchFailure::key(
                    KEY_LAUNCH_TITLE,
                    "landing.dlAsync.checkConsoleForDetails",
                )));
            }
        };
        *mods.lock().unwrap() = ModsState::GameStarted;
        send(LaunchEvent::Phase(Phase::Running));
        send(LaunchEvent::Spawned {
            pid: process.pid,
            display_name: display_name.clone(),
        });

        // 9. Watch the game.
        Ok(self
            .watch_game(process.events, &display_name, events, cancel)
            .await)
    }

    async fn watch_game(
        &self,
        mut game: mpsc::UnboundedReceiver<GameEvent>,
        display_name: &str,
        events: &EventSender,
        cancel: &CancelToken,
    ) -> LaunchOutcome {
        let send = |event: LaunchEvent| {
            let _ = events.send(event);
        };
        let mut watcher = OutputWatcher::new(display_name);
        let linger_until = Instant::now() + self.options.min_linger;
        let mut loaded_pending = false;
        loop {
            tokio::select! {
                () = cancel.cancelled() => return LaunchOutcome::Cancelled,
                () = tokio::time::sleep_until(linger_until), if loaded_pending => {
                    loaded_pending = false;
                    send(LaunchEvent::GameLoaded);
                    send(LaunchEvent::GameStage(Stage::Loading));
                }
                event = game.recv() => {
                    let Some(event) = event else {
                        return LaunchOutcome::GameExited { code: None };
                    };
                    match &event {
                        GameEvent::Exited(code) => {
                            // Do not lose the loaded signal when the game
                            // ends inside the linger time.
                            if loaded_pending {
                                send(LaunchEvent::GameLoaded);
                                send(LaunchEvent::GameStage(Stage::Loading));
                            }
                            return LaunchOutcome::GameExited { code: *code };
                        }
                        GameEvent::Stdout(line) => send(LaunchEvent::GameOutput {
                            stream: OutputStream::Stdout,
                            line: line.clone(),
                        }),
                        GameEvent::Stderr(line) => send(LaunchEvent::GameOutput {
                            stream: OutputStream::Stderr,
                            line: line.clone(),
                        }),
                    }
                    match watcher.on_event(&event) {
                        Some(WatchEvent::Loaded) => loaded_pending = true,
                        Some(WatchEvent::Stage(stage)) => send(LaunchEvent::GameStage(stage)),
                        Some(WatchEvent::LaunchWrapperMissing) => {
                            send(LaunchEvent::GameProblem(LaunchFailure::key(
                                KEY_LAUNCH_TITLE,
                                "landing.dlAsync.launchWrapperNotDownloaded",
                            )));
                        }
                        None => {}
                    }
                }
            }
        }
    }
}

/// Runs `fut` unless the run is cancelled first.
async fn guard<T>(cancel: &CancelToken, fut: impl Future<Output = T>) -> Result<T, Stop> {
    if cancel.is_cancelled() {
        return Err(Stop::Cancelled);
    }
    tokio::select! {
        () = cancel.cancelled() => Err(Stop::Cancelled),
        value = fut => Ok(value),
    }
}
