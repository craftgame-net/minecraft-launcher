//! Windows: `HKCU\Software\Classes\cgnml`.

use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

/// `"C:\path\cgnml.exe" "%1"`
pub fn open_command(exe: &str) -> String {
    format!("\"{exe}\" \"%1\"")
}

pub fn register() -> std::io::Result<()> {
    let exe = std::env::current_exe()?.to_string_lossy().into_owned();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (root, _) = hkcu.create_subkey(r"Software\Classes\cgnml")?;
    root.set_value("", &"URL:cgnml")?;
    root.set_value("URL Protocol", &"")?;
    let (icon, _) = root.create_subkey("DefaultIcon")?;
    icon.set_value("", &format!("\"{exe}\",0"))?;
    let (cmd, _) = root.create_subkey(r"shell\open\command")?;
    cmd.set_value("", &open_command(&exe))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn command_quotes_path_and_argument() {
        assert_eq!(
            super::open_command(r"C:\A B\cgnml.exe"),
            r#""C:\A B\cgnml.exe" "%1""#
        );
    }
}
