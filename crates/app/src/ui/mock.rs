//! Demo backend with fake data, so every screen can be viewed without the
//! orchestrator. `CGNML_UI_MOCK` picks the first screen:
//! `splash`, `fatal`, `login`, `waiting`, `landing` (default), `busy`, `running`,
//! `settings`, `servers`, `dialog`. Update notice: `update` (ready, 1.0.1),
//! `update-prerelease`, `update-downloading` (42 %), `update-installing`,
//! `update-failed`, `update-blocked-by-game` (game running). `CGNML_UI_TAB` (`minecraft`, `mods`,
//! `java`, `launcher`) picks the settings tab. `CGNML_UI_BG` is a local image
//! file shown as the background (none by default).

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use super::backend::{Backend, EventSink, UiAction, UiEvent};
use super::model::*;
use super::strings;

pub struct MockBackend {
    scenario: String,
    sink: Mutex<Option<EventSink>>,
    modrinth: Arc<Mutex<MockModrinth>>,
}

/// Fake Modrinth catalogue and installed mods.
struct MockModrinth {
    installed: Vec<ManagedModEntry>,
}

fn mock_catalogue() -> Vec<ModrinthHit> {
    let hit =
        |id: &str, title: &str, author: &str, downloads: u64, description: &str| ModrinthHit {
            project_id: id.into(),
            title: title.into(),
            author: author.into(),
            downloads,
            description: description.into(),
            icon_url: None,
        };
    vec![
        hit(
            "AANobbMI",
            "Sodium",
            "jellysquid3",
            38_400_000,
            "A modern rendering engine and client-side optimization mod for Minecraft",
        ),
        hit(
            "gvQqBUqZ",
            "Lithium",
            "jellysquid3",
            24_100_000,
            "No-compromises game logic and server optimization mod",
        ),
        hit(
            "YL57xq9U",
            "Iris Shaders",
            "coderbot",
            21_000_000,
            "A modern shaders mod compatible with existing OptiFine shader packs",
        ),
        hit(
            "P7dR8mSH",
            "Fabric API",
            "modmuss50",
            99_000_000,
            "Lightweight and modular API providing common hooks and intercompatibility measures",
        ),
        hit(
            "nfn13YXA",
            "RebindNarrator",
            "Fuzs",
            1_200,
            "Описание на русском языке, которое достаточно длинное, чтобы не поместиться в две строки и быть обрезанным по краю карточки без переполнения",
        ),
        hit(
            "mOgUt4GM",
            "Mod Menu",
            "Prospector",
            52_000_000,
            "Adds a mod menu to view the list of mods you have installed",
        ),
        hit(
            "a-very-long-project-identifier",
            "Extremely Long Mod Title That Never Fits In One Line",
            "an-author-with-a-very-long-name",
            987,
            "Short",
        ),
    ]
}

fn mock_installed() -> Vec<ManagedModEntry> {
    vec![
        ManagedModEntry {
            project_id: "P7dR8mSH".into(),
            title: "Fabric API".into(),
            version: "0.92.2+1.20.1".into(),
            enabled: true,
            dependency: true,
            server: false,
            modified: false,
            update: Some("0.97.0+1.20.1".into()),
            dependents: vec!["Sodium".into(), "Mod Menu".into()],
            icon_url: None,
        },
        ManagedModEntry {
            project_id: "AANobbMI".into(),
            title: "Sodium".into(),
            version: "0.5.8".into(),
            enabled: true,
            dependency: false,
            server: false,
            modified: false,
            update: Some("0.5.11".into()),
            dependents: vec![],
            icon_url: None,
        },
        ManagedModEntry {
            project_id: "gvQqBUqZ".into(),
            title: "Lithium".into(),
            version: "0.11.2".into(),
            enabled: false,
            dependency: false,
            server: false,
            modified: true,
            update: None,
            dependents: vec![],
            icon_url: None,
        },
        ManagedModEntry {
            project_id: "YL57xq9U".into(),
            title: "Iris Shaders".into(),
            version: "1.6.17".into(),
            enabled: true,
            dependency: false,
            server: true,
            modified: false,
            update: None,
            dependents: vec![],
            icon_url: None,
        },
        ManagedModEntry {
            project_id: "9s6osm5g".into(),
            title: "Cloth Config API".into(),
            version: "11.1.136".into(),
            enabled: true,
            dependency: true,
            server: true,
            modified: false,
            update: None,
            dependents: vec!["Iris Shaders".into()],
            icon_url: None,
        },
        ManagedModEntry {
            project_id: "longname1".into(),
            title: "Extremely Long Mod Title That Never Fits In One Line At All".into(),
            version: "1.2.3-beta.4+build.5678.very.long.version.string".into(),
            enabled: true,
            dependency: true,
            server: false,
            modified: false,
            update: Some("1.3.0-beta.1+build.9999".into()),
            dependents: vec![],
            icon_url: None,
        },
        ManagedModEntry {
            project_id: "longname2".into(),
            title: "Another Server Required Mod With A Ridiculously Long Display Name".into(),
            version: "3.0.0".into(),
            enabled: true,
            dependency: false,
            server: true,
            modified: false,
            update: None,
            dependents: vec![],
            icon_url: None,
        },
    ]
}

fn mock_ignored() -> Vec<IgnoredJar> {
    vec![
        IgnoredJar {
            file: "some-random-cheat-client-with-a-really-long-file-name-1.0.jar".into(),
            reason: IgnoredReason::Unknown,
        },
        IgnoredJar {
            file: "lithium-fabric-0.11.2.jar".into(),
            reason: IgnoredReason::Modified,
        },
    ]
}

fn mock_overview(installed: Vec<ManagedModEntry>) -> UiEvent {
    UiEvent::ModrinthOverview {
        target: Some(ModrinthTarget {
            game_version: "1.20.1".into(),
            loader: "fabric".into(),
        }),
        installed,
        ignored: mock_ignored(),
    }
}

impl MockBackend {
    pub fn new(scenario: &str) -> Self {
        Self {
            scenario: scenario.to_owned(),
            sink: Mutex::new(None),
            modrinth: Arc::new(Mutex::new(MockModrinth {
                installed: mock_installed(),
            })),
        }
    }

    pub fn from_env() -> Self {
        Self::new(&std::env::var("CGNML_UI_MOCK").unwrap_or_else(|_| "landing".into()))
    }

    fn emit(&self, event: UiEvent) {
        if let Some(sink) = self.sink.lock().unwrap().as_ref() {
            sink(event);
        }
    }

    fn sink(&self) -> Option<EventSink> {
        self.sink.lock().unwrap().clone()
    }
}

pub fn mock_servers() -> Vec<ServerInfo> {
    vec![
        ServerInfo {
            id: "main-1.20.1".into(),
            name: "CraftGame Main".into(),
            description: "Основной сервер с модами и шейдерами".into(),
            icon_url: None,
            minecraft_version: "1.20.1".into(),
            version: "3.4.1".into(),
            main_server: true,
        },
        ServerInfo {
            id: "test-1.12.2".into(),
            name: "Test server".into(),
            description: "Сервер для проверки сборок".into(),
            icon_url: None,
            minecraft_version: "1.12.2".into(),
            version: "0.9.0".into(),
            main_server: false,
        },
    ]
}

pub fn mock_settings() -> SettingsState {
    let child = ModEntry {
        id: "com.example:minimap-addon".into(),
        name: "Minimap Addon".into(),
        version: "1.2.0".into(),
        enabled: true,
        required: false,
        ..Default::default()
    };
    SettingsState {
        accounts: vec![AccountInfo {
            uuid: "018f0b5e-363a-743c-8d4b-25b2cce3d931".into(),
            display_name: "Notch".into(),
            user_login: "taranovegor".into(),
        }],
        profiles: vec![
            ProfileInfo { id: "018f0b5e363a743c8d4b25b2cce3d931".into(), name: "Notch".into(), selected: true },
            ProfileInfo { id: "6c9e0b1e7a2b4c1d9f00aa11bb22cc33".into(), name: "Jeb".into(), selected: false },
        ],
        game: GameState { width: "854".into(), height: "480".into(), fullscreen: false, auto_connect: true },
        required_mods: vec![ModEntry {
            id: "net.minecraftforge:forge".into(),
            name: "Forge".into(),
            version: "47.2.0".into(),
            enabled: true,
            required: true,
            ..Default::default()
        },
        // In the distribution and the registry: one row, from the registry.
        ModEntry {
            id: "maven.modrinth:iris".into(),
            name: "Iris Shaders".into(),
            version: "1.6.17".into(),
            enabled: true,
            required: true,
            project_id: Some("YL57xq9U".into()),
            ..Default::default()
        },
        ModEntry {
            id: "maven.modrinth:cloth-config".into(),
            name: "Cloth Config API".into(),
            version: "11.1.136".into(),
            enabled: true,
            required: true,
            project_id: Some("9s6osm5g".into()),
            dependency: true,
            ..Default::default()
        }],
        optional_mods: vec![
            ModEntry {
                id: "com.example:minimap".into(),
                name: "Minimap".into(),
                version: "24.1.0".into(),
                enabled: true,
                required: false,
                children: vec![child],
                ..Default::default()
            },
            ModEntry {
                id: "com.example:shaders-helper".into(),
                name: "Shaders Helper".into(),
                version: "2.0.3".into(),
                enabled: false,
                required: false,
                ..Default::default()
            },
        ],
        shaders: ShaderpackState {
            options: vec!["BSL_v8.2.zip".into(), "Complementary.zip".into()],
            selected: Some("BSL_v8.2.zip".into()),
        },
        java: JavaState {
            min_ram: 3.0,
            max_ram: 4.0,
            range_min: 3.0,
            range_max: 12.0,
            total_gb: 15.3,
            available_gb: 9.8,
            executable: "/usr/lib/jvm/java-17-openjdk/bin/java".into(),
            exec_info: JavaExecInfo::Valid { version: "17.0.9".into(), vendor: "Eclipse Adoptium".into() },
            jvm_options: "-XX:+UseG1GC -Dfml.ignoreInvalidMinecraftCertificates=true".into(),
            major: 17,
            path_suffix: if cfg!(windows) { "bin\\javaw.exe" } else { "bin/java" }.into(),
            options_url:
                "https://docs.oracle.com/en/java/javase/17/docs/specs/man/java.html#extra-options-for-java".into(),
        },
        launcher: LauncherSettings {
            app_version: cgnml_core::VERSION.into(),
            prerelease: false,
            data_dir: "/home/user/.cgnml".into(),
        },
    }
}

fn dialog_no_java() -> DialogSpec {
    DialogSpec {
        kind: DialogKind::NoJava,
        title: strings::js("landing.systemScan.noCompatibleJava"),
        description: strings::js_with("landing.systemScan.installJavaMessage", &[("major", "17")]),
        acknowledge: strings::js("landing.systemScan.installJava"),
        dismiss: Some(strings::js("landing.systemScan.installJavaManually")),
        dim: true,
    }
}

impl Backend for MockBackend {
    fn connect(&self, sink: EventSink) {
        *self.sink.lock().unwrap() = Some(sink.clone());
        let scenario = self.scenario.clone();
        let modrinth = self.modrinth.clone();
        thread::spawn(move || {
            let send = |e: UiEvent| sink(e);
            send(UiEvent::SetServers {
                servers: mock_servers(),
                selected: Some("main-1.20.1".into()),
            });
            // No network in the demo: a local file only when asked for.
            send(UiEvent::Background(
                std::env::var_os("CGNML_UI_BG").map(Into::into),
            ));
            send(UiEvent::SetServerStatus(ServerStatus::Online {
                online: 42,
                max: 200,
            }));
            send(UiEvent::SettingsLoaded(Box::new(mock_settings())));
            send(mock_overview(modrinth.lock().unwrap().installed.clone()));
            if let Ok(tab) = std::env::var("CGNML_UI_TAB") {
                let tab = match tab.as_str() {
                    "minecraft" => SettingsTab::Minecraft,
                    "mods" => SettingsTab::Mods,
                    "java" => SettingsTab::Java,
                    "launcher" => SettingsTab::Launcher,
                    _ => SettingsTab::Account,
                };
                send(UiEvent::SetSettingsTab(tab));
            }
            thread::sleep(Duration::from_millis(1500));
            match scenario.as_str() {
                "splash" => {}
                "fatal" => {
                    send(UiEvent::ShowDialog(DialogSpec {
                        kind: DialogKind::FatalStartup,
                        title: strings::js("uibinder.startup.fatalErrorTitle"),
                        description: strings::js("uibinder.startup.fatalErrorMessage"),
                        acknowledge: strings::js("uibinder.startup.closeButton"),
                        dismiss: None,
                        dim: false,
                    }));
                }
                "login" => send(UiEvent::Ready(View::LoginOptions)),
                "waiting" => send(UiEvent::Ready(View::Waiting)),
                "flow" => {
                    // Startup -> waiting for the website login -> landing.
                    send(UiEvent::Ready(View::Waiting));
                    thread::sleep(Duration::from_millis(3000));
                    send(UiEvent::SetUser(Some(mock_user())));
                    send(UiEvent::SetView(View::Landing));
                }
                other => {
                    send(UiEvent::SetUser(Some(mock_user())));
                    send(UiEvent::Ready(if other == "settings" {
                        View::Settings
                    } else {
                        View::Landing
                    }));
                    match other {
                        "busy" => send(UiEvent::SetLaunch(LaunchState::Busy {
                            percent: 42,
                            text: strings::js("landing.dlAsync.downloadingFiles"),
                        })),
                        "running" => send(UiEvent::SetLaunch(LaunchState::Running)),
                        "offline" => send(UiEvent::SetOffline(true)),
                        "servers" => send(UiEvent::ShowServerSelect),
                        "dialog" => send(UiEvent::ShowDialog(dialog_no_java())),
                        "gate" => send(UiEvent::ShowDialog(DialogSpec {
                            kind: DialogKind::VersionGate,
                            title: "Нужно обновление".into(),
                            description: "Эта версия лаунчера больше не поддерживается.<br>Минимальная версия: 0.16.0".into(),
                            acknowledge: "Обновить".into(),
                            dismiss: Some("Закрыть".into()),
                            dim: true,
                        })),
                        "update" | "update-prerelease" => {
                            send(UiEvent::SetUpdate(UpdateState::Ready {
                                version: "1.0.1".into(),
                                prerelease: other == "update-prerelease",
                            }));
                        }
                        "update-downloading" => send(UiEvent::SetUpdate(UpdateState::Downloading {
                            version: "1.0.1".into(),
                            percent: 42,
                        })),
                        "update-installing" => send(UiEvent::SetUpdate(UpdateState::Installing)),
                        "update-failed" => send(UiEvent::SetUpdate(UpdateState::Failed)),
                        "update-blocked-by-game" => {
                            send(UiEvent::SetUpdate(UpdateState::Ready {
                                version: "1.0.1".into(),
                                prerelease: false,
                            }));
                            send(UiEvent::SetLaunch(LaunchState::Running));
                        }
                        _ => {}
                    }
                }
            }
        });
    }

    fn dispatch(&self, action: UiAction) {
        match action {
            UiAction::LoginWithWebsite => {
                let Some(sink) = self.sink() else { return };
                thread::spawn(move || {
                    thread::sleep(Duration::from_secs(3));
                    sink(UiEvent::SetUser(Some(mock_user())));
                    sink(UiEvent::SetView(View::Landing));
                });
            }
            UiAction::Launch => {
                if self.scenario == "running" {
                    return;
                }
                let Some(sink) = self.sink() else { return };
                thread::spawn(move || {
                    let steps = [
                        ("landing.dlAsync.validatingFileIntegrity", 0, 100, 5),
                        ("landing.dlAsync.downloadingFiles", 0, 100, 10),
                    ];
                    for (key, from, to, step) in steps {
                        let mut p = from;
                        while p <= to {
                            sink(UiEvent::SetLaunch(LaunchState::Busy {
                                percent: p,
                                text: strings::js(key),
                            }));
                            thread::sleep(Duration::from_millis(120));
                            p += step;
                        }
                    }
                    sink(UiEvent::SetLaunch(LaunchState::Busy {
                        percent: 100,
                        text: strings::js("landing.dlAsync.doneEnjoyServer"),
                    }));
                    thread::sleep(Duration::from_secs(2));
                    sink(UiEvent::SetLaunch(LaunchState::Idle));
                    sink(UiEvent::ShowDialog(dialog_no_java()));
                });
            }
            UiAction::OpenSettings => self.emit(UiEvent::SettingsLoaded(Box::new(mock_settings()))),
            UiAction::ModrinthSearch { query, seq } => {
                let Some(sink) = self.sink() else { return };
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(300));
                    let needle = query.to_lowercase();
                    let hits = mock_catalogue()
                        .into_iter()
                        .filter(|h| h.title.to_lowercase().contains(&needle))
                        .collect();
                    sink(UiEvent::ModrinthResults { seq, hits });
                });
            }
            UiAction::ModrinthInstall(id) | UiAction::ModrinthUpdate(id) => {
                let Some(sink) = self.sink() else { return };
                let state = self.modrinth.clone();
                thread::spawn(move || {
                    let title = mock_catalogue()
                        .into_iter()
                        .find(|h| h.project_id == id)
                        .map(|h| h.title)
                        .unwrap_or_else(|| id.clone());
                    for percent in (0..=100).step_by(10) {
                        sink(UiEvent::ModrinthProgress(Some(ModrinthProgress {
                            label: format!("{title}.jar"),
                            percent,
                        })));
                        thread::sleep(Duration::from_millis(150));
                    }
                    let mut st = state.lock().unwrap();
                    match st.installed.iter_mut().find(|e| e.project_id == id) {
                        Some(e) => e.update = None,
                        None => st.installed.push(ManagedModEntry {
                            project_id: id,
                            title,
                            version: "1.0.0".into(),
                            enabled: true,
                            dependency: false,
                            server: false,
                            modified: false,
                            update: None,
                            dependents: vec![],
                            icon_url: None,
                        }),
                    }
                    let installed = st.installed.clone();
                    drop(st);
                    sink(UiEvent::ModrinthProgress(None));
                    sink(mock_overview(installed));
                });
            }
            UiAction::ModrinthUninstall(id) => {
                let installed = {
                    let mut st = self.modrinth.lock().unwrap();
                    st.installed.retain(|e| e.project_id != id);
                    st.installed.clone()
                };
                self.emit(mock_overview(installed));
            }
            UiAction::Dialog {
                kind: DialogKind::NoJava,
                button,
            } => {
                let spec = if button == DialogButton::Dismiss {
                    DialogSpec {
                        kind: DialogKind::JavaRequired,
                        title: strings::js("landing.systemScan.javaRequired"),
                        description: strings::js_with(
                            "landing.systemScan.javaRequiredMessage",
                            &[("major", "17")],
                        ),
                        acknowledge: strings::js("landing.systemScan.javaRequiredDismiss"),
                        dismiss: Some(strings::js("landing.systemScan.javaRequiredCancel")),
                        dim: true,
                    }
                } else {
                    return;
                };
                self.emit(UiEvent::ShowDialog(spec));
            }
            UiAction::SelectServer(id) => {
                self.emit(UiEvent::SetServers {
                    servers: mock_servers(),
                    selected: Some(id),
                });
            }
            UiAction::SwitchProfile(_) | UiAction::CheckConnection => {}
            UiAction::Logout(_) => self.emit(UiEvent::SetView(View::LoginOptions)),
            UiAction::ValidateJava(path) => self.emit(UiEvent::JavaExecInfo {
                path: path.display().to_string(),
                info: JavaExecInfo::Valid {
                    version: "21.0.1".into(),
                    vendor: "Mock".into(),
                },
            }),
            _ => {}
        }
    }
}

/// The account of the mock backend.
fn mock_user() -> AccountInfo {
    AccountInfo {
        uuid: "018f0b5e-363a-743c-8d4b-25b2cce3d931".into(),
        display_name: "Notch".into(),
        user_login: "taranovegor".into(),
    }
}
