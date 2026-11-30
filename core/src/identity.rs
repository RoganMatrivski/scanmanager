//! The machine's identity: an ed25519 key pair kept on disk.
//!
//! The manager knows a machine by its public key (hex, 64 chars), and the
//! machine proves who it is by signing its requests with the secret key. The
//! key is a plain 32-byte ed25519 seed, the same format iroh uses
//! (`iroh::SecretKey::from_bytes`), so Phase 7 can use this key as the
//! machine's iroh endpoint key and the machine keeps one identity.

use std::fmt;
use std::path::Path;

use ed25519_dalek::{Signer, SigningKey};
use eyre::{Context, bail};

/// Secret key of this machine.
#[derive(Clone)]
pub struct NodeKey(SigningKey);

impl NodeKey {
    /// Creates a new random key.
    pub fn generate() -> eyre::Result<Self> {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|e| eyre::eyre!("no OS randomness: {e}"))?;
        Ok(Self::from_bytes(&seed))
    }

    pub fn from_bytes(seed: &[u8; 32]) -> Self {
        Self(SigningKey::from_bytes(seed))
    }

    /// The 32-byte seed (what iroh calls the secret key bytes).
    pub fn to_bytes(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    /// Loads the key from `path` (hex-encoded seed), or creates and saves a new
    /// one if the file doesn't exist yet.
    pub fn load_or_create(path: &Path) -> eyre::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).wrap_err_with(|| format!("reading {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let key = Self::generate()?;
                key.save(path)?;
                tracing::info!(path = %path.display(), id = %key.id(), "Created a new machine key");
                Ok(key)
            }
            Err(e) => Err(e).wrap_err_with(|| format!("reading {}", path.display())),
        }
    }

    fn parse(text: &str) -> eyre::Result<Self> {
        let bytes = hex::decode(text.trim()).wrap_err("key file is not hex")?;
        let Ok(seed) = <[u8; 32]>::try_from(bytes.as_slice()) else {
            bail!("key file must hold 32 bytes (64 hex chars), found {}", bytes.len());
        };
        Ok(Self::from_bytes(&seed))
    }

    fn save(&self, path: &Path) -> eyre::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .wrap_err_with(|| format!("creating {}", dir.display()))?;
        }
        // create_new: never overwrite an existing identity
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options
            .open(path)
            .wrap_err_with(|| format!("creating {}", path.display()))?;
        std::io::Write::write_all(&mut file, format!("{}\n", hex::encode(self.to_bytes())).as_bytes())
            .wrap_err_with(|| format!("writing {}", path.display()))?;
        Ok(())
    }

    /// The machine ID the manager knows this machine by: the hex public key.
    pub fn id(&self) -> NodeId {
        NodeId(self.0.verifying_key().to_bytes())
    }

    /// Ed25519 signature over `message`.
    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.0.sign(message).to_bytes()
    }
}

impl fmt::Debug for NodeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("NodeKey").field(&self.id()).finish_non_exhaustive()
    }
}

/// Public key of a machine, shown as 64 lowercase hex characters.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId(pub [u8; 32]);

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

impl fmt::Debug for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};

    #[test]
    fn load_or_create_keeps_the_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/node.key");
        let a = NodeKey::load_or_create(&path).unwrap();
        let b = NodeKey::load_or_create(&path).unwrap();
        assert_eq!(a.id(), b.id());
        assert_eq!(a.id().to_string().len(), 64);
    }

    #[test]
    fn rejects_a_broken_key_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("node.key");
        std::fs::write(&path, "abcd").unwrap();
        assert!(NodeKey::load_or_create(&path).is_err());
        // and doesn't overwrite it
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "abcd");
    }

    #[test]
    fn signatures_verify_with_the_id() {
        let key = NodeKey::generate().unwrap();
        let sig = key.sign(b"hello");
        let public = VerifyingKey::from_bytes(&key.id().0).unwrap();
        public.verify(b"hello", &Signature::from_bytes(&sig)).unwrap();
    }
}
