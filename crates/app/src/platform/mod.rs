//! Platform integration: `cgnml://` scheme registration.
//!
//! * Windows: `HKCU\Software\Classes\cgnml`.
//! * Linux: `~/.local/share/applications/craftgame-launcher.desktop` plus
//!   `xdg-mime default`.
//! * macOS: the scheme comes from `CFBundleURLTypes` in the bundle's
//!   `Info.plist` (`CFBundleURLSchemes = [cgnml]`), written by the packager;
//!   nothing can be registered at run time, and URLs arrive through the
//!   `application:openURLs:` event, not argv (TODO: wire it up in GPUI).

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

const TARGET: &str = "Startup";

/// Registers the deep-link scheme for the current executable. Failures are
/// logged and never fatal. Returns whether the registration is in place.
pub fn register_deep_link() -> bool {
    let result: Result<(), String> = {
        #[cfg(target_os = "linux")]
        {
            linux::register().map_err(|e| e.to_string())
        }
        #[cfg(windows)]
        {
            windows::register().map_err(|e| e.to_string())
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            Ok(())
        }
    };
    match result {
        Ok(()) => {
            tracing::info!(target: TARGET, "Deep link 'cgnml': registered");
            true
        }
        Err(e) => {
            tracing::warn!(target: TARGET, "Deep link 'cgnml': registration failed: {e}");
            false
        }
    }
}
