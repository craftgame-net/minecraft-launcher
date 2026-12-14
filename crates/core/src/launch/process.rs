//! Spawning the game and reading its output.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::mpsc;

use super::LaunchPlan;
use super::args::redact_launch_arguments;
use crate::discord::Stage;

/// The progress area stays at least this long after spawn.
pub const MIN_LINGER: Duration = Duration::from_millis(5000);

/// Output and exit of the game process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameEvent {
    Stdout(String),
    Stderr(String),
    /// The process ended; `None` if it was killed by a signal.
    Exited(Option<i32>),
}

/// A running game. The process is not killed when this is dropped.
#[derive(Debug)]
pub struct GameProcess {
    pub pid: Option<u32>,
    pub events: mpsc::UnboundedReceiver<GameEvent>,
}

/// Failure to start the game.
#[derive(Debug, thiserror::Error)]
pub enum SpawnError {
    #[error("no Java executable is configured")]
    NoExecutable,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Writes mod lists, extracts natives and starts the game.
///
/// stdout and stderr are read line by line. When the game exits, the temp
/// natives directory is deleted. The game is put into its own process
/// group so it outlives the launcher and ignores the launcher's Ctrl+C.
pub async fn spawn(plan: LaunchPlan) -> Result<GameProcess, SpawnError> {
    let exe = plan.executable.clone().ok_or(SpawnError::NoExecutable)?;
    tracing::info!(
        "Launch Arguments: {:?}",
        redact_launch_arguments(&plan.args)
    );
    let prepared = plan.clone();
    tokio::task::spawn_blocking(move || prepared.prepare_files())
        .await
        .map_err(std::io::Error::other)??;

    let mut cmd = tokio::process::Command::new(&exe);
    cmd.args(&plan.args)
        .current_dir(&plan.game_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(false);
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    cmd.creation_flags(0x0000_0200); // CREATE_NEW_PROCESS_GROUP
    let mut child = cmd.spawn()?;

    let (tx, rx) = mpsc::unbounded_channel();
    let stdout = child
        .stdout
        .take()
        .map(|s| tokio::spawn(forward_lines(s, tx.clone(), GameEvent::Stdout)));
    let stderr = child
        .stderr
        .take()
        .map(|s| tokio::spawn(forward_lines(s, tx.clone(), GameEvent::Stderr)));
    let pid = child.id();
    let native_dir = plan.native_dir.clone();
    tokio::spawn(async move {
        let status = child.wait().await;
        for task in [stdout, stderr].into_iter().flatten() {
            let _ = task.await;
        }
        let code = status.ok().and_then(|s| s.code());
        tracing::info!("Exited with code {code:?}");
        remove_natives(native_dir).await;
        let _ = tx.send(GameEvent::Exited(code));
    });
    Ok(GameProcess { pid, events: rx })
}

async fn forward_lines<R: AsyncRead + Unpin>(
    stream: R,
    tx: mpsc::UnboundedSender<GameEvent>,
    wrap: fn(String) -> GameEvent,
) {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let line = String::from_utf8_lossy(&buf).trim_end().to_owned();
                let _ = tx.send(wrap(line));
            }
        }
    }
}

async fn remove_natives(dir: PathBuf) {
    match tokio::fs::remove_dir_all(&dir).await {
        Ok(()) => tracing::info!("Temp dir deleted successfully."),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!("Error while deleting temp dir {}: {e}", dir.display()),
    }
}

static GAME_LAUNCH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\[.+\]: (?:MinecraftForge .+ Initialized|ModLauncher .+ starting: .+|Loading Minecraft .+ with Fabric Loader .+)$",
    )
    .unwrap()
});
static SOUND_ENGINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[.+\]: Sound engine started").unwrap());
const LAUNCHWRAPPER_MISSING: &str =
    "Could not find or load main class net.minecraft.launchwrapper.Launch";

/// Whether a stdout line says the game finished loading.
pub fn is_game_launch_line(line: &str) -> bool {
    GAME_LAUNCH.is_match(line.trim())
}

/// Reaction to a line of game output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEvent {
    /// The game finished loading: hide the progress area (after
    /// [`MIN_LINGER`]) and show the `loading` presence.
    Loaded,
    /// New Discord presence stage.
    Stage(Stage),
    /// stderr says launchwrapper is missing
    /// (`landing.dlAsync.launchWrapperNotDownloaded`).
    LaunchWrapperMissing,
}

/// The launch flow's output listeners.
///
/// Lines are matched one by one, so a chunk with several lines still
/// matches. The display name is escaped in the join regex.
pub struct OutputWatcher {
    joined: Regex,
    loaded: bool,
}

impl OutputWatcher {
    pub fn new(display_name: &str) -> Self {
        let pattern = format!(
            r"\[.+\]: \[CHAT\] {} joined the game",
            regex::escape(display_name)
        );
        Self {
            joined: Regex::new(&pattern).expect("escaped pattern"),
            loaded: false,
        }
    }

    /// Whether the launch line was seen.
    pub fn loaded(&self) -> bool {
        self.loaded
    }

    pub fn on_event(&mut self, event: &GameEvent) -> Option<WatchEvent> {
        match event {
            GameEvent::Stdout(line) => self.on_stdout(line),
            GameEvent::Stderr(line) => self.on_stderr(line),
            GameEvent::Exited(_) => None,
        }
    }

    pub fn on_stdout(&mut self, line: &str) -> Option<WatchEvent> {
        let line = line.trim();
        if !self.loaded {
            if is_game_launch_line(line) {
                self.loaded = true;
                return Some(WatchEvent::Loaded);
            }
            return None;
        }
        if self.joined.is_match(line) {
            Some(WatchEvent::Stage(Stage::Joined))
        } else if SOUND_ENGINE.is_match(line) {
            Some(WatchEvent::Stage(Stage::Joining))
        } else {
            None
        }
    }

    /// stderr is only watched until the game has loaded.
    pub fn on_stderr(&mut self, line: &str) -> Option<WatchEvent> {
        (!self.loaded && line.contains(LAUNCHWRAPPER_MISSING))
            .then_some(WatchEvent::LaunchWrapperMissing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_launch_lines_of_all_loaders() {
        assert!(is_game_launch_line(
            "[12:00:00] [main/INFO]: MinecraftForge v14.23.5.2847 Initialized"
        ));
        assert!(is_game_launch_line(
            "[12:00:00] [main/INFO] [cpw.mods.modlauncher.Launcher/MODLAUNCHER]: ModLauncher 10.0.9+10.0.9+main.dcd20f30 starting: java version 17.0.8 by Eclipse Adoptium"
        ));
        assert!(is_game_launch_line(
            "  [12:00:00] [main/INFO]: Loading Minecraft 26.3 with Fabric Loader 0.20.1  "
        ));
        assert!(!is_game_launch_line(
            "[12:00:00] [main/INFO]: Setting user: Steve"
        ));
    }

    #[test]
    fn watcher_reacts_per_line_and_escapes_the_name() {
        let mut w = OutputWatcher::new("a.b");
        assert_eq!(w.on_stdout("[x]: Sound engine started"), None);
        assert_eq!(
            w.on_stderr(
                "Error: Could not find or load main class net.minecraft.launchwrapper.Launch"
            ),
            Some(WatchEvent::LaunchWrapperMissing)
        );
        let event = GameEvent::Stdout("[12:00] [main/INFO]: MinecraftForge v1 Initialized".into());
        assert_eq!(w.on_event(&event), Some(WatchEvent::Loaded));
        assert!(w.loaded());
        assert_eq!(w.on_stderr(LAUNCHWRAPPER_MISSING), None);
        assert_eq!(
            w.on_stdout("[12:01] [Render thread/INFO]: Sound engine started"),
            Some(WatchEvent::Stage(Stage::Joining))
        );
        assert_eq!(
            w.on_stdout("[12:02] [Render thread/INFO]: [CHAT] aXb joined the game"),
            None
        );
        assert_eq!(
            w.on_stdout("[12:02] [Render thread/INFO]: [CHAT] a.b joined the game"),
            Some(WatchEvent::Stage(Stage::Joined))
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn spawns_and_streams_lines() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("java");
        std::fs::write(
            &exe,
            "#!/bin/sh\nprintf 'one\\r\\ntwo\\n' ; echo err >&2 ; exit 3\n",
        )
        .unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let native_dir = tmp.path().join("natives");
        let plan = LaunchPlan {
            executable: Some(exe),
            args: vec!["--accessToken".into(), "secret".into()],
            game_dir: tmp.path().join("game"),
            native_dir: native_dir.clone(),
            files: vec![(tmp.path().join("game/forgeMods.list"), "g:a:1".into())],
            natives: Vec::new(),
        };
        let mut game = spawn(plan).await.unwrap();
        let mut events = Vec::new();
        while let Some(e) = game.events.recv().await {
            events.push(e);
        }
        assert_eq!(events.last(), Some(&GameEvent::Exited(Some(3))));
        assert!(events.contains(&GameEvent::Stdout("one".into())));
        assert!(events.contains(&GameEvent::Stdout("two".into())));
        assert!(events.contains(&GameEvent::Stderr("err".into())));
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("game/forgeMods.list")).unwrap(),
            "g:a:1"
        );
        assert!(!native_dir.exists());
    }
}
