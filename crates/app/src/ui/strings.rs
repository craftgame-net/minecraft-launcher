//! Lang lookups. Values may contain HTML; use [`crate::ui::richtext`] to render.

use cgnml_core::lang;

/// `ejs.<key>`
pub fn ejs(key: &str) -> String {
    lang::query_ejs(key, &[])
}

/// `js.<key>`
pub fn js(key: &str) -> String {
    lang::query_js(key, &[])
}

pub fn js_with(key: &str, placeholders: &[(&str, &str)]) -> String {
    lang::query_js(key, placeholders)
}

pub fn ejs_with(key: &str, placeholders: &[(&str, &str)]) -> String {
    lang::query_ejs(key, placeholders)
}

// Update notice on the landing screen (no lang keys).
pub const UPDATE_NOTICE: &str = "Обновление";
pub const UPDATE_PRERELEASE: &str = "предварительная";
pub const UPDATE_INSTALL: &str = "Установить";
pub const UPDATE_NOTES: &str = "Что нового";
pub const UPDATE_RETRY: &str = "Повторить";
pub const UPDATE_DOWNLOADING: &str = "Загрузка обновления";
pub const UPDATE_INSTALLING: &str = "Установка…";
pub const UPDATE_FAILED: &str = "Не удалось обновить";
pub const UPDATE_CLOSE_GAME: &str = "Закройте игру";
pub const UPDATE_LAUNCHING: &str = "Идёт запуск";

pub const OFFLINE: &str = "Нет сети";

// Account card of the settings (no lang keys; the lang file calls the tab "Профиль") (no lang keys).
pub const ACCOUNT_TAB: &str = "Аккаунт";
pub const ACCOUNT_LOGIN: &str = "Аккаунт";
pub const ACCOUNT_LOGOUT: &str = "Выйти из аккаунта";
pub const PROFILES_LABEL: &str = "Профиль";
pub const PROFILE_SWITCH_FAILED: &str = "Не удалось сменить профиль";
pub const PROFILE_SITE_UNAVAILABLE: &str = "Сайт недоступен. Попробуйте позже.";
pub const PROFILE_NOT_FOUND: &str = "Этого профиля нет в аккаунте.";

// Modrinth section of the Mods tab (no lang keys).
pub const MR_SEARCH_PLACEHOLDER: &str = "Поиск модов на Modrinth";
pub const MR_NO_TARGET: &str = "Поиск недоступен: загрузчик не определён";
pub const MR_FOR: &str = "Версия и загрузчик";
pub const MR_SEARCHING: &str = "Поиск…";
pub const MR_NOTHING_FOUND: &str = "Ничего не найдено";
pub const MR_UPDATE_BADGE: &str = "Есть обновление";
pub const MR_CANCEL: &str = "Отмена";
pub const MR_UNINSTALL_ANYWAY: &str = "Удалить всё равно";
pub const MR_DEPENDENCY: &str = "зависимость";
pub const MR_SERVER: &str = "требует сервер";
pub const MR_MODIFIED: &str = "файл изменён";
pub const MR_IGNORED_TITLE: &str = "Игнорируемые файлы";
pub const MR_IGNORED_NOTE: &str = "Не загружаются в игру";
pub const MR_IGNORED_UNKNOWN: &str = "неизвестный файл";
pub const MR_IGNORED_MODIFIED: &str = "изменён после установки";
pub const MR_DOWNLOADS: &str = "загрузок";

/// `Требуется для: A, B. Могут перестать работать`
pub fn mr_dependents_warning(names: &[String]) -> String {
    format!(
        "Требуется для: {}. Могут перестать работать",
        names.join(", ")
    )
}

// Settings additions without lang keys.
pub const MC_LAUNCH_TITLE: &str = "Запуск";
pub const MR_OPEN_LOGS: &str = "Папка с логами";
