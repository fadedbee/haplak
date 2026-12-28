//! Two-factor login (the `totp` feature): codes from an authenticator app, optional for
//! each user, and required of admins if `AuthConfig::admins_need_2fa` says so.
//!
//! - **Turning it on** takes the password again; a new secret is saved unconfirmed (sealed,
//!   see [`crate::pure::totp::seal`]), shown as a QR code, and the first correct code
//!   confirms it and gives ten recovery codes, shown once.
//! - **Logging in** with it: the password puts the session in a pending login (not a
//!   login), and `/login/code` takes a code, or a recovery code. Checking it is a write on
//!   the user's [`TwoFactor`] row, so a code works once on any node (its step is recorded),
//!   and five wrong codes lock the user's code step for 15 minutes on every node.
//! - **Turning it off**, and new recovery codes, take the password and a current code.
//!
//! A build without the feature can't check codes, so a user with one is refused at login
//! ([`crate::Login::CodeUnavailable`]), never let in without it.

use crate::auth::{Auth, Refused};
use crate::pure::models::{RecoveryCode, RecoveryCodeIndex, TwoFactor, User};
use crate::pure::totp::{self, RECOVERY_CODES};
use haplak_db::{AgreedTime, Committed, Error, Freshness, Id, Ref, Tx};
use haplak_view::{Lang, msg};
use std::net::IpAddr;
use std::time::Duration;

/// Wrong codes in a row before a user's code step is locked, and for how long.
pub const CODE_FAILURES: u32 = 5;
pub const CODE_LOCK: Duration = Duration::from_secs(15 * 60);

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("the operating system's randomness");
    b
}

/// New recovery codes, from the operating system's randomness.
fn new_recovery_codes() -> Vec<String> {
    let mut bytes = [0u8; 256];
    let mut used = bytes.len();
    totp::recovery_codes(|| {
        if used == bytes.len() {
            getrandom::fill(&mut bytes).expect("the operating system's randomness");
            used = 0;
        }
        used += 1;
        bytes[used - 1]
    })
}

/// Gives `t` the recovery codes with these hashes, in `tx`, in place of any it had.
fn replace_recovery_codes(tx: &mut Tx, t: &TwoFactor, hashes: &[String]) -> Result<(), Error> {
    for old in tx.belonging_to::<RecoveryCode>(t)? {
        tx.delete::<RecoveryCode, _>(&(*old.two_factor.id(), old.number))?;
    }
    for (number, hash) in (1..).zip(hashes) {
        tx.insert(RecoveryCode { two_factor: Ref::of(t), number, hash: hash.clone() })?;
    }
    Ok(())
}

/// How checking a code went, as its transaction leaves it (a wrong code is counted, so the
/// transaction commits either way).
enum Checked {
    Ok(User),
    Recovery(User),
    Wrong,
    Locked,
}

/// A QR code of `text`, as inline SVG: its colours are attributes, not styles, so a strict
/// Content Security Policy allows it. (The XML declaration is dropped: in HTML it's noise.)
pub fn qr_svg(text: &str) -> String {
    match qrcode::QrCode::new(text.as_bytes()) {
        Ok(code) => {
            let svg = code.render::<qrcode::render::svg::Color>().min_dimensions(200, 200).quiet_zone(true).build();
            svg.find("<svg").map_or(svg.clone(), |at| svg[at..].to_string())
        }
        Err(_) => String::new(),
    }
}

impl Auth {
    fn key(&self) -> [u8; 32] {
        totp::sealing_key(&self.secret)
    }

    /// User `id`'s two-factor login, as this node has it.
    pub fn two_factor_of(&self, id: u64) -> Option<TwoFactor> {
        self.db.read(Freshness::Local, move |tx| tx.get::<TwoFactor, _>(&Id::<User>::new(id))).ok().flatten()
    }

    /// How many recovery codes user `id` has left, as this node has them.
    pub fn recovery_codes_left(&self, id: u64) -> usize {
        let login = Id::<TwoFactor>::new(Id::new(id));
        self.db.read(Freshness::Local, move |tx| tx.count_by(RecoveryCodeIndex::two_factor, &login)).unwrap_or(0)
    }

    /// Starts turning on `me`'s two-factor login, if `password` is theirs: a new secret,
    /// saved unconfirmed (replacing one not yet confirmed). The secret, for the page to show
    /// (as a QR code, and in base32). Refused if they already have one.
    pub async fn begin_two_factor(&self, client: Option<IpAddr>, me: &User, password: &str) -> Result<Vec<u8>, Refused> {
        self.check_password(client, me.id, password).await?;
        let secret = random_bytes::<{ totp::SECRET_BYTES }>().to_vec();
        let sealed = totp::seal(&self.key(), random_bytes::<12>(), me.id, &secret);
        let id = me.id;
        let written = self
            .db
            .write_async(move |tx| {
                let user: User = tx.get(&id)?.ok_or_else(|| haplak_db::refused("auth-not-allowed"))?;
                if tx.get::<TwoFactor, _>(&Id::<User>::new(id))?.is_some_and(|t| t.confirmed) {
                    return Err(haplak_db::refused("auth-2fa-already"));
                }
                let row = TwoFactor { account: Ref::of(&user), secret: sealed.clone(), confirmed: false, last_step: 0, failures: 0, locked_until: None, enabled_at: None };
                tx.upsert(row)?;
                Ok(())
            })
            .await;
        written.map_err(Refused::from_write)?;
        Ok(secret)
    }

    /// Confirms `me`'s new two-factor login with its first correct code: from now on they
    /// log in with codes. Their recovery codes, to show once. Emails them (in `lang`).
    pub async fn confirm_two_factor(&self, me: &User, code: &str, lang: Option<&Lang>) -> Result<Vec<String>, Refused> {
        let row = self.db.read_async(Freshness::Latest, {
            let id = me.id;
            move |tx| tx.get::<TwoFactor, _>(&Id::<User>::new(id))
        });
        let row = row.await.map_err(Refused::Unavailable)?.filter(|t| !t.confirmed).ok_or(Refused::NotAllowed)?;
        let secret = totp::open(&self.key(), me.id, &row.secret).ok_or(Refused::NotAllowed)?;
        let step = totp::verify(&secret, code, self.db.now().unix_secs(), 0).ok_or(Refused::Wrong)?;
        let codes = new_recovery_codes();
        let hashes: Vec<String> = codes.iter().map(|c| totp::recovery_hash(c)).collect();
        let notice = lang.and_then(|l| self.notice_parts(l, "on"));
        let (id, sealed) = (me.id, row.secret.clone());
        let written = self
            .db
            .write_async(move |tx| {
                let mut t: TwoFactor = tx.get(&Id::<User>::new(id))?.ok_or_else(|| haplak_db::refused("auth-not-allowed"))?;
                if t.confirmed || t.secret != sealed {
                    return Err(haplak_db::refused("auth-not-allowed")); // confirmed or replaced meanwhile
                }
                t.confirmed = true;
                t.last_step = step;
                t.enabled_at = Some(AgreedTime::on_commit());
                replace_recovery_codes(tx, &t, &hashes)?;
                tx.update(t)?;
                if let (Some(n), Some(u)) = (&notice, tx.get::<User, _>(&id)?) {
                    n.queue(tx, &u)?;
                }
                Ok(())
            })
            .await;
        written.map_err(Refused::from_write)?;
        Ok(codes)
    }

    /// Checks a code (or a recovery code) for user `id`'s login: the user, if it's right.
    /// Counted per network as a login is, and per user on every node.
    pub async fn check_code(&self, client: Option<IpAddr>, id: u64, code: &str, lang: Option<&Lang>) -> Result<Committed<User>, Refused> {
        let net = client.map(haplak_view::Network::of);
        if let Some(n) = net
            && self.lockout.lock().unwrap().locked(n, self.db.now()).is_some()
        {
            return Err(Refused::LockedOut);
        }
        let key = self.key();
        let now = self.db.now();
        let notice = lang.and_then(|l| self.notice_parts(l, "recovery"));
        let typed = code.trim().to_string();
        let written = self
            .db
            .write_async(move |tx| {
                let mut t = tx.get::<TwoFactor, _>(&Id::<User>::new(id))?.filter(|t| t.confirmed).ok_or_else(|| haplak_db::refused("auth-code-wrong"))?;
                let user = tx.get::<User, _>(&id)?.filter(|u| !u.disabled).ok_or_else(|| haplak_db::refused("auth-code-wrong"))?;
                if t.locked_until.is_some_and(|until| until > now) {
                    return Ok(Checked::Locked);
                }
                let secret = totp::open(&key, id, &t.secret).ok_or_else(|| haplak_db::refused("auth-code-wrong"))?;
                if let Some(step) = totp::verify(&secret, &typed, now.unix_secs(), t.last_step) {
                    t.last_step = step;
                    t.failures = 0;
                    tx.update(t)?;
                    return Ok(Checked::Ok(user));
                }
                let hash = totp::recovery_hash(&typed);
                if let Some(used) = tx.belonging_to::<RecoveryCode>(&t)?.into_iter().find(|c| c.hash == hash) {
                    tx.delete::<RecoveryCode, _>(&(*used.two_factor.id(), used.number))?;
                    t.failures = 0;
                    tx.update(t)?;
                    if let Some(n) = &notice {
                        n.queue(tx, &user)?;
                    }
                    return Ok(Checked::Recovery(user));
                }
                t.failures += 1;
                if t.failures >= CODE_FAILURES {
                    t.failures = 0;
                    t.locked_until = Some(now + CODE_LOCK);
                }
                tx.update(t)?;
                Ok(Checked::Wrong)
            })
            .await
            .map_err(Refused::from_write)?;
        match written.value {
            Checked::Ok(u) | Checked::Recovery(u) => {
                if let Some(n) = net {
                    self.lockout.lock().unwrap().succeeded(n);
                }
                Ok(Committed { value: u, slot: written.slot, index: written.index, time: written.time })
            }
            Checked::Locked => Err(Refused::Invalid(msg!("auth-code-locked"))),
            Checked::Wrong => match self.failed(net) {
                Ok(crate::Login::LockedOut) => Err(Refused::LockedOut),
                _ => Err(Refused::Wrong),
            },
        }
    }

    /// Checks `me`'s password and a current code, without logging in (for turning the
    /// second factor off, or new recovery codes): the code is spent, as at login.
    async fn password_and_code(&self, client: Option<IpAddr>, me: &User, password: &str, code: &str) -> Result<(), Refused> {
        self.check_password(client, me.id, password).await?;
        self.check_code(client, me.id, code, None).await.map(|_| ())
    }

    /// Turns `me`'s two-factor login off, with their password and a current code. Emails
    /// them (in `lang`).
    pub async fn disable_two_factor(&self, client: Option<IpAddr>, me: &User, password: &str, code: &str, lang: Option<&Lang>) -> Result<(), Refused> {
        self.password_and_code(client, me, password, code).await?;
        let notice = lang.and_then(|l| self.notice_parts(l, "off"));
        let id = me.id;
        let written = self
            .db
            .write_async(move |tx| {
                if tx.get::<TwoFactor, _>(&Id::<User>::new(id))?.is_some() {
                    tx.delete::<TwoFactor, _>(&Id::<User>::new(id))?; // and its recovery codes
                }
                if let (Some(n), Some(u)) = (&notice, tx.get::<User, _>(&id)?) {
                    n.queue(tx, &u)?;
                }
                Ok(())
            })
            .await;
        written.map(|_| ()).map_err(Refused::from_write)
    }

    /// New recovery codes for `me` (the old ones stop working), with their password and a
    /// current code: shown once.
    pub async fn new_recovery_codes(&self, client: Option<IpAddr>, me: &User, password: &str, code: &str) -> Result<Vec<String>, Refused> {
        self.password_and_code(client, me, password, code).await?;
        let codes = new_recovery_codes();
        let hashes: Vec<String> = codes.iter().map(|c| totp::recovery_hash(c)).collect();
        let id = me.id;
        let written = self
            .db
            .write_async(move |tx| {
                let t = tx.get::<TwoFactor, _>(&Id::<User>::new(id))?.filter(|t| t.confirmed).ok_or_else(|| haplak_db::refused("auth-not-allowed"))?;
                replace_recovery_codes(tx, &t, &hashes)
            })
            .await;
        written.map_err(Refused::from_write)?;
        debug_assert_eq!(codes.len(), RECOVERY_CODES);
        Ok(codes)
    }

    /// The `otpauth://` URI for `me`'s secret: the app's name, and their username (else
    /// their address).
    pub fn two_factor_uri(&self, me: &User, secret: &[u8]) -> String {
        let account = me.username.as_deref().or(me.email.as_deref()).unwrap_or("");
        totp::uri(&self.config.app_name, account, secret)
    }
}
