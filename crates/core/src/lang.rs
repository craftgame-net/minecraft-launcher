//! UI strings.
//!
//! `en_US.toml` (Russian content despite the name) is merged with
//! `_custom.toml`, which overrides it. Both files stay in `crates/core/assets/lang`
//! and are embedded at build time.

use std::sync::OnceLock;

use toml::{Table, Value};

const TARGET: &str = "LangLoader";

/// Bundled language files in merge order.
pub const BUNDLED: [(&str, &str); 2] = [
    ("en_US", include_str!("../assets/lang/en_US.toml")),
    ("_custom", include_str!("../assets/lang/_custom.toml")),
];

/// A merged string table.
#[derive(Debug, Clone, Default)]
pub struct Lang {
    table: Table,
}

impl Lang {
    /// Parses and merges the bundled files (`setupLanguage`).
    pub fn bundled() -> Lang {
        let mut lang = Lang::default();
        for (id, text) in BUNDLED {
            if let Err(e) = lang.merge_toml(text) {
                tracing::error!(target: TARGET, "Failed to parse language file {id}: {e}");
            }
        }
        lang
    }

    /// Parses `text` and deep-merges it over the current table.
    pub fn merge_toml(&mut self, text: &str) -> Result<(), toml::de::Error> {
        let source: Table = toml::from_str(text)?;
        deep_merge(&mut self.table, source);
        Ok(())
    }

    /// Looks up a dotted key and replaces placeholders.
    ///
    /// Each `{name}` is replaced once (first occurrence) with the value
    /// inserted literally. A missing key returns the key itself and logs a warning; a key
    /// that names a table returns `""`.
    pub fn query(&self, id: &str, placeholders: &[(&str, &str)]) -> String {
        let mut current: Option<&Value> = None;
        let mut table = Some(&self.table);
        for part in id.split('.') {
            let Some(value) = table.and_then(|t| t.get(part)) else {
                tracing::warn!(target: TARGET, "Missing language key '{id}'.");
                return id.to_owned();
            };
            current = Some(value);
            table = value.as_table();
        }
        let text = match current {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Table(_)) | None => String::new(),
            Some(Value::Integer(n)) => n.to_string(),
            Some(Value::Float(f)) => f.to_string(),
            Some(Value::Boolean(b)) => b.to_string(),
            Some(other) => format!("{other:?}"),
        };
        replace_placeholders(&text, placeholders)
    }

    /// `query("js." + id)`.
    pub fn query_js(&self, id: &str, placeholders: &[(&str, &str)]) -> String {
        self.query(&format!("js.{id}"), placeholders)
    }

    /// `query("ejs." + id)`.
    pub fn query_ejs(&self, id: &str, placeholders: &[(&str, &str)]) -> String {
        self.query(&format!("ejs.{id}"), placeholders)
    }
}

/// Replaces the first occurrence of each `{name}`, in the given order.
pub fn replace_placeholders(text: &str, placeholders: &[(&str, &str)]) -> String {
    let mut text = text.to_owned();
    for (name, value) in placeholders {
        let pattern = format!("{{{name}}}");
        text = text.replacen(&pattern, value, 1);
    }
    text
}

/// `deepMerge`: tables merge recursively, anything else is replaced.
fn deep_merge(target: &mut Table, source: Table) {
    for (key, value) in source {
        match (target.get_mut(&key), value) {
            (Some(Value::Table(dst)), Value::Table(src)) => deep_merge(dst, src),
            (_, value) => {
                target.insert(key, value);
            }
        }
    }
}

/// Process-wide bundled strings.
pub fn global() -> &'static Lang {
    static LANG: OnceLock<Lang> = OnceLock::new();
    LANG.get_or_init(Lang::bundled)
}

/// [`Lang::query`] on the bundled strings.
pub fn query(id: &str, placeholders: &[(&str, &str)]) -> String {
    global().query(id, placeholders)
}

/// [`Lang::query_js`] on the bundled strings.
pub fn query_js(id: &str, placeholders: &[(&str, &str)]) -> String {
    global().query_js(id, placeholders)
}

/// [`Lang::query_ejs`] on the bundled strings.
pub fn query_ejs(id: &str, placeholders: &[(&str, &str)]) -> String {
    global().query_ejs(id, placeholders)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_toml_and_queries_keys() {
        let lang = Lang::bundled();
        assert_eq!(lang.query_ejs("landing.launchButton", &[]), "Играть");
        assert_eq!(
            lang.query_ejs("landing.serverStatusPlaceholder", &[]),
            "Оффлайн"
        );
        assert!(!lang.query_js("landing.discord.loading", &[]).is_empty());
    }

    #[test]
    fn applies_custom_overrides() {
        assert_eq!(query_ejs("app.title", &[]), "CraftGame.net / Launcher");
    }

    #[test]
    fn replaces_placeholders() {
        assert_eq!(
            query_js("settings.java.requiresJava", &[("major", "17")]),
            "Нужна Java 17 x64"
        );
        assert_eq!(
            replace_placeholders("{a} {a} {b}", &[("a", "1"), ("b", "$&")]),
            "1 {a} $&"
        );
    }

    #[test]
    fn missing_keys_and_tables() {
        let lang = Lang::bundled();
        assert_eq!(lang.query("js.nope.deeper", &[]), "js.nope.deeper");
        assert_eq!(lang.query_ejs("landing.nope", &[]), "ejs.landing.nope");
        assert_eq!(lang.query("ejs.landing", &[]), "");
    }

    #[test]
    fn merge_is_deep_and_repeatable() {
        let mut lang = Lang::default();
        lang.merge_toml("[a]\nx = \"1\"\ny = \"2\"\n").unwrap();
        lang.merge_toml("[a]\ny = \"3\"\n").unwrap();
        lang.merge_toml("[a]\ny = \"3\"\n").unwrap();
        assert_eq!(lang.query("a.x", &[]), "1");
        assert_eq!(lang.query("a.y", &[]), "3");
    }
}
