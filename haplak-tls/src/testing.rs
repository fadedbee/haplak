//! For tests and demos: running Pebble, Let's Encrypt's test ACME server,
//! and making HTTPS requests that trust what it issues.
//!
//! Pebble is looked for at `$PEBBLE`, then at `tools/bin/pebble` in this
//! workspace.  Tests that need it should say so and pass when it is absent.

use crate::config::TlsConfig;
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, PKCS_ECDSA_P256_SHA256};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::RootCertStore;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Where Pebble is, if anywhere.
pub fn pebble_binary() -> Option<PathBuf> {
    let candidates = [std::env::var_os("PEBBLE").map(PathBuf::from), Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools/bin/pebble"))];
    candidates.into_iter().flatten().find(|p| p.is_file())
}

/// A running Pebble, killed when dropped.
pub struct Pebble {
    child: Child,
    /// The ACME directory URL.
    pub directory: String,
    /// The management API's base URL (for `/roots/0`).
    pub management: String,
    /// Trusts Pebble's own HTTPS (not the certificates it issues).
    pub ca_file: PathBuf,
    /// Pebble's output.
    pub log: PathBuf,
}

impl Drop for Pebble {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Pebble {
    /// Starts Pebble (with an HTTPS certificate made here, files in `dir`),
    /// validating DNS-01 challenges by asking `dns`.  `None` when there is
    /// no Pebble.
    pub fn start(dir: &Path, dns: SocketAddr) -> io::Result<Option<Pebble>> {
        let Some(bin) = pebble_binary() else { return Ok(None) };
        let ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(io::Error::other)?;
        let mut ca = CertificateParams::new(Vec::<String>::new()).map_err(io::Error::other)?;
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca_cert = ca.self_signed(&ca_key).map_err(io::Error::other)?;
        let issuer = Issuer::new(ca, ca_key);
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(io::Error::other)?;
        let leaf = CertificateParams::new(vec!["localhost".to_string(), "127.0.0.1".to_string()])
            .map_err(io::Error::other)?
            .signed_by(&key, &issuer)
            .map_err(io::Error::other)?;
        std::fs::create_dir_all(dir)?;
        let (cert, privkey, ca_file, log) = (dir.join("pebble-cert.pem"), dir.join("pebble-key.pem"), dir.join("pebble-ca.pem"), dir.join("pebble.log"));
        std::fs::write(&cert, leaf.pem())?;
        std::fs::write(&privkey, key.serialize_pem())?;
        std::fs::write(&ca_file, ca_cert.pem())?;
        let ports = free_tcp_ports(2)?;
        let config = serde_json::json!({"pebble": {
            "listenAddress": format!("127.0.0.1:{}", ports[0]),
            "managementListenAddress": format!("127.0.0.1:{}", ports[1]),
            "certificate": cert, "privateKey": privkey,
            "httpPort": 5002, "tlsPort": 5001, "ocspResponderURL": "", "externalAccountBindingRequired": false,
            "retryAfter": {"authz": 1, "order": 1},
        }});
        let config_path = dir.join("pebble-config.json");
        std::fs::write(&config_path, config.to_string())?;
        let out = std::fs::File::create(&log)?;
        let child = Command::new(&bin)
            .arg("-config")
            .arg(&config_path)
            .arg("-dnsserver")
            .arg(dns.to_string())
            .env("PEBBLE_VA_NOSLEEP", "1")
            .stdout(Stdio::from(out.try_clone()?))
            .stderr(Stdio::from(out))
            .spawn()?;
        let p = Pebble { child, directory: format!("https://127.0.0.1:{}/dir", ports[0]), management: format!("https://127.0.0.1:{}", ports[1]), ca_file, log };
        let deadline = Instant::now() + Duration::from_secs(20);
        while TcpStream::connect(("127.0.0.1", ports[0])).is_err() {
            if Instant::now() > deadline {
                return Err(io::Error::other("pebble did not start listening"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(Some(p))
    }

    /// A config for certificates from this Pebble, with quick retries.
    pub fn tls_config(&self, names: &[&str]) -> TlsConfig {
        TlsConfig {
            names: names.iter().map(|n| n.to_string()).collect(),
            directory: self.directory.clone(),
            agree_tos: true,
            ca_file: Some(self.ca_file.clone()),
            dns_wait_ms: 5_000,
            retry_ms: 1_000,
            names_delay_ms: 500,
            ..TlsConfig::default()
        }
    }

    /// The root Pebble issues certificates under, as a trust store.
    pub fn roots(&self) -> io::Result<RootCertStore> {
        let pem = crate::https::Https::new(Some(&self.ca_file))?.request("GET", &format!("{}/roots/0", self.management), &[], b"")?.body;
        let mut roots = RootCertStore::empty();
        for c in CertificateDer::pem_slice_iter(&pem) {
            roots.add(c.map_err(io::Error::other)?).map_err(io::Error::other)?;
        }
        Ok(roots)
    }
}

/// `n` TCP ports free on 127.0.0.1 right now.
pub fn free_tcp_ports(n: usize) -> io::Result<Vec<u16>> {
    let held = (0..n).map(|_| TcpListener::bind("127.0.0.1:0")).collect::<io::Result<Vec<_>>>()?;
    held.iter().map(|l| Ok(l.local_addr()?.port())).collect()
}

/// Connects to `addr` by TLS as `name` (checked against `roots`), sends
/// `request`, and returns the server's certificate chain and everything
/// it sent back.
pub fn tls_exchange(addr: SocketAddr, name: &str, roots: &RootCertStore, request: &[u8]) -> io::Result<(Vec<CertificateDer<'static>>, Vec<u8>)> {
    tls_exchange_after(addr, &[], name, roots, request)
}

/// As [`tls_exchange`], but sending `prefix` on the connection before the handshake (a
/// PROXY protocol header, say).
pub fn tls_exchange_after(addr: SocketAddr, prefix: &[u8], name: &str, roots: &RootCertStore, request: &[u8]) -> io::Result<(Vec<CertificateDer<'static>>, Vec<u8>)> {
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_root_certificates(roots.clone())
        .with_no_client_auth();
    let server = ServerName::try_from(name.to_string()).map_err(io::Error::other)?;
    let conn = rustls::ClientConnection::new(Arc::new(config), server).map_err(io::Error::other)?;
    let mut tcp = TcpStream::connect(addr)?;
    tcp.set_read_timeout(Some(Duration::from_secs(10)))?;
    tcp.write_all(prefix)?;
    let mut s = rustls::StreamOwned::new(conn, tcp);
    s.write_all(request)?;
    s.flush()?;
    let mut out = Vec::new();
    match s.read_to_end(&mut out) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof && !out.is_empty() => {}
        Err(e) => return Err(e),
    }
    let chain = s.conn.peer_certificates().map(<[_]>::to_vec).unwrap_or_default();
    Ok((chain, out))
}
