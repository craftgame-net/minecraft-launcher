use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::*;
use crate::distribution::Distribution;
use crate::download::SyncError;
use crate::launch::GameProcess;
use crate::modrinth::{IgnoreReason, IgnoredMod};

type Calls = Arc<Mutex<Vec<String>>>;

struct Fake {
    calls: Calls,
    distribution: Result<Arc<Distribution>, String>,
    account: bool,
    java_found: Option<PathBuf>,
    java_install: Result<PathBuf, String>,
    repair: Result<usize, RepairStage>,
    versions_ok: bool,
    session_ok: bool,
    spawn_ok: bool,
    game: Mutex<Option<Vec<GameEvent>>>,
    /// Keep the game channel open without events (for cancel tests).
    hang: bool,
    /// Result of the mods guard.
    guard: Result<Vec<IgnoredMod>, String>,
}

fn distribution() -> Arc<Distribution> {
    let raw = json!({"servers": [{"id": "s", "address": "h", "minecraftVersion": "1.20.1", "modules": []}]});
    Arc::new(
        Distribution::from_value(raw, std::path::Path::new("/c"), std::path::Path::new("/i"))
            .unwrap(),
    )
}

impl Fake {
    fn new(game: Vec<GameEvent>) -> Self {
        Fake {
            calls: Calls::default(),
            distribution: Ok(distribution()),
            account: true,
            java_found: Some(PathBuf::from("/jdk/bin/java")),
            java_install: Ok(PathBuf::from("/new/bin/java")),
            repair: Ok(0),
            versions_ok: true,
            session_ok: true,
            spawn_ok: true,
            game: Mutex::new(Some(game)),
            hang: false,
            guard: Ok(Vec::new()),
        }
    }

    fn log(&self, call: &str) {
        self.calls.lock().unwrap().push(call.to_owned());
    }
}

impl LaunchEnv for Fake {
    async fn refresh_distribution(&self) -> Result<Arc<Distribution>, String> {
        self.log("distribution");
        self.distribution.clone()
    }

    fn has_account(&self) -> bool {
        self.account
    }

    fn java_executable(&self, _: &str) -> Option<String> {
        None
    }

    fn set_java_executable(&self, _: &str, executable: &str) {
        self.log(&format!("save-java {executable}"));
    }

    async fn find_java(&self, _: Option<&str>, _: &EffectiveJavaOptions) -> Option<PathBuf> {
        self.log("find-java");
        self.java_found.clone()
    }

    async fn install_java(
        &self,
        _: &EffectiveJavaOptions,
        progress: ProgressFn<'_>,
    ) -> Result<PathBuf, String> {
        self.log("install-java");
        progress(50);
        self.java_install.clone()
    }

    async fn repair(
        &self,
        _: Arc<Distribution>,
        _: &str,
        on_event: RepairFn<'_>,
    ) -> Result<usize, RepairError> {
        self.log("repair");
        on_event(RepairEvent::ValidateProgress { percent: 50 });
        match self.repair {
            Err(stage) => Err(RepairError {
                stage,
                source: SyncError::Timeout {
                    url: "u".into(),
                    ms: 5,
                },
            }),
            Ok(n) => {
                on_event(RepairEvent::ValidateComplete { invalid_count: n });
                if n > 0 {
                    on_event(RepairEvent::DownloadProgress {
                        percent: 40,
                        downloaded: 4,
                        total: 10,
                    });
                    on_event(RepairEvent::DownloadComplete);
                }
                Ok(n)
            }
        }
    }

    async fn load_versions(&self, _: &Distribution, _: &str) -> Result<(Value, Value), SyncError> {
        self.log("versions");
        if self.versions_ok {
            Ok((json!({}), json!({})))
        } else {
            Err(SyncError::NoModLoader)
        }
    }

    async fn revalidate_session(&self) -> bool {
        self.log("session");
        self.session_ok
    }

    async fn guard_mods(&self, _: &str) -> Result<Vec<IgnoredMod>, String> {
        self.log("guard-mods");
        self.guard.clone()
    }

    async fn restore_mods(&self, _: &str) {
        self.log("restore-mods");
    }

    async fn spawn_game(
        &self,
        _: Arc<Distribution>,
        _: &str,
        _: Value,
        _: Value,
    ) -> Result<SpawnedGame, String> {
        self.log("spawn");
        if !self.spawn_ok {
            return Err("boom".into());
        }
        let (tx, rx) = mpsc::unbounded_channel();
        for event in self.game.lock().unwrap().take().unwrap() {
            tx.send(event).unwrap();
        }
        if self.hang {
            std::mem::forget(tx);
        }
        Ok(SpawnedGame {
            process: GameProcess {
                pid: Some(7),
                events: rx,
            },
            display_name: "Steve".into(),
        })
    }
}

fn fast() -> LaunchOptions {
    LaunchOptions {
        min_linger: Duration::ZERO,
    }
}

async fn run(fake: Fake, request: LaunchRequest) -> (LaunchOutcome, Vec<LaunchEvent>, Calls) {
    let calls = fake.calls.clone();
    let orchestrator = Orchestrator::with_options(fake, fast());
    let (tx, mut rx) = channel();
    let outcome = orchestrator.run(&request, &tx, &CancelToken::new()).await;
    drop(tx);
    let mut events = Vec::new();
    while let Some(e) = rx.recv().await {
        events.push(e);
    }
    (outcome, events, calls)
}

fn calls(c: &Calls) -> Vec<String> {
    c.lock().unwrap().clone()
}

fn failure(outcome: &LaunchOutcome) -> &LaunchFailure {
    match outcome {
        LaunchOutcome::Failed(f) => f,
        other => panic!("expected a failure, got {other:?}"),
    }
}

#[tokio::test]
async fn full_launch_in_order() {
    let mut fake = Fake::new(vec![
        GameEvent::Stdout("[12:00:00] [main/INFO]: MinecraftForge v1 Initialized".into()),
        GameEvent::Stdout("[12:00:01] [Render thread/INFO]: Sound engine started".into()),
        GameEvent::Stderr("warn".into()),
        GameEvent::Exited(Some(0)),
    ]);
    fake.repair = Ok(3);
    let (outcome, events, c) = run(fake, LaunchRequest::new("s")).await;
    assert_eq!(outcome, LaunchOutcome::GameExited { code: Some(0) });
    assert_eq!(
        calls(&c),
        [
            "distribution",
            "find-java",
            "save-java /jdk/bin/java",
            "repair",
            "versions",
            "session",
            "guard-mods",
            "spawn",
            "restore-mods"
        ]
    );
    let phases: Vec<Phase> = events
        .iter()
        .filter_map(|e| match e {
            LaunchEvent::Phase(p) => Some(*p),
            _ => None,
        })
        .collect();
    assert_eq!(
        phases,
        [
            Phase::LoadingServerInfo,
            Phase::SystemScan,
            Phase::PleaseWait,
            Phase::Validating,
            Phase::Downloading,
            Phase::Preparing,
            Phase::LaunchingGame,
            Phase::Running
        ]
    );
    assert!(events.contains(&LaunchEvent::FilesInvalid { count: 3 }));
    assert!(events.contains(&LaunchEvent::Progress {
        phase: Phase::Downloading,
        percent: 100
    }));
    assert!(events.contains(&LaunchEvent::GameLoaded));
    assert!(events.contains(&LaunchEvent::GameStage(Stage::Loading)));
    assert!(events.contains(&LaunchEvent::GameStage(Stage::Joining)));
    assert!(events.contains(&LaunchEvent::GameOutput {
        stream: OutputStream::Stderr,
        line: "warn".into()
    }));
    assert_eq!(events.last(), Some(&LaunchEvent::Finished(outcome)));
}

#[tokio::test]
async fn no_download_phase_when_nothing_is_invalid() {
    let fake = Fake::new(vec![GameEvent::Exited(Some(1))]);
    let (outcome, events, _) = run(fake, LaunchRequest::new("s")).await;
    assert_eq!(outcome, LaunchOutcome::GameExited { code: Some(1) });
    assert!(!events.contains(&LaunchEvent::Phase(Phase::Downloading)));
}

#[tokio::test]
async fn distribution_failure() {
    let mut fake = Fake::new(vec![]);
    fake.distribution = Err("offline".into());
    let (outcome, _, c) = run(fake, LaunchRequest::new("s")).await;
    let f = failure(&outcome);
    assert_eq!(f.title_key, "landing.dlAsync.fatalError");
    assert_eq!(f.title(), "Фатальная ошибка");
    assert_eq!(calls(&c), ["distribution"]);
}

#[tokio::test]
async fn modrinth_distribution_failures_have_own_texts() {
    use crate::distribution::DistributionError as D;
    for (e, text) in [
        (
            D::ModrinthOffline("x".into()),
            "Моды сервера не загружены: нет связи с Modrinth",
        ),
        (
            D::ModrinthPin("x".into()),
            "Файл мода не совпал с контрольной суммой",
        ),
        (
            D::Modrinth("x".into()),
            "Моды сервера не загружены: ошибка индекса",
        ),
    ] {
        let mut fake = Fake::new(vec![]);
        fake.distribution = Err(e.to_string());
        let (outcome, _, _) = run(fake, LaunchRequest::new("s")).await;
        assert_eq!(failure(&outcome).description(), text);
    }
}

#[tokio::test]
async fn unknown_server_and_missing_account() {
    let (outcome, _, _) = run(Fake::new(vec![]), LaunchRequest::new("nope")).await;
    assert_eq!(failure(&outcome).title_key, KEY_LAUNCH_TITLE);

    let mut fake = Fake::new(vec![]);
    fake.account = false;
    let (outcome, _, c) = run(fake, LaunchRequest::new("s")).await;
    assert_eq!(outcome, LaunchOutcome::NoAccount);
    assert_eq!(calls(&c), ["distribution"]);
}

#[tokio::test]
async fn missing_java_asks_then_installs() {
    let mut fake = Fake::new(vec![]);
    fake.java_found = None;
    let (outcome, _, c) = run(fake, LaunchRequest::new("s")).await;
    match outcome {
        LaunchOutcome::NeedsJava(req) => {
            assert_eq!(req.major, 17);
            assert_eq!(req.supported, ">=17.x");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(calls(&c), ["distribution", "find-java"]);

    let mut fake = Fake::new(vec![GameEvent::Exited(Some(0))]);
    fake.java_found = None;
    let (outcome, events, c) = run(fake, LaunchRequest::new("s").with_install_java(true)).await;
    assert_eq!(outcome, LaunchOutcome::GameExited { code: Some(0) });
    assert!(calls(&c).contains(&"save-java /new/bin/java".to_owned()));
    assert!(events.contains(&LaunchEvent::Progress {
        phase: Phase::InstallingJava,
        percent: 50
    }));
    assert!(events.contains(&LaunchEvent::JavaSelected {
        executable: "/new/bin/java".into()
    }));
}

#[tokio::test]
async fn java_install_failure() {
    let mut fake = Fake::new(vec![]);
    fake.java_found = None;
    fake.java_install = Err("hash".into());
    let (outcome, _, _) = run(fake, LaunchRequest::new("s").with_install_java(true)).await;
    assert_eq!(
        failure(&outcome).title_key,
        "landing.systemScan.javaDownloadFailureTitle"
    );
}

#[tokio::test]
async fn repair_failures_use_their_titles() {
    for (stage, key) in [
        (
            RepairStage::Validate,
            "landing.dlAsync.errorDuringFileVerificationTitle",
        ),
        (
            RepairStage::Download,
            "landing.dlAsync.errorDuringFileDownloadTitle",
        ),
    ] {
        let mut fake = Fake::new(vec![]);
        fake.repair = Err(stage);
        let (outcome, _, c) = run(fake, LaunchRequest::new("s")).await;
        let f = failure(&outcome);
        assert_eq!(f.title_key, key);
        assert_eq!(f.desc, FailureText::Text("Request timed out (5ms).".into()));
        assert!(!calls(&c).contains(&"versions".to_owned()));
    }
}

#[tokio::test]
async fn version_json_failure_is_reported() {
    let mut fake = Fake::new(vec![]);
    fake.versions_ok = false;
    let (outcome, _, c) = run(fake, LaunchRequest::new("s")).await;
    let f = failure(&outcome);
    assert_eq!(f.title_key, KEY_LAUNCH_TITLE);
    assert_eq!(f.desc, FailureText::Key(KEY_SEE_CONSOLE));
    assert!(!calls(&c).contains(&"session".to_owned()));
}

#[tokio::test]
async fn expired_session_stops_before_spawn() {
    let mut fake = Fake::new(vec![]);
    fake.session_ok = false;
    let (outcome, events, c) = run(fake, LaunchRequest::new("s")).await;
    assert_eq!(outcome, LaunchOutcome::SessionExpired);
    assert!(!calls(&c).contains(&"spawn".to_owned()));
    assert!(!events.contains(&LaunchEvent::Phase(Phase::LaunchingGame)));
}

#[tokio::test]
async fn spawn_failure_and_launchwrapper_problem() {
    let mut fake = Fake::new(vec![]);
    fake.spawn_ok = false;
    let (outcome, _, _) = run(fake, LaunchRequest::new("s")).await;
    assert_eq!(
        failure(&outcome).desc,
        FailureText::Key("landing.dlAsync.checkConsoleForDetails")
    );

    let fake = Fake::new(vec![
        GameEvent::Stderr(
            "Could not find or load main class net.minecraft.launchwrapper.Launch".into(),
        ),
        GameEvent::Exited(Some(1)),
    ]);
    let (_, events, _) = run(fake, LaunchRequest::new("s")).await;
    assert!(events.iter().any(|e| matches!(
        e,
        LaunchEvent::GameProblem(f)
            if f.desc == FailureText::Key("landing.dlAsync.launchWrapperNotDownloaded")
    )));
}

#[tokio::test]
async fn cancel_before_start_and_while_running() {
    let cancel = CancelToken::new();
    cancel.cancel();
    let orchestrator = Orchestrator::with_options(Fake::new(vec![]), fast());
    let (tx, _rx) = channel();
    let outcome = orchestrator
        .run(&LaunchRequest::new("s"), &tx, &cancel)
        .await;
    assert_eq!(outcome, LaunchOutcome::Cancelled);
    assert!(calls(&orchestrator.env.calls).is_empty());

    let mut fake = Fake::new(vec![GameEvent::Stdout("hello".into())]);
    fake.hang = true;
    let orchestrator = Arc::new(Orchestrator::with_options(fake, fast()));
    let (tx, mut rx) = channel();
    let cancel = CancelToken::new();
    let task = tokio::spawn({
        let (o, c) = (orchestrator.clone(), cancel.clone());
        async move { o.run(&LaunchRequest::new("s"), &tx, &c).await }
    });
    loop {
        if let Some(LaunchEvent::GameOutput { .. }) = rx.recv().await {
            break;
        }
    }
    cancel.cancel();
    assert_eq!(task.await.unwrap(), LaunchOutcome::Cancelled);
}

#[test]
fn texts_come_from_lang() {
    assert_eq!(Phase::Preparing.text(), "Подготовка к запуску…");
    let f = LaunchFailure::key(KEY_LAUNCH_TITLE, KEY_SEE_CONSOLE);
    assert_eq!(f.title(), "Ошибка запуска");
    assert!(!f.description().is_empty());
}

fn ignored() -> Vec<IgnoredMod> {
    vec![IgnoredMod {
        file: "x.jar".into(),
        sha512: "ab".into(),
        reason: IgnoreReason::Unknown,
    }]
}

#[tokio::test]
async fn ignored_mods_are_reported_before_spawn_and_restored_after_exit() {
    let mut fake = Fake::new(vec![GameEvent::Exited(Some(0))]);
    fake.guard = Ok(ignored());
    let (_, events, c) = run(fake, LaunchRequest::new("s")).await;
    let at = |e: &LaunchEvent| events.iter().position(|x| x == e).unwrap();
    let notice = at(&LaunchEvent::ModsIgnored { files: ignored() });
    assert!(notice < at(&LaunchEvent::Phase(Phase::LaunchingGame)));
    assert_eq!(&calls(&c)[calls(&c).len() - 2..], ["spawn", "restore-mods"]);
}

#[tokio::test]
async fn no_notice_when_nothing_is_ignored() {
    let fake = Fake::new(vec![GameEvent::Exited(Some(0))]);
    let (_, events, _) = run(fake, LaunchRequest::new("s")).await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, LaunchEvent::ModsIgnored { .. }))
    );
}

#[tokio::test]
async fn guard_failure_stops_the_launch_and_restores() {
    let mut fake = Fake::new(vec![]);
    fake.guard = Err("disk full".into());
    let (outcome, _, c) = run(fake, LaunchRequest::new("s")).await;
    assert_eq!(
        failure(&outcome).desc,
        FailureText::Text("disk full".into())
    );
    let c = calls(&c);
    assert!(!c.contains(&"spawn".to_string()));
    assert_eq!(c.last().unwrap(), "restore-mods");
}

#[tokio::test]
async fn spawn_failure_restores_mods() {
    let mut fake = Fake::new(vec![]);
    fake.guard = Ok(ignored());
    fake.spawn_ok = false;
    let (_, _, c) = run(fake, LaunchRequest::new("s")).await;
    assert_eq!(calls(&c).last().unwrap(), "restore-mods");
}

#[tokio::test]
async fn cancel_while_the_game_runs_does_not_restore() {
    let mut fake = Fake::new(vec![]);
    fake.hang = true;
    let calls_log = fake.calls.clone();
    let orchestrator = Orchestrator::with_options(fake, fast());
    let (tx, _rx) = channel();
    let cancel = CancelToken::new();
    let c2 = cancel.clone();
    let handle = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        c2.cancel();
    });
    let outcome = orchestrator
        .run(&LaunchRequest::new("s"), &tx, &cancel)
        .await;
    handle.await.unwrap();
    assert_eq!(outcome, LaunchOutcome::Cancelled);
    assert!(!calls(&calls_log).contains(&"restore-mods".to_string()));
}

fn origin(project: &str, dependency: bool) -> Value {
    json!({"projectId": project, "versionId": format!("v-{project}"), "slug": project,
           "title": project, "versionNumber": "1", "fileName": format!("{project}.jar"),
           "sha512": "ab".repeat(64), "size": 3, "dependency": dependency, "requires": []})
}

#[test]
fn server_mods_are_recorded_in_the_instance_registry() {
    let tmp = tempfile::tempdir().unwrap();
    let artifact =
        json!({"size": 3, "url": "https://cdn.modrinth.com/x.jar", "SHA512": "ab".repeat(64)});
    let raw = json!({"servers": [
        {"id": "s", "address": "h", "minecraftVersion": "1.21", "modules": [
            {"id": "maven.modrinth:a:1", "type": "FabricMod", "artifact": artifact,
             "modrinth": {"project": "a", "version": "1"}, "modrinthResolved": origin("a", false)},
            {"id": "mods/b.jar", "type": "File", "artifact": {"size": 3, "url": "u", "path": "mods/b.jar"},
             "modrinthResolved": origin("b", true)}]},
        {"id": "plain", "address": "h", "minecraftVersion": "1.21", "modules": []}]});
    let d = Distribution::from_value(raw, &tmp.path().join("common"), &tmp.path().join("inst"))
        .unwrap();
    let instances = tmp.path().join("instances");
    env::record_server_mods(&instances, &d);

    let reg = crate::modrinth::Registry::load(&instances.join("s")).unwrap();
    let a = reg.get("a").unwrap();
    assert!(a.server && !a.dependency && !a.in_mods_dir);
    let b = reg.get("b").unwrap();
    assert!(b.server && b.dependency && b.in_mods_dir);
    // A server without Modrinth mods gets no folder or registry.
    assert!(!instances.join("plain").exists());

    // The file of the `File` module counts as managed for the guard, and a
    // jar the server no longer lists is dropped from the registry.
    let inst = instances.join("s");
    std::fs::create_dir_all(inst.join("mods")).unwrap();
    std::fs::write(inst.join("mods/b.jar"), "xyz").unwrap();
    let report = crate::modrinth::list_jars(&inst).unwrap();
    assert_eq!(report.len(), 1);
    let scan = crate::modrinth::classify(report, &reg, &Default::default());
    // Hash differs from the dummy one: modified, so the guard would ignore it.
    assert_eq!(
        scan.mods[0].class,
        crate::modrinth::ModClass::ManagedModified
    );
    // `a` lives in the common dir: never reported missing.
    assert_eq!(scan.missing.len(), 0);

    let raw = json!({"servers": [{"id": "s", "address": "h", "minecraftVersion": "1.21", "modules": []}]});
    let d = Distribution::from_value(raw, &tmp.path().join("common"), &tmp.path().join("inst"))
        .unwrap();
    env::record_server_mods(&instances, &d);
    assert!(
        crate::modrinth::Registry::load(&inst)
            .unwrap()
            .mods
            .is_empty()
    );
}
