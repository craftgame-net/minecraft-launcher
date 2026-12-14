//! Dialog texts. Pure: only lang lookups.

use cgnml_core::lang;

use crate::ui::model::{DialogKind, DialogSpec};

fn js(key: &str) -> String {
    lang::query_js(key, &[])
}

fn js_with(key: &str, placeholders: &[(&str, &str)]) -> String {
    lang::query_js(key, placeholders)
}

/// Distribution index missing at startup. The UI closes the app on "OK".
pub fn fatal_startup() -> DialogSpec {
    DialogSpec {
        kind: DialogKind::FatalStartup,
        title: js("uibinder.startup.fatalErrorTitle"),
        description: js("uibinder.startup.fatalErrorMessage"),
        acknowledge: js("uibinder.startup.closeButton"),
        dismiss: None,
        dim: false,
    }
}

/// The remote policy blocks this launcher version.
pub fn version_gate(gate: &cgnml_core::policy::Gate) -> DialogSpec {
    let mut description = gate.message.clone().unwrap_or_else(|| {
        "Эта версия лаунчера больше не поддерживается. Установите новую версию, чтобы продолжить."
            .to_owned()
    });
    if let Some(min) = &gate.min_version {
        description.push_str(&format!("<br>Минимальная версия: {min}"));
    }
    DialogSpec {
        kind: DialogKind::VersionGate,
        title: "Нужно обновление".to_owned(),
        description,
        acknowledge: "Обновить".to_owned(),
        dismiss: Some("Закрыть".to_owned()),
        dim: true,
    }
}

/// The session could not be refreshed: ask to log in again.
pub fn account_validation_failed(account: &str) -> DialogSpec {
    let dismiss = js("uibinder.validateAccount.selectAnotherAccountButton");
    // With a dismiss button the text says "pick another account"; without
    // one (the shipped lang file) only "log in again" makes sense.
    let key = if dismiss.is_empty() {
        "uibinder.validateAccount.failedMessageSelectAnotherAccount"
    } else {
        "uibinder.validateAccount.failedMessage"
    };
    DialogSpec {
        kind: DialogKind::AccountValidationFailed,
        title: js("uibinder.validateAccount.failedMessageTitle"),
        description: js_with(key, &[("account", account)]),
        acknowledge: js("uibinder.validateAccount.loginButton"),
        dismiss: (!dismiss.is_empty()).then_some(dismiss),
        dim: true,
    }
}

/// No compatible Java: offer to install it.
pub fn no_java(major: u32) -> DialogSpec {
    DialogSpec {
        kind: DialogKind::NoJava,
        title: js("landing.systemScan.noCompatibleJava"),
        description: js_with(
            "landing.systemScan.installJavaMessage",
            &[("major", &major.to_string())],
        ),
        acknowledge: js("landing.systemScan.installJava"),
        dismiss: Some(js("landing.systemScan.installJavaManually")),
        dim: true,
    }
}

/// Hint for installing Java by hand.
pub fn java_required(major: u32) -> DialogSpec {
    DialogSpec {
        kind: DialogKind::JavaRequired,
        title: js("landing.systemScan.javaRequired"),
        description: js_with(
            "landing.systemScan.javaRequiredMessage",
            &[("major", &major.to_string())],
        ),
        acknowledge: js("landing.systemScan.javaRequiredDismiss"),
        dismiss: Some(js("landing.systemScan.javaRequiredCancel")),
        dim: true,
    }
}

/// A plain message with one "OK" button.
pub fn message(title: String, description: String) -> DialogSpec {
    DialogSpec {
        kind: DialogKind::Message,
        title,
        description,
        acknowledge: js("landing.launch.okay"),
        dismiss: None,
        dim: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_dialog_has_no_dismiss_with_shipped_lang() {
        let d = account_validation_failed("Notch");
        assert_eq!(d.kind, DialogKind::AccountValidationFailed);
        assert!(d.dismiss.is_none());
        assert!(d.description.contains("Notch"));
    }

    #[test]
    fn java_dialogs_carry_the_major_version() {
        assert!(no_java(21).description.contains("21"));
        assert!(java_required(17).description.contains("17"));
        assert_eq!(no_java(8).kind, DialogKind::NoJava);
        assert_eq!(java_required(8).kind, DialogKind::JavaRequired);
    }

    #[test]
    fn fatal_dialog_cannot_be_dismissed() {
        let d = fatal_startup();
        assert!(d.dismiss.is_none());
        assert!(!d.dim);
    }
}
