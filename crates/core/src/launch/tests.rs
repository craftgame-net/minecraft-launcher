use std::path::Path;

use serde_json::json;

use super::*;
use crate::config::{G1_JVM_OPTIONS, ModSetting, is_mod_enabled};
use crate::distribution::Distribution;

fn account() -> Account {
    Account {
        kind: "mojang".into(),
        access_token: "tok".into(),
        uuid: " uuid-1 ".into(),
        username: "steve".into(),
        display_name: " Steve ".into(),
        user_login: String::new(),
        auth_host: "ygg.mc.craftgame.net".into(),
        extra: Default::default(),
    }
}

fn java(ram: &str, options: &[&str]) -> JavaConfig {
    JavaConfig {
        min_ram: ram.into(),
        max_ram: ram.into(),
        executable: Some("/usr/bin/java".into()),
        jvm_options: options.iter().map(|s| s.to_string()).collect(),
        extra: Default::default(),
    }
}

fn server(d: &Path, server: serde_json::Value) -> Server {
    let index = json!({ "servers": [server] });
    let dist = Distribution::from_value(index, &d.join("common"), &d.join("instances")).unwrap();
    dist.servers.into_iter().next().unwrap()
}

fn context(
    data_dir: &Path,
    server: Server,
    vanilla: serde_json::Value,
    loader: serde_json::Value,
    java: JavaConfig,
) -> LaunchContext {
    LaunchContext {
        server,
        vanilla: VersionJson::from_value(vanilla).unwrap(),
        mod_loader: VersionJson::from_value(loader).unwrap(),
        account: account(),
        java,
        game: GameSettings::default(),
        mod_config: ModMap::new(),
        data_dir: data_dir.to_path_buf(),
        launcher_version: "0.15.12".into(),
        platform: "linux".into(),
        arch: "x64".into(),
        native_dir: PathBuf::from("/tmp/WCNatives/9c1d"),
        dock_icon: None,
    }
}

fn split(s: &str) -> Vec<String> {
    s.split_whitespace().map(str::to_owned).collect()
}

const CMS: [&str; 4] = [
    "-XX:+UseConcMarkSweepGC",
    "-XX:+CMSIncrementalMode",
    "-XX:-UseAdaptiveSizePolicy",
    "-Xmn128M",
];

fn forge_1_12_2(d: &Path) -> LaunchContext {
    let server = server(
        d,
        json!({
            "id": "cgn-1.12.2", "minecraftVersion": "1.12.2", "autoconnect": true,
            "address": "mc.craftgame.net:25565",
            "modules": [
                {"id": "net.minecraftforge:forge:1.12.2-14.23.5.2847", "type": "ForgeHosted",
                 "subModules": [{"id": "net.minecraft:launchwrapper:1.12", "type": "Library"}]},
                {"id": "com.example:mod:1.0", "type": "ForgeMod"}
            ]
        }),
    );
    let vanilla = json!({
        "id": "1.12.2", "type": "release", "assets": "1.12", "mainClass": "net.minecraft.client.main.Main",
        "minecraftArguments": "--username ${auth_player_name}",
        "libraries": [
            {"name": "com.google.guava:guava:21.0", "downloads": {"artifact": {"path": "com/google/guava/guava/21.0/guava-21.0.jar"}}},
            {"name": "org.lwjgl.lwjgl:lwjgl-platform:2.9.4-nightly-20150209",
             "natives": {"linux": "natives-linux", "osx": "natives-osx", "windows": "natives-windows"},
             "downloads": {"classifiers": {"natives-linux": {"path": "org/lwjgl/lwjgl/lwjgl-platform/2.9.4-nightly-20150209/lwjgl-platform-2.9.4-nightly-20150209-natives-linux.jar"}}},
             "extract": {"exclude": ["META-INF/"]}}
        ]
    });
    let loader = json!({
        "id": "1.12.2-forge-14.23.5.2847",
        "mainClass": "net.minecraft.launchwrapper.Launch",
        "minecraftArguments": "--username ${auth_player_name} --version ${version_name} --gameDir ${game_directory} --assetsDir ${assets_root} --assetIndex ${assets_index_name} --uuid ${auth_uuid} --accessToken ${auth_access_token} --userType ${user_type} --tweakClass net.minecraftforge.fml.common.launcher.FMLTweaker --versionType Forge"
    });
    context(d, server, vanilla, loader, java("4G", &CMS))
}

#[cfg(unix)]
#[test]
fn golden_forge_1_12_2() {
    let d = Path::new("/home/u/.cgnml");
    let ctx = forge_1_12_2(d);
    let plan = build_launch_plan(&ctx);
    let l = "/home/u/.cgnml/common/libraries";
    let expected = split(&format!(
        "-cp /home/u/.cgnml/common/versions/1.12.2/1.12.2.jar:{l}/com/google/guava/guava/21.0/guava-21.0.jar:\
         {l}/net/minecraftforge/forge/1.12.2-14.23.5.2847/forge-1.12.2-14.23.5.2847.jar:\
         {l}/net/minecraft/launchwrapper/1.12/launchwrapper-1.12.jar \
         -Xmx4G -Xms4G {} -Djava.library.path=/tmp/WCNatives/9c1d net.minecraft.launchwrapper.Launch \
         --username Steve --version cgn-1.12.2 --gameDir /home/u/.cgnml/instances/cgn-1.12.2 \
         --assetsDir /home/u/.cgnml/common/assets --assetIndex 1.12 --uuid uuid-1 --accessToken tok --userType mojang \
         --tweakClass net.minecraftforge.fml.common.launcher.FMLTweaker --versionType Forge \
         --server mc.craftgame.net --port 25565 --width 1280 --height 720 \
         --modListFile absolute:/home/u/.cgnml/instances/cgn-1.12.2/forgeModList.json",
        CMS.join(" ")
    ));
    assert_eq!(plan.args, expected);
    assert_eq!(plan.executable, Some(PathBuf::from("/usr/bin/java")));
    assert_eq!(
        plan.game_dir,
        PathBuf::from("/home/u/.cgnml/instances/cgn-1.12.2")
    );
    assert_eq!(
        plan.files,
        [(
            PathBuf::from("/home/u/.cgnml/instances/cgn-1.12.2/forgeModList.json"),
            "{\n    \"repositoryRoot\": \"absolute:/home/u/.cgnml/common/modstore\",\n    \"modRef\": [\n        \"com.example:mod:1.0\"\n    ]\n}"
                .to_string()
        )]
    );
    assert_eq!(plan.natives.len(), 1);
    assert_eq!(plan.natives[0].1, PathBuf::from("/tmp/WCNatives/9c1d"));
    assert!(!plan.natives[0].0.flatten);
}

fn forge_1_20_1(d: &Path) -> LaunchContext {
    let server = server(
        d,
        json!({
            "id": "cgn-forge", "minecraftVersion": "1.20.1", "autoconnect": true,
            "address": "mc.craftgame.net",
            "modules": [
                {"id": "net.minecraftforge:forge:1.20.1-47.2.0:universal", "type": "ForgeHosted",
                 "subModules": [
                    {"id": "1.20.1-forge-47.2.0", "type": "VersionManifest"},
                    {"id": "com.google.guava:guava:32.1.2-jre", "type": "Library"},
                    {"id": "cpw.mods:bootstraplauncher:1.1.2", "type": "Library"}
                 ]},
                {"id": "net.authlib:authlib-injector", "type": "Library"},
                {"id": "com.example:mymod:1.0", "type": "ForgeMod"}
            ]
        }),
    );
    let vanilla = json!({
        "id": "1.20.1", "type": "release", "assets": "5", "mainClass": "net.minecraft.client.main.Main",
        "arguments": {
            "game": [
                "--username", "${auth_player_name}", "--version", "${version_name}", "--gameDir", "${game_directory}",
                "--assetsDir", "${assets_root}", "--assetIndex", "${assets_index_name}", "--uuid", "${auth_uuid}",
                "--accessToken", "${auth_access_token}", "--clientId", "${clientid}", "--xuid", "${auth_xuid}",
                "--userType", "${user_type}", "--versionType", "${version_type}",
                {"rules": [{"action": "allow", "features": {"is_demo_user": true}}], "value": "--demo"},
                {"rules": [{"action": "allow", "features": {"has_custom_resolution": true}}],
                 "value": ["--width", "${resolution_width}", "--height", "${resolution_height}"]},
                {"rules": [{"action": "allow", "features": {"has_quick_plays_support": true}}], "value": ["--quickPlayPath", "${quickPlayPath}"]},
                {"rules": [{"action": "allow", "features": {"is_quick_play_multiplayer": true}}], "value": ["--quickPlayMultiplayer", "${quickPlayMultiplayer}"]}
            ],
            "jvm": [
                {"rules": [{"action": "allow", "os": {"name": "osx"}}], "value": ["-XstartOnFirstThread"]},
                {"rules": [{"action": "allow", "os": {"name": "windows"}}],
                 "value": "-XX:HeapDumpPath=MojangTricksIntelDriversForPerformance_javaw.exe_minecraft.exe.heapdump"},
                {"rules": [{"action": "allow", "os": {"name": "windows", "version": "^10\\."}}], "value": ["-Dos.name=Windows 10", "-Dos.version=10.0"]},
                {"rules": [{"action": "allow", "os": {"arch": "x86"}}], "value": "-Xss1M"},
                "-Djava.library.path=${natives_directory}",
                "-Djna.tmpdir=${natives_directory}",
                "-Dorg.lwjgl.system.SharedLibraryExtractPath=${natives_directory}",
                "-Dio.netty.native.workdir=${natives_directory}",
                "-Dminecraft.launcher.brand=${launcher_name}",
                "-Dminecraft.launcher.version=${launcher_version}",
                "-cp", "${classpath}"
            ]
        },
        "libraries": [
            {"name": "com.google.guava:guava:31.1-jre", "downloads": {"artifact": {"path": "com/google/guava/guava/31.1-jre/guava-31.1-jre.jar"}}},
            {"name": "org.lwjgl:lwjgl:3.3.1", "downloads": {"artifact": {"path": "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1.jar"}}},
            {"name": "org.lwjgl:lwjgl:3.3.1:natives-linux", "downloads": {"artifact": {"path": "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1-natives-linux.jar"}},
             "rules": [{"action": "allow", "os": {"name": "linux"}}]},
            {"name": "org.lwjgl:lwjgl:3.3.1:natives-windows", "downloads": {"artifact": {"path": "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1-natives-windows.jar"}},
             "rules": [{"action": "allow", "os": {"name": "windows"}}]}
        ]
    });
    let loader = json!({
        "id": "1.20.1-forge-47.2.0",
        "mainClass": "cpw.mods.bootstraplauncher.BootstrapLauncher",
        "arguments": {
            "game": ["--launchTarget", "forgeclient", "--fml.forgeVersion", "47.2.0", "--fml.mcVersion", "1.20.1",
                     "--fml.forgeGroup", "net.minecraftforge", "--fml.mcpVersion", "20230612.114412"],
            "jvm": ["-Djava.net.preferIPv6Addresses=system",
                    "-DignoreList=bootstraplauncher,forge-,${version_name}.jar",
                    "-DlibraryDirectory=${library_directory}",
                    "-p", "${library_directory}/cpw/mods/bootstraplauncher/1.1.2/bootstraplauncher-1.1.2.jar${classpath_separator}${library_directory}/cpw/mods/securejarhandler/2.1.10/securejarhandler-2.1.10.jar",
                    "--add-modules", "ALL-MODULE-PATH"]
        }
    });
    context(d, server, vanilla, loader, java("4096M", &G1_JVM_OPTIONS))
}

#[cfg(unix)]
#[test]
fn golden_forge_1_20_1() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let jar = d.join(
        "common/libraries/net/authlib/authlib-injector/undefined/authlib-injector-undefined.jar",
    );
    std::fs::create_dir_all(jar.parent().unwrap()).unwrap();
    std::fs::write(&jar, "").unwrap();
    let ctx = forge_1_20_1(d);
    let plan = build_launch_plan(&ctx);
    let d = d.display();
    let l = format!("{d}/common/libraries");
    let n = "/tmp/WCNatives/9c1d";
    let mut expected = split(&format!(
        "-Djava.library.path={n} -Djna.tmpdir={n} -Dorg.lwjgl.system.SharedLibraryExtractPath={n} \
         -Dio.netty.native.workdir={n} -Dminecraft.launcher.brand=CraftGameLauncher -Dminecraft.launcher.version=0.15.12 \
         -cp {l}/com/google/guava/guava/32.1.2-jre/guava-32.1.2-jre.jar:{l}/org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1.jar:\
         {l}/net/minecraftforge/forge/1.20.1-47.2.0/forge-1.20.1-47.2.0-universal.jar:\
         {l}/cpw/mods/bootstraplauncher/1.1.2/bootstraplauncher-1.1.2.jar:\
         {l}/net/authlib/authlib-injector/undefined/authlib-injector-undefined.jar \
         -Djava.net.preferIPv6Addresses=system -DignoreList=bootstraplauncher,forge-,1.20.1-forge-47.2.0.jar \
         -DlibraryDirectory={l} \
         -p {l}/cpw/mods/bootstraplauncher/1.1.2/bootstraplauncher-1.1.2.jar:{l}/cpw/mods/securejarhandler/2.1.10/securejarhandler-2.1.10.jar \
         --add-modules ALL-MODULE-PATH -Xmx4096M -Xms4096M {} \
         -javaagent:{l}/net/authlib/authlib-injector/undefined/authlib-injector-undefined.jar=https://ygg.mc.craftgame.net/authlib-injector \
         -Dminecraft.api.env=custom \
         -Dminecraft.api.auth.host=https://ygg.mc.craftgame.net/authlib-injector/authserver \
         -Dminecraft.api.account.host=https://ygg.mc.craftgame.net/authlib-injector/api \
         -Dminecraft.api.session.host=https://ygg.mc.craftgame.net/authlib-injector/sessionserver \
         -Dminecraft.api.services.host=https://ygg.mc.craftgame.net/authlib-injector/minecraftservices \
         cpw.mods.bootstraplauncher.BootstrapLauncher \
         --username Steve --version cgn-forge --gameDir {d}/instances/cgn-forge --assetsDir {d}/common/assets \
         --assetIndex 5 --uuid uuid-1 --accessToken tok --clientId CLIENTID --xuid XUID --userType mojang --versionType release \
         --width 1280 --height 720 --quickPlayMultiplayer mc.craftgame.net:25565 \
         --launchTarget forgeclient --fml.forgeVersion 47.2.0 --fml.mcVersion 1.20.1 --fml.forgeGroup net.minecraftforge \
         --fml.mcpVersion 20230612.114412 \
         --fml.mavenRoots ../../common/modstore --fml.modLists {d}/instances/cgn-forge/forgeMods.list",
        G1_JVM_OPTIONS.join(" ")
    ));
    // The placeholders become empty values.
    for a in &mut expected {
        if a == "CLIENTID" || a == "XUID" {
            a.clear();
        }
    }
    assert_eq!(plan.args, expected);
    assert_eq!(
        plan.files,
        [(
            PathBuf::from(format!("{d}/instances/cgn-forge/forgeMods.list")),
            "com.example:mymod:1.0".to_string()
        )]
    );
    assert_eq!(plan.natives.len(), 1);
    assert_eq!(
        plan.natives[0].0.jar,
        PathBuf::from(format!(
            "{l}/org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1-natives-linux.jar"
        ))
    );
    assert!(plan.natives[0].0.flatten);

    let redacted = plan.redacted_args();
    let at = redacted.iter().position(|a| a == "--accessToken").unwrap();
    assert_eq!(redacted[at + 1], "***");
    assert_eq!(plan.args[at + 1], "tok");
}

#[test]
fn modern_variants_per_os_and_fullscreen() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = forge_1_20_1(tmp.path());
    ctx.game.fullscreen = true;
    ctx.platform = "win32".into();
    let args = build_launch_plan(&ctx).args;
    assert!(args.contains(&"-XX:HeapDumpPath=MojangTricksIntelDriversForPerformance_javaw.exe_minecraft.exe.heapdump".to_string()));
    assert!(!args.iter().any(|a| a.starts_with("-Dos.name")));
    assert!(!args.contains(&"-XstartOnFirstThread".to_string()));
    let fs = args.iter().position(|a| a == "--fullscreen").unwrap();
    assert_eq!(args[fs + 1], "true");
    assert!(!args.contains(&"--width".to_string()));
    let cp = &args[args.iter().position(|a| a == "-cp").unwrap() + 1];
    assert!(cp.contains(';'));
    // No authlib-injector jar on disk: no agent, the API properties stay.
    assert!(!args.iter().any(|a| a.starts_with("-javaagent:")));
    assert!(args.contains(&"-Dminecraft.api.env=custom".to_string()));

    ctx.platform = "darwin".into();
    ctx.dock_icon = Some("/app/minecraft.icns".into());
    let args = build_launch_plan(&ctx).args;
    assert_eq!(args[0], "-XstartOnFirstThread");
    let xmx = args.iter().position(|a| a.starts_with("-Xmx")).unwrap();
    assert_eq!(args[xmx - 2], "-Xdock:name=CraftGameLauncher");
    assert_eq!(args[xmx - 1], "-Xdock:icon=/app/minecraft.icns");
}

#[test]
fn fabric_uses_the_version_jar_and_add_mods() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = forge_1_20_1(tmp.path());
    ctx.server.minecraft_version = "26.3".into();
    ctx.vanilla.id = "26.3".into();
    ctx.server.modules = server(
        tmp.path(),
        json!({
            "id": "cgn-forge", "minecraftVersion": "26.3", "address": "h",
            "modules": [
                {"id": "net.fabricmc:fabric-loader:0.20.1", "type": "Fabric"},
                {"id": "net.fabricmc:fabric-api:0.165.0", "type": "FabricMod"}
            ]
        }),
    )
    .modules;
    let api_jar = ctx.server.modules[1].path.clone();
    if let Some(a) = ctx.vanilla.arguments.as_mut() {
        a.jvm.push(json!("--sun-misc-unsafe-memory-access=allow"));
    }
    let plan = build_launch_plan(&ctx);
    let cp = &plan.args[plan.args.iter().position(|a| a == "-cp").unwrap() + 1];
    assert!(
        cp.starts_with(
            &tmp.path()
                .join("common")
                .join("versions")
                .join("26.3")
                .join("26.3.jar")
                .display()
                .to_string()
        )
    );
    assert!(!plan.args.iter().any(|a| a.starts_with("--sun-misc-")));
    let list = ctx.forge_mod_list_file();
    assert_eq!(
        plan.args[plan.args.len() - 2..],
        [
            "--fabric.addMods".to_string(),
            format!("@{}", list.display())
        ]
    );
    assert_eq!(plan.files, [(list, api_jar.display().to_string())]);
}

#[test]
fn liteloader_on_legacy_forge() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = forge_1_12_2(tmp.path());
    let ll = server(
        tmp.path(),
        json!({
            "id": "cgn-1.12.2", "minecraftVersion": "1.12.2", "address": "h",
            "modules": [{"id": "com.mumfrey:liteloader:1.12.2", "type": "LiteLoader",
                         "subModules": [{"id": "g:litemod:1@litemod", "type": "LiteMod"}]}]
        }),
    )
    .modules
    .remove(0);
    let ll_path = ll.path.clone();
    std::fs::create_dir_all(ll_path.parent().unwrap()).unwrap();
    std::fs::write(&ll_path, "").unwrap();
    ctx.server.modules.push(ll);
    let plan = build_launch_plan(&ctx);
    let main = plan
        .args
        .iter()
        .position(|a| a == "net.minecraft.launchwrapper.Launch")
        .unwrap();
    assert_eq!(
        plan.args[main + 1..main + 3],
        [
            "--tweakClass".to_string(),
            "com.mumfrey.liteloader.launch.LiteLoaderTweaker".into()
        ]
    );
    let repo = plan.args.iter().position(|a| a == "--modRepo").unwrap();
    assert_eq!(
        plan.args[repo + 1],
        ctx.liteloader_mod_list_json().display().to_string()
    );
    let cp = &plan.args[1];
    // Not `split(':')`: Windows drive letters contain colons.
    let sep = classpath_separator(&ctx.platform);
    assert!(cp.contains(&format!("{sep}{}", ll_path.display())));
    assert_eq!(plan.files.len(), 2);
    assert!(plan.files[1].1.contains("\"g:litemod:1@litemod\""));
}

#[test]
fn old_forge_uses_a_bare_mod_list_name() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = forge_1_12_2(tmp.path());
    ctx.server.minecraft_version = "1.7.10".into();
    ctx.mod_loader.id = "1.7.10-forge-10.13.4.1614".into();
    let plan = build_launch_plan(&ctx);
    assert_eq!(plan.args.last().unwrap(), "forgeModList.json");
    let root = ctx.common_dir().join("modstore").display().to_string();
    assert!(plan.files[0].1.contains(&format!(
        "\"repositoryRoot\": {}",
        serde_json::to_string(&root).unwrap()
    )));
}

#[test]
fn process_builder_statics() {
    assert_eq!(classpath_separator("win32"), ";");
    assert_eq!(classpath_separator("linux"), ":");
    assert_eq!(classpath_separator("darwin"), ":");
    assert!(is_mod_enabled(None, None));
    assert!(is_mod_enabled(Some(&ModSetting::Enabled(true)), None));
    assert!(!is_mod_enabled(Some(&ModSetting::Enabled(false)), None));
    let nested = |value| ModSetting::Nested {
        value,
        mods: ModMap::new(),
    };
    assert!(!is_mod_enabled(Some(&nested(Some(false))), None));
    assert!(is_mod_enabled(Some(&nested(Some(true))), None));
    assert!(is_mod_enabled(Some(&nested(None)), None));
    assert!(!is_mod_enabled(None, Some(false)));
    assert!(is_mod_enabled(None, Some(true)));
}

#[test]
fn auto_connect_uses_quick_play_on_1_20() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = forge_1_12_2(tmp.path());
    ctx.server.hostname = "h".into();
    ctx.server.minecraft_version = "1.20.6".into();
    assert_eq!(
        auto_connect_args(&ctx),
        ["--quickPlayMultiplayer", "h:25565"]
    );
    ctx.server.minecraft_version = "1.12.2".into();
    assert_eq!(
        auto_connect_args(&ctx),
        ["--server", "h", "--port", "25565"]
    );
    ctx.game.auto_connect = false;
    assert!(auto_connect_args(&ctx).is_empty());
    ctx.game.auto_connect = true;
    ctx.server.autoconnect = false;
    assert!(auto_connect_args(&ctx).is_empty());
}

#[test]
fn legacy_arguments_without_libraries_are_stable() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = forge_1_12_2(tmp.path());
    ctx.vanilla.libraries.clear();
    ctx.mod_loader.main_class = "MainClass".into();
    let first = build_launch_plan(&ctx).args;
    assert_eq!(first[0], "-cp");
    assert!(first.iter().any(|a| a.starts_with("-Djava.library.path=")));
    assert!(first.contains(&"MainClass".to_string()));
    assert_eq!(build_launch_plan(&ctx).args, first);
}

#[test]
fn native_dir_is_random_hex_under_wcnatives() {
    let a = new_native_dir();
    let b = new_native_dir();
    assert_ne!(a, b);
    assert_eq!(a.parent().unwrap().file_name().unwrap(), "WCNatives");
    let name = a.file_name().unwrap().to_str().unwrap();
    assert_eq!(name.len(), 32);
    assert!(name.chars().all(|c| c.is_ascii_hexdigit()));
}

#[test]
fn endpoints_used_by_the_launch() {
    let host = "ygg.mc.craftgame.net";
    assert_eq!(
        crate::endpoints::authlib_injector_url(host),
        "https://ygg.mc.craftgame.net/authlib-injector"
    );
    assert_eq!(
        crate::endpoints::auth_url(host),
        "https://ygg.mc.craftgame.net/auth"
    );
}

/// 26.x JVM arguments point `java.library.path` into `${natives_directory}/java`:
/// natives must be extracted there, not into the filesystem root (`/java`, `C:\java`).
#[test]
fn natives_go_into_the_java_library_path_subfolder() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = forge_1_20_1(tmp.path());
    let jvm = &mut ctx.vanilla.arguments.as_mut().unwrap().jvm;
    for item in jvm.iter_mut() {
        if let Some(s) = item
            .as_str()
            .filter(|s| s.starts_with("-Djava.library.path="))
        {
            *item = json!(format!("{s}/java"));
        }
    }
    let plan = build_launch_plan(&ctx);
    let dir = ctx.native_dir.join("java");
    assert!(!plan.natives.is_empty());
    assert!(
        plan.natives.iter().all(|(_, d)| *d == dir),
        "{:?}",
        plan.natives
    );
    let lib = plan
        .args
        .iter()
        .find_map(|a| a.strip_prefix("-Djava.library.path="))
        .unwrap();
    assert_eq!(lib, format!("{}/java", ctx.native_dir.display()));
}
