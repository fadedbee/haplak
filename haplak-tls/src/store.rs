//! The state directory: the account key, and the node's current key and
//! certificate chain.
//!
//! | File | Contents |
//! |---|---|
//! | `account.pem` | the ACME account key (PKCS#8, mode 0600) |
//! | `privkey.pem` | the certificate's key (PKCS#8, mode 0600) |
//! | `fullchain.pem` | the certificate, then its issuers |
//! | `directory` | the ACME directory URL the certificate came from |
//! | `extra-names.json` | the names the app added at run time, if any |
//!
//! Each file is replaced atomically (written aside, synced, renamed).  The
//! key is written before the chain, so a crash between the two leaves a
//! chain that does not match its key; that is detected on loading, and
//! the certificate is simply ordered again.  The directory is written
//! last, so a crash before it leaves a certificate from an unknown server,
//! which is also ordered again (while it is still served).

use crate::core::der::{cert_info, CertInfo};
use rcgen::{KeyPair, PublicKeyData, PKCS_ECDSA_P256_SHA256};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub const ACCOUNT_KEY: &str = "account.pem";
pub const PRIVKEY: &str = "privkey.pem";
pub const FULLCHAIN: &str = "fullchain.pem";
pub const DIRECTORY: &str = "directory";
pub const EXTRA_NAMES: &str = "extra-names.json";

/// A key and certificate chain that belong together.
#[derive(Debug)]
pub struct Held {
    pub chain: Vec<CertificateDer<'static>>,
    pub key: PrivateKeyDer<'static>,
    /// The leaf certificate's details.
    pub info: CertInfo,
    /// The ACME directory it came from, if recorded (certificates kept
    /// before it was recorded have none).
    pub directory: Option<String>,
}

impl Held {
    /// Reads a key and chain (PEM), checking that they belong together.
    pub fn from_pem(key_pem: &str, chain_pem: &str) -> Result<Held, String> {
        let chain = CertificateDer::pem_slice_iter(chain_pem.as_bytes()).collect::<Result<Vec<_>, _>>().map_err(|e| format!("the chain: {e}"))?;
        let leaf = chain.first().ok_or("the chain is empty")?;
        let info = cert_info(leaf)?;
        let pair = KeyPair::from_pem(key_pem).map_err(|e| format!("the key: {e}"))?;
        if pair.subject_public_key_info() != info.spki {
            return Err("the certificate is not for the key".into());
        }
        let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes()).map_err(|e| format!("the key: {e}"))?;
        Ok(Held { chain, key, info, directory: None })
    }
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// Opens the state directory, creating it (mode 0700) if need be.
    pub fn open(dir: &Path) -> io::Result<Store> {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", dir.display())))?;
        Ok(Store { dir: dir.to_path_buf() })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The account key (PKCS#8 DER), made on first use.
    pub fn account_key(&self) -> io::Result<Vec<u8>> {
        let path = self.dir.join(ACCOUNT_KEY);
        let pem = match fs::read_to_string(&path) {
            Ok(pem) => pem,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let pem = new_key()?.serialize_pem();
                write_atomic(&path, pem.as_bytes(), 0o600)?;
                pem
            }
            Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
        };
        let pair = KeyPair::from_pem(&pem).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", path.display())))?;
        Ok(pair.serialize_der())
    }

    /// The key and chain held, if any.  `Err` explains a pair that cannot be
    /// used (it is then as good as none).
    pub fn load(&self) -> Result<Option<Held>, String> {
        let read = |name: &str| match fs::read_to_string(self.dir.join(name)) {
            Ok(s) => Ok(Some(s)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", self.dir.join(name).display())),
        };
        match (read(PRIVKEY)?, read(FULLCHAIN)?) {
            (Some(key), Some(chain)) => {
                let mut held = Held::from_pem(&key, &chain).map_err(|e| format!("{}: {e}", self.dir.display()))?;
                held.directory = read(DIRECTORY)?.map(|d| d.trim().to_string()).filter(|d| !d.is_empty());
                Ok(Some(held))
            }
            _ => Ok(None),
        }
    }

    /// The names the app added at run time, as last taken up. Kept so that a restarted node
    /// doesn't order a certificate without them before the app has named them again.
    pub fn extra_names(&self) -> Vec<String> {
        fs::read(self.dir.join(EXTRA_NAMES)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save_extra_names(&self, names: &[String]) -> io::Result<()> {
        write_atomic(&self.dir.join(EXTRA_NAMES), &serde_json::to_vec(names).map_err(io::Error::other)?, 0o644)
    }

    /// Replaces the key and chain, from the ACME server at `directory`.
    pub fn save(&self, key_pem: &str, chain_pem: &str, directory: &str) -> io::Result<()> {
        write_atomic(&self.dir.join(PRIVKEY), key_pem.as_bytes(), 0o600)?;
        write_atomic(&self.dir.join(FULLCHAIN), chain_pem.as_bytes(), 0o644)?;
        write_atomic(&self.dir.join(DIRECTORY), format!("{directory}\n").as_bytes(), 0o644)
    }
}

/// A new P-256 key.
pub fn new_key() -> io::Result<KeyPair> {
    KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(io::Error::other)
}

fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let err = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", path.display()));
    let tmp = path.with_extension("tmp");
    let _ = fs::remove_file(&tmp);
    let mut f = fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp).map_err(err)?;
    f.write_all(bytes).map_err(err)?;
    f.sync_all().map_err(err)?;
    fs::rename(&tmp, path).map_err(err)?;
    if let Some(dir) = path.parent() {
        fs::File::open(dir).and_then(|d| d.sync_all()).map_err(err)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn self_signed(key: &KeyPair, names: &[&str]) -> String {
        rcgen::CertificateParams::new(names.iter().map(|n| n.to_string()).collect::<Vec<_>>()).unwrap().self_signed(key).unwrap().pem()
    }

    #[test]
    fn keys_and_chains_round_trip_and_mismatches_are_refused() {
        let dir = std::env::temp_dir().join(format!("haplak-tls-store-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let s = Store::open(&dir).unwrap();
        let account = s.account_key().unwrap();
        assert_eq!(s.account_key().unwrap(), account, "made once, then kept");
        assert_eq!(fs::metadata(dir.join(ACCOUNT_KEY)).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(s.load().unwrap().is_none());
        let key = new_key().unwrap();
        let chain = self_signed(&key, &["www.cluster.example.com"]);
        s.save(&key.serialize_pem(), &chain, "https://acme.example/directory").unwrap();
        let held = s.load().unwrap().unwrap();
        assert_eq!(held.info.names, ["www.cluster.example.com"]);
        assert_eq!(held.directory.as_deref(), Some("https://acme.example/directory"));
        // Kept before the directory was recorded: none.
        fs::remove_file(dir.join(DIRECTORY)).unwrap();
        assert_eq!(s.load().unwrap().unwrap().directory, None);
        assert_eq!(fs::metadata(dir.join(PRIVKEY)).unwrap().permissions().mode() & 0o777, 0o600);
        // A crash between writing the key and the chain: they do not match.
        let other = new_key().unwrap();
        s.save(&other.serialize_pem(), &chain, "https://acme.example/directory").unwrap();
        assert!(s.load().unwrap_err().contains("not for the key"));
        let _ = fs::remove_dir_all(&dir);
    }
}
