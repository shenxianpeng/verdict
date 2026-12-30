//! Who says so. An identity is an Ed25519 key; its name is only for people.
//!
//! Private keys are kept outside the repository and outside every fork, in
//! `$TEMSEL_HOME/keys` (`~/.config/temsel/keys`), or come from `TEMSEL_KEY`.
//! The rule that an author cannot rule on its own claim is only as strong as
//! the wall between the author and the verifier's key.

use crate::object::Object;
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD as B64;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use std::fs;
use std::path::PathBuf;

const PREFIX: &str = "ed25519:";

pub struct Identity {
    pub name: String,
    key: SigningKey,
}

pub fn home() -> PathBuf {
    if let Some(home) = std::env::var_os("TEMSEL_HOME") {
        return PathBuf::from(home);
    }
    if let Some(base) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(base).join("temsel");
    }
    // Windows keeps what belongs to one person in %APPDATA%, and has no HOME of its own.
    if cfg!(windows) {
        if let Some(base) = std::env::var_os("APPDATA") {
            return PathBuf::from(base).join("temsel");
        }
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    PathBuf::from(home.unwrap_or_else(|| "/".into())).join(".config").join("temsel")
}

fn key_path(name: &str) -> Result<PathBuf> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        bail!("a key's name is letters, digits, '-', '_' and '.': {name:?}");
    }
    Ok(home().join("keys").join(format!("{name}.key")))
}

impl Identity {
    pub fn create(name: &str) -> Result<Self> {
        let path = key_path(name)?;
        if path.exists() {
            bail!("the key {name} exists already");
        }
        let key = SigningKey::generate(&mut rand_core::OsRng);
        fs::create_dir_all(path.parent().unwrap())?;
        write_private(&path, &format!("{}\n", B64.encode(key.to_bytes())))?;
        Ok(Identity { name: name.to_string(), key })
    }

    pub fn load(name: &str) -> Result<Self> {
        let path = key_path(name)?;
        let text = fs::read_to_string(&path)
            .with_context(|| format!("no key named {name} (temsel id new {name})"))?;
        Self::from_secret(name, text.trim())
    }

    pub fn load_or_create(name: &str) -> Result<Self> {
        if key_path(name)?.exists() { Self::load(name) } else { Self::create(name) }
    }

    /// From the secret itself, as a service gets it from its settings.
    pub fn from_secret(name: &str, secret: &str) -> Result<Self> {
        let bytes: [u8; 32] = B64
            .decode(secret.trim_end_matches('='))
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| anyhow!("the key {name} is not a key"))?;
        Ok(Identity { name: name.to_string(), key: SigningKey::from_bytes(&bytes) })
    }

    /// `--as NAME`, else `TEMSEL_KEY` (a secret) or `TEMSEL_AS` (a name), else the given name.
    pub fn choose(named: Option<&str>, default: &str) -> Result<Self> {
        if let Some(name) = named {
            return Self::load(name);
        }
        if let Ok(secret) = std::env::var("TEMSEL_KEY") {
            return Self::from_secret("TEMSEL_KEY", &secret);
        }
        if let Ok(name) = std::env::var("TEMSEL_AS") {
            return Self::load(&name);
        }
        Self::load(default)
    }

    pub fn public(&self) -> String {
        format!("{PREFIX}{}", B64.encode(self.key.verifying_key().to_bytes()))
    }

    pub fn sign(&self, mut object: Object) -> Object {
        object.by = Some(self.public());
        object.sig = None;
        let signature = self.key.sign(&object.unsigned_bytes());
        object.sig = Some(B64.encode(signature.to_bytes()));
        object
    }
}

pub fn list() -> Result<Vec<(String, String)>> {
    let mut all = Vec::new();
    let Ok(entries) = fs::read_dir(home().join("keys")) else { return Ok(all) };
    for entry in entries {
        let name = entry?.file_name().to_string_lossy().to_string();
        if let Some(name) = name.strip_suffix(".key") {
            all.push((name.to_string(), Identity::load(name)?.public()));
        }
    }
    all.sort();
    Ok(all)
}

/// The signer, when the signature is that signer's. An object without one, or
/// with a wrong one, has no signer.
pub fn signer(object: &Object) -> Option<String> {
    let (by, sig) = (object.by.as_ref()?, object.sig.as_ref()?);
    let key: [u8; 32] = B64.decode(by.strip_prefix(PREFIX)?).ok()?.try_into().ok()?;
    let sig: [u8; 64] = B64.decode(sig).ok()?.try_into().ok()?;
    let key = VerifyingKey::from_bytes(&key).ok()?;
    key.verify(&object.unsigned_bytes(), &Signature::from_bytes(&sig)).ok()?;
    Some(by.clone())
}

#[cfg(unix)]
fn write_private(path: &std::path::Path, text: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    Ok(file.write_all(text.as_bytes())?)
}

#[cfg(not(unix))]
fn write_private(path: &std::path::Path, text: &str) -> Result<()> {
    Ok(fs::write(path, text)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::{Body, Claim};

    fn claim() -> Object {
        Object::new(Body::Claim(Claim {
            snapshot: "s".into(),
            property: "satisfies".into(),
            ..Default::default()
        }))
    }

    #[test]
    fn a_signature_names_its_signer_and_breaks_when_the_object_changes() {
        let ann = Identity { name: "ann".into(), key: SigningKey::generate(&mut rand_core::OsRng) };
        let signed = ann.sign(claim());
        assert_eq!(signer(&signed), Some(ann.public()));
        assert_eq!(signer(&claim()), None);

        let mut changed = signed.clone();
        if let Body::Claim(claim) = &mut changed.body {
            claim.snapshot = "another".into();
        }
        assert_eq!(signer(&changed), None);

        // Nobody can put another name on it.
        let bob = Identity { name: "bob".into(), key: SigningKey::generate(&mut rand_core::OsRng) };
        let mut stolen = signed.clone();
        stolen.by = Some(bob.public());
        assert_eq!(signer(&stolen), None);
    }

    #[test]
    fn a_key_comes_back_from_its_secret() {
        let key = SigningKey::generate(&mut rand_core::OsRng);
        let again = Identity::from_secret("x", &B64.encode(key.to_bytes())).unwrap();
        assert_eq!(again.key.verifying_key(), key.verifying_key());
        assert!(Identity::from_secret("x", "nonsense").is_err());
    }
}
