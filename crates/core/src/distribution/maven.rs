//! Maven identifiers.

use std::sync::LazyLock;

use regex::Regex;

/// The pattern is deliberately unanchored: it matches the leftmost
/// substring that fits, so `:x:y` and `C:\foo` count as identifiers.
static ID_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"([^@:]+):([^@:]+):?([^@:]+)?:?(?:([^@:]+))?:?(?:@{1}([^@:]+))?")
        .expect("valid maven regex")
});

/// Missing versions render as this literal.
/// Existing files on disk use it (`authlib-injector/undefined/...`).
pub const UNDEFINED: &str = "undefined";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Id is not a maven identifier.")]
pub struct NotMavenIdentifier;

/// Parsed `group:artifact[:version[:classifier]][@extension]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MavenComponents {
    pub group: String,
    pub artifact: String,
    pub version: Option<String>,
    pub classifier: Option<String>,
    pub extension: String,
}

impl MavenComponents {
    /// `group:artifact:version[:classifier]@extension`.
    pub fn identifier(&self) -> String {
        components_to_identifier(
            &self.group,
            &self.artifact,
            self.version.as_deref(),
            self.classifier.as_deref(),
            Some(&self.extension),
        )
    }

    /// `group:artifact:version[:classifier]`.
    pub fn extensionless_identifier(&self) -> String {
        components_to_extensionless_identifier(
            &self.group,
            &self.artifact,
            self.version.as_deref(),
            self.classifier.as_deref(),
        )
    }

    /// `group:artifact[:classifier]`, the key of mod configurations.
    pub fn versionless_identifier(&self) -> String {
        components_to_versionless_identifier(
            &self.group,
            &self.artifact,
            self.classifier.as_deref(),
        )
    }

    /// Relative path with `/` separators.
    pub fn as_path(&self) -> String {
        components_as_path(
            &self.group,
            &self.artifact,
            self.version.as_deref(),
            self.classifier.as_deref(),
            &self.extension,
        )
    }
}

/// `MavenUtil.isMavenIdentifier`.
pub fn is_maven_identifier(id: &str) -> bool {
    ID_REGEX.is_match(id)
}

/// `MavenUtil.getMavenComponents`; `default_extension` is used when the id has no `@ext`.
pub fn get_maven_components(
    id: &str,
    default_extension: &str,
) -> Result<MavenComponents, NotMavenIdentifier> {
    let caps = ID_REGEX.captures(id).ok_or(NotMavenIdentifier)?;
    let get = |i: usize| caps.get(i).map(|m| m.as_str().to_owned());
    Ok(MavenComponents {
        group: get(1).unwrap_or_default(),
        artifact: get(2).unwrap_or_default(),
        version: get(3),
        classifier: get(4),
        extension: get(5).unwrap_or_else(|| default_extension.to_owned()),
    })
}

/// `g:a:v[:cls][@ext]`.
pub fn components_to_identifier(
    group: &str,
    artifact: &str,
    version: Option<&str>,
    classifier: Option<&str>,
    extension: Option<&str>,
) -> String {
    let mut id = components_to_extensionless_identifier(group, artifact, version, classifier);
    if let Some(ext) = extension {
        id.push('@');
        id.push_str(ext);
    }
    id
}

/// `g:a:v[:cls]`.
pub fn components_to_extensionless_identifier(
    group: &str,
    artifact: &str,
    version: Option<&str>,
    classifier: Option<&str>,
) -> String {
    let mut id = format!("{group}:{artifact}:{}", version.unwrap_or(UNDEFINED));
    if let Some(cls) = classifier {
        id.push(':');
        id.push_str(cls);
    }
    id
}

/// `g:a[:cls]`; the classifier is added only when non-empty.
pub fn components_to_versionless_identifier(
    group: &str,
    artifact: &str,
    classifier: Option<&str>,
) -> String {
    match classifier {
        Some(cls) if !cls.is_empty() => format!("{group}:{artifact}:{cls}"),
        _ => format!("{group}:{artifact}"),
    }
}

/// `g/with/slashes/a/v/a-v[-cls].ext`.
pub fn components_as_path(
    group: &str,
    artifact: &str,
    version: Option<&str>,
    classifier: Option<&str>,
    extension: &str,
) -> String {
    let version = version.unwrap_or(UNDEFINED);
    let classifier = classifier.map(|c| format!("-{c}")).unwrap_or_default();
    format!(
        "{}/{artifact}/{version}/{artifact}-{version}{classifier}.{extension}",
        group.replace('.', "/")
    )
}

/// `MavenUtil.mavenIdentifierAsPath`.
pub fn identifier_as_path(id: &str, extension: &str) -> Result<String, NotMavenIdentifier> {
    get_maven_components(id, extension).map(|c| c.as_path())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(id: &str) -> (String, String, Option<String>, Option<String>, String) {
        let c = get_maven_components(id, "jar").unwrap();
        (c.group, c.artifact, c.version, c.classifier, c.extension)
    }

    #[test]
    fn builds_identifiers() {
        assert_eq!(
            components_to_identifier("com.a", "b", Some("1.0"), Some("nat"), Some("jar")),
            "com.a:b:1.0:nat@jar"
        );
        assert_eq!(
            components_to_identifier("com.a", "b", Some("1.0"), None, None),
            "com.a:b:1.0"
        );
        assert_eq!(
            components_to_extensionless_identifier("com.a", "b", Some("1.0"), Some("nat")),
            "com.a:b:1.0:nat"
        );
        assert_eq!(
            components_to_versionless_identifier("com.a", "b", Some("nat")),
            "com.a:b:nat"
        );
        assert_eq!(
            components_to_versionless_identifier("com.a", "b", Some("")),
            "com.a:b"
        );
    }

    #[test]
    fn parses_identifiers() {
        let s = |v: &str| Some(v.to_owned());
        assert_eq!(
            parts("com.a:b:1.0:nat@jar"),
            ("com.a".into(), "b".into(), s("1.0"), s("nat"), "jar".into())
        );
        assert!(is_maven_identifier("com.a:b:1.0"));
        assert!(!is_maven_identifier("not-an-identifier"));
        assert!(!is_maven_identifier("servers.dat"));
        assert_eq!(
            get_maven_components("not-an-identifier", "jar"),
            Err(NotMavenIdentifier)
        );
    }

    #[test]
    fn parses_unanchored_quirks() {
        let s = |v: &str| Some(v.to_owned());
        assert_eq!(
            parts("com.a:b:1.0"),
            ("com.a".into(), "b".into(), s("1.0"), None, "jar".into())
        );
        assert_eq!(
            parts("a:b@zip"),
            ("a".into(), "b".into(), None, None, "zip".into())
        );
        assert_eq!(
            parts("com.a:b"),
            ("com.a".into(), "b".into(), None, None, "jar".into())
        );
        assert_eq!(
            parts("a:b:c:d:e:f"),
            ("a".into(), "b".into(), s("c"), s("d"), "jar".into())
        );
        assert_eq!(
            parts(":x:y"),
            ("x".into(), "y".into(), None, None, "jar".into())
        );
        assert_eq!(
            parts(r"C:\foo\bar.jar"),
            ("C".into(), r"\foo\bar.jar".into(), None, None, "jar".into())
        );
        assert_eq!(
            parts("net.fabricmc:sponge-mixin:0.17.5+mixin.0.8.7"),
            (
                "net.fabricmc".into(),
                "sponge-mixin".into(),
                s("0.17.5+mixin.0.8.7"),
                None,
                "jar".into()
            )
        );
    }

    #[test]
    fn builds_paths() {
        assert_eq!(
            components_as_path("com.a", "b", Some("1.0"), Some("nat"), "jar"),
            "com/a/b/1.0/b-1.0-nat.jar"
        );
        assert_eq!(
            components_as_path("com.a", "b", Some("1.0"), None, "jar"),
            "com/a/b/1.0/b-1.0.jar"
        );
        assert_eq!(
            identifier_as_path("com.a:b:1.0@jar", "jar").unwrap(),
            "com/a/b/1.0/b-1.0.jar"
        );
        assert_eq!(
            identifier_as_path("com.a:b", "jar").unwrap(),
            "com/a/b/undefined/b-undefined.jar"
        );
        assert_eq!(
            identifier_as_path("net.authlib:authlib-injector", "jar").unwrap(),
            "net/authlib/authlib-injector/undefined/authlib-injector-undefined.jar"
        );
    }
}
