//! The thread that keeps a node's certificate current: it decides when to
//! order (see [`crate::core::renew`]), runs the order (see
//! [`crate::core::order`]), has the cluster serve its DNS-01 records, and
//! installs the result.

use crate::acme::Client;
use crate::config::TlsConfig;
use crate::core::names;
use crate::core::order::{parse_directory, Action, Order, Params};
use crate::core::renew::{backoff_ms, parse_ari, plan, Plan, Window};
use crate::store::{new_key, Held, Store};
use crate::tls::CertResolver;
use haplak_consensus::{TxtHandle, TxtRecord};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The longest sleep between looks at the certificate (and at ARI, which
/// may move the window earlier, e.g. when a certificate is to be revoked).
const MAX_SLEEP_S: i64 = 6 * 3600;
/// The longest wait after failed orders.
const MAX_BACKOFF_MS: u64 = 24 * 3600 * 1000;
/// Extra lifetime of the challenge records beyond the order's own limits.
const TXT_SLACK_MS: u64 = 120_000;

/// What the rest of the program tells the thread, waking it from any sleep: to stop, or
/// that the certificate's names have changed.
#[derive(Default)]
pub struct Signal {
    state: Mutex<Told>,
    cv: Condvar,
}

#[derive(Default)]
struct Told {
    stopped: bool,
    /// The extra names to take up, and when.
    names: Option<(Vec<String>, Instant)>,
}

/// Why [`Signal::wait`] returned.
enum Woke {
    Time,
    Stopped,
    Names(Vec<String>),
}

impl Signal {
    pub fn stop(&self) {
        self.state.lock().expect("signal lock").stopped = true;
        self.cv.notify_all();
    }

    pub fn is_stopped(&self) -> bool {
        self.state.lock().expect("signal lock").stopped
    }

    /// Has the thread take up `names` after `delay`, or with names already waiting, at their
    /// time (so a stream of changes can't put it off for ever). `None` cancels those waiting.
    pub fn change_names(&self, names: Option<Vec<String>>, delay: Duration) {
        let mut told = self.state.lock().expect("signal lock");
        let due = told.names.as_ref().map_or_else(|| Instant::now() + delay, |(_, due)| *due);
        told.names = names.map(|n| (n, due));
        self.cv.notify_all();
    }

    /// Sleeps for `d`, or until told to stop or names are due.
    fn wait(&self, d: Duration) -> Woke {
        let deadline = Instant::now() + d;
        let mut told = self.state.lock().expect("signal lock");
        loop {
            let now = Instant::now();
            if told.stopped {
                return Woke::Stopped;
            }
            if let Some((names, _)) = told.names.take_if(|(_, due)| *due <= now) {
                return Woke::Names(names);
            }
            if now >= deadline {
                return Woke::Time;
            }
            let until = told.names.as_ref().map_or(deadline, |(_, due)| deadline.min(*due));
            told = self.cv.wait_timeout(told, until - now).expect("signal lock").0;
        }
    }

    /// Sleeps for `d`; `true` if told to stop meanwhile.
    fn sleep(&self, d: Duration) -> bool {
        let deadline = Instant::now() + d;
        let mut told = self.state.lock().expect("signal lock");
        while !told.stopped {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            told = self.cv.wait_timeout(told, deadline - now).expect("signal lock").0;
        }
        true
    }
}

pub fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn random_fraction() -> f64 {
    let mut b = [0u8; 8];
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b);
    (u64::from_le_bytes(b) >> 11) as f64 / (1u64 << 53) as f64
}

pub struct Manager {
    pub cfg: TlsConfig,
    /// The names every certificate carries, from the config.
    pub base: Vec<String>,
    /// Those and the app's.
    pub names: Vec<String>,
    /// `names`, for others to read.
    pub shown: Arc<RwLock<Vec<String>>>,
    pub zone: String,
    pub tag: String,
    pub quiet: bool,
    pub store: Store,
    pub client: Client,
    pub txt: TxtHandle,
    /// Peers heard from within this long count as serving DNS.
    pub alive: Duration,
    pub resolver: Arc<CertResolver>,
    pub stop: Arc<Signal>,
}

impl Manager {
    fn say(&self, what: &str) {
        if !self.quiet {
            println!("{} {what}", self.tag);
        }
    }

    fn warn(&self, what: &str) {
        eprintln!("{} {what}", self.tag);
    }

    pub fn run(mut self) {
        let mut failures = 0u32;
        while !self.stop.is_stopped() {
            let held = match self.store.load() {
                Ok(h) => h,
                Err(e) => {
                    self.warn(&format!("ignoring the certificate held: {e}"));
                    None
                }
            };
            let now = unix_now();
            // A certificate from another ACME server (staging, before
            // production was chosen, say) is replaced at once.
            let same_server = held.as_ref().is_some_and(|h| h.directory.as_deref() == Some(self.cfg.directory.as_str()));
            let (ari, ari_recheck) = match &held {
                Some(h) if same_server => self.renewal_info(h),
                _ => (None, None),
            };
            let wait_s = match plan(held.as_ref().map(|h| &h.info), &self.names, same_server, now, ari.as_ref().map(|(w, _)| *w), random_fraction()) {
                Plan::At(t) => {
                    let wait = (t - now).min(ari_recheck.unwrap_or(MAX_SLEEP_S)).clamp(1, MAX_SLEEP_S);
                    if failures == 0 {
                        self.say(&format!("certificate good; next look in {wait} s"));
                    }
                    failures = 0;
                    wait as u64
                }
                Plan::Now(why) => {
                    self.say(&format!("ordering a certificate for {} ({why})", self.names.join(", ")));
                    let replaces = held.as_ref().filter(|h| names::same_names(&h.info.names, &self.names)).and(ari.clone()).map(|(_, id)| id);
                    match self.order(replaces) {
                        Ok(()) => {
                            failures = 0;
                            continue;
                        }
                        Err(e) => {
                            failures += 1;
                            let wait = backoff_ms(failures, self.cfg.retry_ms, MAX_BACKOFF_MS);
                            if !self.stop.is_stopped() {
                                self.warn(&format!("certificate order failed: {e}; trying again in {} s", wait / 1000));
                            }
                            if self.rest(Duration::from_millis(wait)) {
                                return;
                            }
                            continue;
                        }
                    }
                }
            };
            if self.rest(Duration::from_secs(wait_s)) {
                return;
            }
        }
    }

    /// Sleeps for `d`, or until the names change (taking them up); `true` if told to stop.
    fn rest(&mut self, d: Duration) -> bool {
        match self.stop.wait(d) {
            Woke::Time => false,
            Woke::Stopped => true,
            Woke::Names(extra) => {
                if let Err(e) = self.store.save_extra_names(&extra) {
                    self.warn(&format!("keeping the names added: {e}"));
                }
                self.names = names::with_extra(&self.base, &extra);
                *self.shown.write().expect("names lock") = self.names.clone();
                false
            }
        }
    }

    /// The server's renewal window for `h` with its ARI identifier, and how
    /// soon to ask again, when the server offers ARI.  Failures to ask are
    /// not errors: renewal falls back to the certificate's lifetime.
    fn renewal_info(&self, h: &Held) -> (Option<(Window, String)>, Option<i64>) {
        let Some(id) = h.info.ari_id() else { return (None, None) };
        let Ok(r) = self.client.get(&self.cfg.directory) else { return (None, None) };
        let Some(base) = parse_directory(&r.body).ok().and_then(|d| d.renewal_info) else { return (None, None) };
        match self.client.get(&format!("{}/{id}", base.trim_end_matches('/'))) {
            Ok(r) if r.status == 200 => match parse_ari(&r.body) {
                Ok(w) => (Some((w, id)), r.retry_after(unix_now()).map(|s| s as i64)),
                Err(_) => (None, None),
            },
            _ => (None, None),
        }
    }

    /// Runs one order to completion, installing the certificate it yields.
    fn order(&mut self, replaces: Option<String>) -> Result<(), String> {
        let key = new_key().map_err(|e| e.to_string())?;
        let mut csr = rcgen::CertificateParams::new(self.names.clone()).map_err(|e| e.to_string())?;
        csr.distinguished_name = rcgen::DistinguishedName::new();
        let csr_der = csr.serialize_request(&key).map_err(|e| e.to_string())?.der().to_vec();
        let params = Params {
            directory: self.cfg.directory.clone(),
            names: self.names.clone(),
            zone: self.zone.clone(),
            contact: self.cfg.contact.clone(),
            jwk: self.client.key().jwk().to_string(),
            thumbprint: self.client.key().thumbprint().to_string(),
            csr_der,
            replaces,
        };
        let (mut order, mut action) = Order::new(params, unix_now());
        let mut published = false;
        let result = loop {
            action = match action {
                Action::Send(req) => match self.client.send(&req) {
                    Ok(r) => order.on_response(r, unix_now()),
                    Err(e) => break Err(e.to_string()),
                },
                Action::Publish(records) => {
                    published = true;
                    match self.publish(&records) {
                        Ok(()) => order.on_published(),
                        Err(e) => break Err(e),
                    }
                }
                Action::Wait(s) => {
                    if self.stop.sleep(Duration::from_secs(s)) {
                        break Err("stopping".into());
                    }
                    order.on_waited()
                }
                Action::Done(chain) => break Ok(chain),
                Action::Failed(e) => break Err(e),
            };
        };
        if published && let Err(e) = self.txt.set(Vec::new()) {
            self.warn(&format!("withdrawing the challenge records: {e}"));
        }
        let chain = result?;
        let key_pem = key.serialize_pem();
        let held = Held::from_pem(&key_pem, &chain)?;
        self.store.save(&key_pem, &chain, &self.cfg.directory).map_err(|e| e.to_string())?;
        self.resolver.set(&held)?;
        self.say(&format!("new certificate for {}, valid until unix time {}", held.info.names.join(", "), held.info.not_after));
        self.deploy_hook();
        Ok(())
    }

    /// Has every node serve `records`, waiting until every node holds them,
    /// or (after `dns_wait_ms`) at least every node that is functioning.
    fn publish(&self, records: &[(String, String)]) -> Result<(), String> {
        let ttl_ms = self.cfg.dns_wait_ms + crate::core::order::POLL_LIMIT_S as u64 * 1000 + TXT_SLACK_MS;
        let ttl_ms = ttl_ms.min(haplak_consensus::core::txt::MAX_TXT_TTL_MS);
        let txt: Vec<TxtRecord> = records.iter().map(|(name, value)| TxtRecord { name: name.clone(), value: value.clone(), ttl_ms }).collect();
        let generation = self.txt.set(txt)?;
        let deadline = Instant::now() + Duration::from_millis(self.cfg.dns_wait_ms);
        loop {
            let acked = self.txt.status().txt_acked(generation);
            if acked.iter().all(|&a| a) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                let functioning = self.txt.status().functioning(self.alive);
                let missing: Vec<String> = acked.iter().zip(&functioning).enumerate().filter(|(_, (a, f))| **f && !**a).map(|(i, _)| i.to_string()).collect();
                if missing.is_empty() {
                    return Ok(());
                }
                return Err(format!("nodes {} did not confirm the challenge records within {} ms", missing.join(", "), self.cfg.dns_wait_ms));
            }
            if self.stop.sleep(Duration::from_millis(50)) {
                return Err("stopping".into());
            }
        }
    }

    fn deploy_hook(&self) {
        let Some(hook) = &self.cfg.deploy_hook else { return };
        let run = std::process::Command::new("sh")
            .arg("-c")
            .arg(hook)
            .env("RENEWED_LINEAGE", self.store.dir())
            .env("RENEWED_DOMAINS", self.names.join(" "))
            .status();
        match run {
            Ok(s) if s.success() => self.say(&format!("deploy hook ran: {hook}")),
            Ok(s) => self.warn(&format!("deploy hook {hook:?} failed: {s}")),
            Err(e) => self.warn(&format!("deploy hook {hook:?} could not run: {e}")),
        }
    }
}
