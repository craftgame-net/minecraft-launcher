//! Signs and verifies the update manifest in the release workflow.
//!
//! The update key is a post-quantum SLH-DSA key made by `rsign2` 0.7; the
//! `minisign` command of Linux distributions cannot read it. Verification
//! uses the same crate as the launcher, so a manifest that passes here passes
//! the launcher's check.
//!
//! ```text
//! MINISIGN_KEY=<secret key text> MINISIGN_PASSWORD=<password> \
//!     cgnml-sign sign <file> <signature file> <trusted comment>
//! cgnml-sign verify <file> <signature file> <public key>
//! ```

use std::process::ExitCode;
use std::{env, fs};

use anyhow::{Context, Result, bail};

fn main() -> ExitCode {
    match run(env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Vec<String>) -> Result<()> {
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["sign", file, sig, comment] => {
            let key = env::var("MINISIGN_KEY").context("MINISIGN_KEY is not set")?;
            let password = env::var("MINISIGN_PASSWORD").ok();
            let data = fs::read(file).with_context(|| format!("reading {file}"))?;
            let signature = sign(&data, &key, password.as_deref(), comment)?;
            fs::write(sig, signature).with_context(|| format!("writing {sig}"))
        }
        ["verify", file, sig, public_key] => {
            let data = fs::read(file).with_context(|| format!("reading {file}"))?;
            let signature = fs::read_to_string(sig).with_context(|| format!("reading {sig}"))?;
            verify(&data, &signature, public_key)
        }
        _ => bail!(
            "usage: cgnml-sign sign <file> <signature file> <trusted comment>\n       \
             cgnml-sign verify <file> <signature file> <public key>"
        ),
    }
}

/// Signature file text for `data`. An empty `password` counts as none.
fn sign(data: &[u8], key: &str, password: Option<&str>, comment: &str) -> Result<String> {
    let key = minisign::SecretKeyBox::from_string(key).context("the secret key is malformed")?;
    // With no password the crate would ask for one on the terminal and
    // wait forever on a runner: an encrypted key must fail here instead.
    let key = match password.filter(|p| !p.is_empty()) {
        Some(password) => key
            .into_secret_key(Some(password.to_owned()))
            .context("the secret key cannot be unlocked (wrong password?)")?,
        None => key
            .into_unencrypted_secret_key()
            .context("the secret key is protected by a password, MINISIGN_PASSWORD is empty")?,
    };
    let signature =
        minisign::sign(None, &key, data, Some(comment), None).context("signing failed")?;
    Ok(signature.into_string())
}

/// Checks `signature` the way the launcher does.
fn verify(data: &[u8], signature: &str, public_key: &str) -> Result<()> {
    let key = minisign_verify::PublicKey::from_base64(public_key.trim())
        .context("the public key is malformed")?;
    let signature =
        minisign_verify::Signature::decode(signature).context("the signature is malformed")?;
    key.verify(data, &signature, false)
        .context("the signature does not match")
}

#[cfg(test)]
mod tests {
    use super::*;
    use minisign::{KeyAlgorithm, KeyPair};

    /// A key like the real one: SLH-DSA, protected by a password.
    fn keys(password: &str) -> (String, String) {
        let pair =
            KeyPair::generate_encrypted_keypair(KeyAlgorithm::SlhDsa, Some(password.to_owned()))
                .unwrap();
        let secret = pair.sk.to_box(None).unwrap().into_string();
        (secret, pair.pk.to_base64())
    }

    #[test]
    fn signed_manifest_verifies_with_the_launcher_crate() {
        let (secret, public) = keys("hunter2");
        let data = br#"{"version":"1.0.0"}"#;
        let signature = sign(data, &secret, Some("hunter2"), "CraftGame Launcher 1.0.0").unwrap();
        verify(data, &signature, &public).unwrap();
        assert!(signature.contains("CraftGame Launcher 1.0.0"));
    }

    #[test]
    fn changed_data_or_wrong_key_fails() {
        let (secret, public) = keys("pw");
        let signature = sign(b"a", &secret, Some("pw"), "c").unwrap();
        assert!(verify(b"b", &signature, &public).is_err());
        let (_, other) = keys("pw");
        assert!(verify(b"a", &signature, &other).is_err());
    }

    #[test]
    fn wrong_password_is_reported() {
        let (secret, _) = keys("right");
        let err = sign(b"a", &secret, Some("wrong"), "c").unwrap_err();
        assert!(format!("{err:#}").contains("unlocked"));
        assert!(sign(b"a", &secret, None, "c").is_err());
    }
}
