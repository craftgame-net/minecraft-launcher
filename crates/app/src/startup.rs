//! Start-up sequence.

use std::sync::{Arc, Mutex};

use cgnml_core::config::Config;
use cgnml_core::distribution::DistributionApi;
use cgnml_core::{deeplink, lang, logging, paths};
use tokio::sync::mpsc;

use crate::platform;
use crate::shell::Shell;
use crate::single_instance::{self, Instance};

const TARGET: &str = "Startup";

/// Outcome of [`run`].
pub enum Startup {
    /// This process is the launcher: open the window.
    Primary(Shell),
    /// The URL (if any) went to the running launcher; exit.
    Forwarded,
}

/// Order: legacy dir migration, logging, single instance, deep-link
/// registration, config, lang, distribution, runtime.
pub fn run() -> anyhow::Result<Startup> {
    let migrated = paths::migrate_legacy_launcher_dir();

    if let Err(e) = logging::init_default() {
        eprintln!("Failed to initialise logging: {e}");
    }
    tracing::info!(
        target: TARGET,
        "{} {} | {} {}",
        paths::APP_NAME,
        cgnml_core::VERSION,
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    match migrated {
        Ok(true) => tracing::info!(target: TARGET, "Moved the legacy user data directory"),
        Ok(false) => {}
        Err(e) => {
            tracing::error!(target: TARGET, "Failed to migrate the legacy user data directory: {e}")
        }
    }

    let url = deeplink::extract_from_argv(std::env::args().skip(1));
    let (tx, rx) = mpsc::unbounded_channel::<String>();
    match single_instance::acquire(url.as_deref()) {
        Ok(Instance::Forwarded) => {
            tracing::info!(target: TARGET, "Another instance is running; exiting");
            return Ok(Startup::Forwarded);
        }
        Ok(Instance::Primary(listener)) => single_instance::serve(listener, tx.clone()),
        // Without the lock the launcher still works, just not single.
        Err(e) => tracing::warn!(target: TARGET, "Single instance lock failed: {e}"),
    }
    if let Some(url) = url {
        let _ = tx.send(url);
    }

    platform::register_deep_link();

    let config = Config::load();
    let launcher_dir = config.launcher_directory().to_path_buf();
    let common_dir = config.common_directory();
    let instance_dir = config.instance_directory();
    let config = Arc::new(Mutex::new(config));

    let lang = lang::global();
    let distribution = Arc::new(DistributionApi::new(launcher_dir, common_dir, instance_dir));

    let (runtime, guard) = start_runtime()?;
    // Warm up the memoized distribution while the window opens.
    let warm = distribution.clone();
    runtime.spawn(async move {
        if let Err(e) = warm.get_distribution().await {
            tracing::warn!(target: TARGET, "Distribution pre-load failed: {e}");
        }
    });

    Ok(Startup::Primary(Shell::new(
        config,
        lang,
        distribution,
        runtime,
        rx,
        Some(guard),
    )))
}

/// Runs a multi-thread tokio runtime on its own thread. Dropping the
/// returned sender stops it.
fn start_runtime() -> anyhow::Result<(tokio::runtime::Handle, tokio::sync::oneshot::Sender<()>)> {
    let (handle_tx, handle_rx) = std::sync::mpsc::channel();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    std::thread::Builder::new()
        .name("tokio-main".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_name("tokio-worker")
                .build();
            match rt {
                Ok(rt) => {
                    let _ = handle_tx.send(Ok(rt.handle().clone()));
                    rt.block_on(async {
                        let _ = stop_rx.await;
                    });
                }
                Err(e) => {
                    let _ = handle_tx.send(Err(e));
                }
            }
        })?;
    let handle = handle_rx.recv()??;
    Ok((handle, stop_tx))
}

#[cfg(test)]
mod tests {
    #[test]
    fn runtime_runs_tasks_on_background_thread() {
        let (handle, _guard) = super::start_runtime().unwrap();
        let v = handle.block_on(async { 40 + 2 });
        assert_eq!(v, 42);
    }
}
