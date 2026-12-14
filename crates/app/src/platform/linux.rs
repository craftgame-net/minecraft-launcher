//! Linux: user-level `.desktop` file and `xdg-mime` default handler.

use std::path::{Path, PathBuf};
use std::process::Command;

pub const DESKTOP_FILE: &str = "craftgame-launcher.desktop";
const MIME: &str = "x-scheme-handler/cgnml";

/// Quotes an `Exec` argument per the Desktop Entry spec.
fn quote_exec(path: &str) -> String {
    let path = path.replace('%', "%%");
    let needs = path.chars().any(|c| " \t\n\"'\\><~|&;$*?#()`".contains(c));
    if !needs {
        return path;
    }
    let mut out = String::from("\"");
    for c in path.chars() {
        if "\"`$\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

pub fn desktop_entry(exe: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=CraftGame Launcher\n\
         Comment=CraftGame.net Minecraft launcher\n\
         Exec={} %U\n\
         Icon=craftgame-launcher\n\
         Terminal=false\n\
         Categories=Game;\n\
         StartupWMClass=craftgame-launcher\n\
         MimeType={MIME};\n",
        quote_exec(&exe.to_string_lossy())
    )
}

fn applications_dir() -> Option<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share"))
        })?;
    Some(data.join("applications"))
}

fn query_default() -> Option<String> {
    let out = Command::new("xdg-mime")
        .args(["query", "default", MIME])
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

pub fn register() -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let dir = applications_dir()
        .ok_or_else(|| std::io::Error::other("neither XDG_DATA_HOME nor HOME is set"))?;
    let file = dir.join(DESKTOP_FILE);
    let content = desktop_entry(&exe);
    let changed = std::fs::read_to_string(&file).ok().as_deref() != Some(content.as_str());
    if changed {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&file, &content)?;
        // Best effort: refreshes the MIME cache; the tool may be missing.
        let _ = Command::new("update-desktop-database").arg(&dir).status();
    }
    if changed || query_default().as_deref() != Some(DESKTOP_FILE) {
        let status = Command::new("xdg-mime")
            .args(["default", DESKTOP_FILE, MIME])
            .status()?;
        if !status.success() {
            return Err(std::io::Error::other(format!(
                "xdg-mime exited with {status}"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_declares_scheme_and_exec() {
        let text = desktop_entry(Path::new("/opt/cgn/cgnml"));
        assert!(text.contains("Exec=/opt/cgn/cgnml %U\n"));
        assert!(text.contains("MimeType=x-scheme-handler/cgnml;"));
    }

    #[test]
    fn exec_with_spaces_is_quoted() {
        let text = desktop_entry(Path::new("/opt/my apps/cgnml"));
        assert!(text.contains("Exec=\"/opt/my apps/cgnml\" %U"));
    }
}
