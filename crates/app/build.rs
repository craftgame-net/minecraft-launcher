//! Embeds the application icon and version info into `cgnml.exe` on Windows.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../packaging/icons/icon.ico");

    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../packaging/icons/icon.ico");
        res.set("ProductName", "CraftGame Launcher");
        res.set("FileDescription", "CraftGame Launcher");
        res.set("CompanyName", "CraftGame.net");
        res.set("LegalCopyright", "Copyright (C) CraftGame.net");
        res.set("OriginalFilename", "cgnml.exe");
        // FileVersion / ProductVersion come from CARGO_PKG_VERSION.
        res.compile().expect("failed to embed Windows resources");
    }
}
