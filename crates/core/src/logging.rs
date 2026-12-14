//! Logging.
//!
//! [`init`] installs a `tracing` subscriber that writes every event at
//! debug level or above to stdout (with a coloured level) and to
//! `<dataPath>/logs/launcher.log` (plain). Lines look like
//! `[2026-12-13 14:03:07] [info] [ConfigManager]: Successfully Loaded`.
//! The label is the event target: pass `target: "Label"` to set the
//! label; module paths are shortened to their last segment.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::{Context, SubscriberExt};

/// Name of the active log file.
pub const ACTIVE_FILE: &str = "launcher.log";
/// Rotation threshold of the active file.
pub const MAX_BYTES: u64 = 2 * 1024 * 1024;
/// Active file plus archives `launcher.log.1` (newest) to `.4` (oldest).
pub const MAX_FILES: usize = 5;

/// Size-rotated append-only log file. Errors are swallowed.
#[derive(Debug)]
pub struct FileLog {
    dir: PathBuf,
    /// Size of the active file; read lazily on the first write.
    current_size: Option<u64>,
}

impl FileLog {
    pub fn new(dir: impl Into<PathBuf>) -> FileLog {
        FileLog {
            dir: dir.into(),
            current_size: None,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Appends `line` (which should end with `\n`), rotating first when the
    /// file would exceed [`MAX_BYTES`]. A single larger line still goes into
    /// a fresh file.
    pub fn write(&mut self, line: &str) {
        let _ = self.try_write(line);
    }

    fn try_write(&mut self, line: &str) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let active = self.dir.join(ACTIVE_FILE);
        let bytes = line.len() as u64;
        let size = *self
            .current_size
            .get_or_insert_with(|| std::fs::metadata(&active).map_or(0, |m| m.len()));
        if size + bytes > MAX_BYTES {
            self.rotate()?;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&active)?;
        file.write_all(line.as_bytes())?;
        self.current_size = Some(self.current_size.unwrap_or(0) + bytes);
        Ok(())
    }

    fn rotate(&mut self) -> std::io::Result<()> {
        let archive = |i: usize| self.dir.join(format!("{ACTIVE_FILE}.{i}"));
        let _ = std::fs::remove_file(archive(MAX_FILES - 1));
        for i in (1..MAX_FILES - 1).rev() {
            if archive(i).exists() {
                std::fs::rename(archive(i), archive(i + 1))?;
            }
        }
        let active = self.dir.join(ACTIVE_FILE);
        // A missing file just starts a new one.
        if active.exists() {
            std::fs::rename(&active, archive(1))?;
        }
        self.current_size = Some(0);
        Ok(())
    }
}

/// Log level name of a `tracing` level. `TRACE` maps to `silly`.
pub fn level_name(level: Level) -> &'static str {
    match level {
        Level::ERROR => "error",
        Level::WARN => "warn",
        Level::INFO => "info",
        Level::DEBUG => "debug",
        Level::TRACE => "silly",
    }
}

fn level_color(level: Level) -> &'static str {
    match level {
        Level::ERROR => "\x1b[31m",
        Level::WARN => "\x1b[33m",
        Level::INFO => "\x1b[32m",
        Level::DEBUG => "\x1b[34m",
        Level::TRACE => "\x1b[37m",
    }
}

/// Formats one log line with a trailing newline. `color` wraps the level
/// in ANSI codes, as on stdout.
pub fn format_line(time: &str, level: Level, label: &str, message: &str, color: bool) -> String {
    let name = level_name(level);
    if color {
        format!(
            "[{time}] [{}{name}\x1b[39m] [{label}]: {message}\n",
            level_color(level)
        )
    } else {
        format!("[{time}] [{name}] [{label}]: {message}\n")
    }
}

/// Local time as `YYYY-MM-DD HH:MM:SS`.
pub fn timestamp() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Label from an event target: the last `::` segment of a module path.
pub fn label(target: &str) -> &str {
    target.rsplit("::").next().unwrap_or(target)
}

/// Collects the `message` field plus other fields as ` key=value`.
#[derive(Default)]
struct MessageVisitor {
    message: String,
    fields: String,
}

impl Visit for MessageVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message.push_str(value);
        } else {
            let _ = write!(self.fields, " {}={value}", field.name());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.message, "{value:?}");
        } else {
            let _ = write!(self.fields, " {}={value:?}", field.name());
        }
    }
}

/// `tracing` layer writing launcher-format lines to stdout and a [`FileLog`].
pub struct LauncherLayer {
    file: Option<Mutex<FileLog>>,
    stdout: bool,
}

impl LauncherLayer {
    pub fn new(file: Option<FileLog>, stdout: bool) -> LauncherLayer {
        LauncherLayer {
            file: file.map(Mutex::new),
            stdout,
        }
    }
}

impl<S: Subscriber> Layer<S> for LauncherLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let level = *event.metadata().level();
        if level == Level::TRACE {
            return;
        }
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);
        let message = visitor.message + &visitor.fields;
        let time = timestamp();
        let label = label(event.metadata().target());
        if self.stdout {
            let line = format_line(&time, level, label, &message, true);
            let _ = std::io::stdout().lock().write_all(line.as_bytes());
        }
        if let Some(file) = &self.file {
            let line = format_line(&time, level, label, &message, false);
            if let Ok(mut file) = file.lock() {
                file.write(&line);
            }
        }
    }
}

/// Installs the global logger: stdout plus `logs_dir/launcher.log`.
/// Returns an error if a global subscriber is already set.
pub fn init(logs_dir: &Path) -> Result<(), tracing::subscriber::SetGlobalDefaultError> {
    let layer = LauncherLayer::new(Some(FileLog::new(logs_dir)), true);
    let subscriber = tracing_subscriber::registry().with(layer);
    tracing::subscriber::set_global_default(subscriber)
}

/// Installs the logger at the standard location ([`crate::paths::logs_dir`]).
pub fn init_default() -> Result<(), tracing::subscriber::SetGlobalDefaultError> {
    init(&crate::paths::logs_dir())
}

/// Flags whose following argument is a secret.
const SECRET_FLAGS: [&str; 3] = ["--accessToken", "--clientId", "--xuid"];

/// `redactLaunchArguments`: a copy of `args` in which the value after
/// `--accessToken`, `--clientId` and `--xuid` is `***`.
pub fn redact_launch_arguments<S: AsRef<str>>(args: &[S]) -> Vec<String> {
    let mut out: Vec<String> = args.iter().map(|a| a.as_ref().to_owned()).collect();
    for i in 0..out.len().saturating_sub(1) {
        if SECRET_FLAGS.contains(&out[i].as_str()) {
            out[i + 1] = "***".into();
        }
    }
    out
}

/// Replaces every non-empty secret in `text` with `***`.
pub fn redact_secrets(text: &str, secrets: &[&str]) -> String {
    secrets
        .iter()
        .filter(|s| !s.is_empty())
        .fold(text.to_owned(), |acc, s| acc.replace(s, "***"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_lines_to_the_active_log_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("logs");
        let mut log = FileLog::new(&dir);
        log.write("hello\n");
        log.write("world\n");
        assert_eq!(
            std::fs::read_to_string(dir.join(ACTIVE_FILE)).unwrap(),
            "hello\nworld\n"
        );
    }

    #[test]
    fn rotates_and_keeps_at_most_five_files() {
        let tmp = tempfile::tempdir().unwrap();
        let mut log = FileLog::new(tmp.path());
        let line = format!("{}\n", "x".repeat(1023));
        for _ in 0..11_000 {
            log.write(&line);
        }
        let entries: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap())
            .collect();
        assert_eq!(entries.len(), MAX_FILES);
        assert!(tmp.path().join("launcher.log").exists());
        assert!(tmp.path().join("launcher.log.4").exists());
        for e in entries {
            assert!(e.metadata().unwrap().len() <= MAX_BYTES);
        }
    }

    #[test]
    fn size_of_existing_file_counts() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(ACTIVE_FILE), "x".repeat(MAX_BYTES as usize)).unwrap();
        let mut log = FileLog::new(tmp.path());
        log.write("a\n");
        assert_eq!(
            std::fs::read_to_string(tmp.path().join(ACTIVE_FILE)).unwrap(),
            "a\n"
        );
        assert!(tmp.path().join("launcher.log.1").exists());
    }

    #[test]
    fn line_format() {
        let t = "2026-12-13 14:03:07";
        assert_eq!(
            format_line(
                t,
                Level::INFO,
                "ConfigManager",
                "Successfully Loaded",
                false
            ),
            "[2026-12-13 14:03:07] [info] [ConfigManager]: Successfully Loaded\n"
        );
        assert_eq!(
            format_line(t, Level::INFO, "ConfigManager", "Successfully Loaded", true),
            "[2026-12-13 14:03:07] [\x1b[32minfo\x1b[39m] [ConfigManager]: Successfully Loaded\n"
        );
        assert_eq!(timestamp().len(), t.len());
        assert_eq!(label("cgnml_core::config"), "config");
        assert_eq!(label("Mojang"), "Mojang");
    }

    #[test]
    fn layer_writes_events() {
        let tmp = tempfile::tempdir().unwrap();
        let layer = LauncherLayer::new(Some(FileLog::new(tmp.path())), false);
        let subscriber = tracing_subscriber::registry().with(layer);
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(target: "Startup", "hello {}", 1);
            tracing::warn!(target: "Mojang", code = 5, "bad");
            tracing::trace!("dropped");
        });
        let text = std::fs::read_to_string(tmp.path().join(ACTIVE_FILE)).unwrap();
        let lines: Vec<_> = text
            .lines()
            .map(|l| l.split_once("] ").unwrap().1)
            .collect();
        assert_eq!(
            lines,
            ["[info] [Startup]: hello 1", "[warn] [Mojang]: bad code=5"]
        );
    }

    #[test]
    fn redacts_launch_arguments_without_mutating_input() {
        let args = [
            "--username",
            "u",
            "--accessToken",
            "token",
            "--clientId",
            "cid",
            "--xuid",
            "x",
            "--version",
            "v",
        ];
        let out = redact_launch_arguments(&args);
        assert_eq!(
            out,
            [
                "--username",
                "u",
                "--accessToken",
                "***",
                "--clientId",
                "***",
                "--xuid",
                "***",
                "--version",
                "v"
            ]
        );
        assert_eq!(args[3], "token");
        assert_eq!(
            redact_launch_arguments(&["--accessToken"]),
            ["--accessToken"]
        );
        assert_eq!(redact_secrets("a tok b tok", &["tok", ""]), "a *** b ***");
    }
}
