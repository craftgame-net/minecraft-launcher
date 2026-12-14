//! Maps orchestrator events to UI events. Pure; the I/O side lives in
//! `mod.rs`.

use cgnml_core::orchestrator::{LaunchEvent, LaunchOutcome, Phase};

use super::dialogs;
use crate::ui::backend::UiEvent;
#[cfg(test)]
use crate::ui::model::DialogSpec;
use crate::ui::model::{LaunchState, View};

/// Progress shown in the launch area.
#[derive(Debug, Default)]
pub struct LaunchView {
    percent: u8,
}

fn busy(percent: u8, phase: Phase) -> UiEvent {
    UiEvent::SetLaunch(LaunchState::Busy {
        percent,
        text: phase.text(),
    })
}

/// Percent a phase starts at: the preparation phases after the downloads
/// keep the bar full.
fn start_percent(phase: Phase) -> u8 {
    match phase {
        Phase::Preparing | Phase::LaunchingGame | Phase::Running => 100,
        _ => 0,
    }
}

impl LaunchView {
    /// UI events for one orchestrator event. `Finished` is handled by
    /// [`outcome_events`]; it maps to nothing here.
    pub fn map(&mut self, event: &LaunchEvent) -> Vec<UiEvent> {
        match event {
            LaunchEvent::Phase(phase) => {
                self.percent = start_percent(*phase);
                vec![busy(self.percent, *phase)]
            }
            LaunchEvent::Progress { phase, percent } => {
                self.percent = (*percent).min(100);
                vec![busy(self.percent, *phase)]
            }
            LaunchEvent::GameLoaded => vec![UiEvent::SetLaunch(LaunchState::Running)],
            LaunchEvent::GameProblem(failure) => vec![UiEvent::ShowDialog(dialogs::message(
                failure.title(),
                failure.description(),
            ))],
            LaunchEvent::ModsIgnored { files } => {
                let mut names: Vec<&str> = files.iter().take(8).map(|f| f.file.as_str()).collect();
                if files.len() > names.len() {
                    names.push("…");
                }
                vec![UiEvent::ShowDialog(dialogs::message(
                    "Неизвестные моды отключены".to_string(),
                    format!(
                        "Не найдены на Modrinth или изменены, не загружаются: {}",
                        names.join(", ")
                    ),
                ))]
            }
            LaunchEvent::FilesInvalid { .. }
            | LaunchEvent::JavaSelected { .. }
            | LaunchEvent::Spawned { .. }
            | LaunchEvent::GameOutput { .. }
            | LaunchEvent::GameStage(_)
            | LaunchEvent::Finished(_) => Vec::new(),
        }
    }
}

/// What the UI shows when a run ends. `account` is the selected account's
/// name, for the session dialog.
pub fn outcome_events(outcome: &LaunchOutcome, account: &str) -> Vec<UiEvent> {
    let idle = UiEvent::SetLaunch(LaunchState::Idle);
    match outcome {
        LaunchOutcome::GameExited { .. } | LaunchOutcome::Cancelled => vec![idle],
        LaunchOutcome::Failed(f) => vec![
            idle,
            UiEvent::ShowDialog(dialogs::message(f.title(), f.description())),
        ],
        LaunchOutcome::NeedsJava(req) => {
            vec![idle, UiEvent::ShowDialog(dialogs::no_java(req.major))]
        }
        LaunchOutcome::SessionExpired => vec![
            idle,
            UiEvent::ShowDialog(dialogs::account_validation_failed(account)),
        ],
        LaunchOutcome::NoAccount => vec![idle, UiEvent::SetView(View::LoginOptions)],
    }
}

/// The dialog of an outcome, if any.
#[cfg(test)]
fn outcome_dialog(events: &[UiEvent]) -> Option<&DialogSpec> {
    events.iter().find_map(|e| match e {
        UiEvent::ShowDialog(d) => Some(d),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::model::DialogKind;
    use cgnml_core::distribution::JdkDistribution;
    use cgnml_core::orchestrator::JavaRequirement;

    fn busy_of(e: &UiEvent) -> (u8, String) {
        match e {
            UiEvent::SetLaunch(LaunchState::Busy { percent, text }) => (*percent, text.clone()),
            other => panic!("not busy: {other:?}"),
        }
    }

    #[test]
    fn phases_and_progress_drive_the_bar() {
        let mut view = LaunchView::default();
        let e = view.map(&LaunchEvent::Phase(Phase::Validating));
        assert_eq!(busy_of(&e[0]), (0, Phase::Validating.text()));
        let e = view.map(&LaunchEvent::Progress {
            phase: Phase::Downloading,
            percent: 42,
        });
        assert_eq!(busy_of(&e[0]), (42, Phase::Downloading.text()));
        let e = view.map(&LaunchEvent::Progress {
            phase: Phase::Downloading,
            percent: 250,
        });
        assert_eq!(busy_of(&e[0]).0, 100);
        let e = view.map(&LaunchEvent::Phase(Phase::Preparing));
        assert_eq!(busy_of(&e[0]).0, 100);
    }

    #[test]
    fn game_loaded_blocks_play_while_running() {
        let mut view = LaunchView::default();
        assert_eq!(
            view.map(&LaunchEvent::GameLoaded),
            vec![UiEvent::SetLaunch(LaunchState::Running)]
        );
        assert!(
            view.map(&LaunchEvent::GameStage(cgnml_core::discord::Stage::Joined))
                .is_empty()
        );
    }

    #[test]
    fn outcomes() {
        let java = LaunchOutcome::NeedsJava(JavaRequirement {
            major: 17,
            supported: ">=17".into(),
            distribution: JdkDistribution::Temurin,
        });
        let events = outcome_events(&java, "Notch");
        assert_eq!(events[0], UiEvent::SetLaunch(LaunchState::Idle));
        assert_eq!(outcome_dialog(&events).unwrap().kind, DialogKind::NoJava);

        let events = outcome_events(&LaunchOutcome::SessionExpired, "Notch");
        let d = outcome_dialog(&events).unwrap();
        assert_eq!(d.kind, DialogKind::AccountValidationFailed);
        assert!(d.description.contains("Notch"));

        let events = outcome_events(&LaunchOutcome::NoAccount, "");
        assert_eq!(events[1], UiEvent::SetView(View::LoginOptions));

        let events = outcome_events(&LaunchOutcome::GameExited { code: Some(1) }, "");
        assert_eq!(events, vec![UiEvent::SetLaunch(LaunchState::Idle)]);
    }

    #[test]
    fn every_run_end_returns_running_to_idle() {
        let idle = UiEvent::SetLaunch(LaunchState::Idle);
        for outcome in [
            LaunchOutcome::GameExited { code: Some(0) },
            LaunchOutcome::GameExited { code: None },
            LaunchOutcome::Cancelled,
            LaunchOutcome::SessionExpired,
            LaunchOutcome::NoAccount,
        ] {
            let events = outcome_events(&outcome, "");
            assert_eq!(events.first(), Some(&idle), "{outcome:?}");
            assert_eq!(events.iter().filter(|e| **e == idle).count(), 1);
        }
    }
}
