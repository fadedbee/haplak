//! Running an app: the node, the database, mail, users and the pages, started in order and
//! stopped in the reverse.
//!
//! ```ignore
//! fn main() -> haplak::Result<()> {
//!     haplak::App::new(shop::models()?)
//!         .name("The Shop")
//!         .catalogue(shop::CATALOGUE)
//!         .run(shop::router)
//! }
//! ```

use crate::config::Config;
use crate::core::security::Security;
use crate::up;
use crate::core::code::{NodeCode, every_node_knows};
use haplak_db::{ClusterTime, Database, Index, Migrated, Model, TableId, Models, Tx};
use haplak_view::{Catalogue, ClientAddr, I18n, SessionCookie};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

/// Any error starting or running an app.
pub type Error = Box<dyn std::error::Error + Send + Sync>;
/// `haplak::Result<()>`, for an app's `main`.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// How long [`Running::stop`] waits for open connections (live pages' WebSockets) to close
/// before closing them.
pub const STOP_GRACE: Duration = Duration::from_secs(5);

type Migration = Arc<dyn Fn(&Database) -> Result<Migrated, haplak_db::Error> + Send + Sync>;

/// What makes the users' config, once the node's own is known.
#[cfg(feature = "auth")]
type AuthFrom = Box<dyn Fn(&Config) -> Result<haplak_auth::AuthConfig, String> + Send + Sync>;

type Deadline = Box<dyn FnOnce(&Arc<Database>) -> Result<(), haplak_db::Error> + Send>;

/// An app: its models and messages, and how to build its pages. [`App::run`] serves it (or
/// runs a subcommand) from the command line; [`App::start`] starts it from a [`Config`], for
/// tests and for programs that serve other things too.
pub struct App {
    models: Models,
    catalogues: Vec<Catalogue>,
    name: String,
    locale: String,
    #[cfg(feature = "auth")]
    auth: Option<AuthFrom>,
    /// Each migration: its model's name, id and new version, and how to run it.
    migrations: Vec<(&'static str, TableId, u32, Migration)>,
    /// Each deadline's handler, to give the database once it is open.
    deadlines: Vec<Deadline>,
    #[cfg(feature = "mail")]
    transport: Option<Arc<dyn haplak_mail::Transport>>,
    #[cfg(feature = "mail")]
    transport_from: Option<TransportFrom>,
    security: Security,
    settings: Option<SettingsType>,
}

/// Makes the mail transport, once the database is open: see [`App::mail_transport_with`].
#[cfg(feature = "mail")]
type TransportFrom = Box<dyn Fn(&Config, &Arc<Database>, &Arc<[u8]>) -> Result<Arc<dyn haplak_mail::Transport>, String> + Send + Sync>;

/// The app's settings struct, for the command line: its flags, and what they say.
#[derive(Clone, Copy)]
pub(crate) struct SettingsType {
    /// Adds its flags to a command.
    pub(crate) augment: fn(clap::Command) -> clap::Command,
    /// Its fields, from the parsed command line (with the defaults of flags not given).
    pub(crate) parse: fn(&clap::ArgMatches) -> Result<serde_json::Value, String>,
    /// A config's `app` object, checked, with every field (defaults filled in).
    pub(crate) complete: fn(&serde_json::Value) -> Result<serde_json::Value, String>,
}

/// An app's settings struct, for [`App::settings`]: clap's `Args`, serde's traits, and a
/// `Default` (from [`crate::config::defaults`]).
pub trait Settings: clap::Args + clap::FromArgMatches + serde::Serialize + serde::de::DeserializeOwned + Default {}

impl<S: clap::Args + clap::FromArgMatches + serde::Serialize + serde::de::DeserializeOwned + Default> Settings for S {}

/// The settings in a config's `app` object (its defaults if there is none).
fn settings_from<S: Settings>(app: &serde_json::Value) -> Result<S, String> {
    if app.is_null() {
        return Ok(S::default());
    }
    serde_json::from_value(app.clone()).map_err(|e| format!("the \"app\" settings: {e}"))
}

/// What an app's router is built from: the running node's database, users, messages and
/// secrets.
#[derive(Clone)]
pub struct Context {
    pub db: Arc<Database>,
    /// The users (with `auth`), email on.
    #[cfg(feature = "auth")]
    pub auth: Arc<haplak_auth::Auth>,
    /// Every catalogue: haplak-view's, the features' and the app's.
    pub i18n: Arc<I18n>,
    /// The session cookie, signed with the secret.
    pub sessions: SessionCookie,
    /// The secret every node signs cookies and forms with.
    pub secret: Arc<[u8]>,
    /// This node's id.
    pub node: u16,
    pub config: Config,
    /// This node's certificate, with `tls` in the config: for protocols of the app's own, and
    /// to change its names.
    #[cfg(feature = "tls")]
    pub tls: Option<haplak_tls::TlsHandle>,
    pub(crate) services: crate::tcp::Services,
}

impl Context {
    /// The app's settings (see [`App::settings`]): the config's `"app"` object, with the
    /// flags given over it, and the defaults for what neither gives.
    pub fn settings<S: Settings>(&self) -> Result<S, String> {
        self.config.settings()
    }
}

impl Config {
    /// The app's settings, as [`Context::settings`].
    pub fn settings<S: Settings>(&self) -> Result<S, String> {
        settings_from(&self.app)
    }
}

/// A started app.
pub struct Running {
    /// Where it serves plain HTTP (the port chosen, if the config asked for port 0). With
    /// `tls`, it only sends visitors to [`Running::https`].
    pub addr: SocketAddr,
    /// Where it serves HTTPS, with `tls`.
    pub https: Option<SocketAddr>,
    pub context: Context,
    shutdown: Option<tokio::sync::watch::Sender<bool>>,
    servers: Vec<tokio::task::JoinHandle<std::io::Result<()>>>,
    #[cfg(feature = "tls")]
    tls: Option<haplak_tls::Tls>,
    #[cfg(feature = "mail")]
    mailer: Option<haplak_mail::Deliverer>,
}

impl App {
    /// An app with these models (its own: the features add theirs).
    pub fn new(models: Models) -> App {
        let name = std::env::args().next().map(|a| std::path::Path::new(&a).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(a)).unwrap_or_else(|| "app".into());
        App {
            models,
            catalogues: Vec::new(),
            name,
            locale: "en-GB".into(),
            #[cfg(feature = "auth")]
            auth: None,
            migrations: Vec::new(),
            deadlines: Vec::new(),
            #[cfg(feature = "mail")]
            transport: None,
            #[cfg(feature = "mail")]
            transport_from: None,
            security: Security::strict(),
            settings: None,
        }
    }

    /// The security headers every response gets ([`Security::strict`] until set): a strict
    /// Content Security Policy, and no framing, sniffing or leaking of addresses.
    pub fn security(mut self, security: Security) -> App {
        self.security = security;
        self
    }

    /// The app's own settings, `S`: its fields are flags of the app's binary
    /// (`--report-hour 9`), and fields of the config file's `"app"` object; a flag given
    /// overrides the file, as the framework's own do. The router reads them with
    /// [`Context::settings`].
    pub fn settings<S: Settings>(mut self) -> App {
        self.settings = Some(SettingsType {
            augment: |cmd| S::augment_args(cmd),
            parse: |matches| {
                let s = S::from_arg_matches(matches).map_err(|e| e.to_string())?;
                serde_json::to_value(s).map_err(|e| e.to_string())
            },
            complete: |app| serde_json::to_value(settings_from::<S>(app)?).map_err(|e| e.to_string()),
        });
        self
    }

    /// The settings type, for the command line.
    pub(crate) fn settings_type(&self) -> Option<SettingsType> {
        self.settings
    }

    /// The app's name, as people see it: in emails' sender and text. The binary's name until
    /// set.
    pub fn name(mut self, name: impl Into<String>) -> App {
        self.name = name.into();
        self
    }

    /// The locale a viewer gets when the app has none of theirs (`en-GB` until set).
    pub fn default_locale(mut self, locale: impl Into<String>) -> App {
        self.locale = locale.into();
        self
    }

    /// Adds the app's messages, beside haplak-view's and the features'.
    pub fn catalogue(mut self, catalogue: Catalogue) -> App {
        self.catalogues.push(catalogue);
        self
    }

    /// Sets how users register and log in. Without it, the defaults, with the app's name.
    #[cfg(feature = "auth")]
    pub fn auth(self, config: haplak_auth::AuthConfig) -> App {
        self.auth_with(move |_| Ok(config.clone()))
    }

    /// As [`App::auth`], when how users log in depends on the node's config, or on the app's
    /// settings in it ([`Config::settings`]): the first user's address, say. An error stops
    /// the app from starting.
    #[cfg(feature = "auth")]
    pub fn auth_with(mut self, config: impl Fn(&Config) -> Result<haplak_auth::AuthConfig, String> + Send + Sync + 'static) -> App {
        self.auth = Some(Box::new(config));
        self
    }

    /// Sends email through this transport instead of the config's (a shared
    /// `haplak_mail::Memory`, in tests). It wins over [`App::mail_transport_with`], so a test
    /// harness can set it on any app.
    #[cfg(feature = "mail")]
    pub fn mail_transport(mut self, transport: Arc<dyn haplak_mail::Transport>) -> App {
        self.transport = Some(transport);
        self
    }

    /// As [`App::mail_transport`], for a transport that needs the database, or the cluster's
    /// secret, or the node's config: an app that is a mail server itself, say. It's made once
    /// the database is open, before the router. An error stops the app from starting.
    #[cfg(feature = "mail")]
    pub fn mail_transport_with(mut self, make: impl Fn(&Config, &Arc<Database>, &Arc<[u8]>) -> Result<Arc<dyn haplak_mail::Transport>, String> + Send + Sync + 'static) -> App {
        self.transport_from = Some(Box::new(make));
        self
    }

    /// Migrates model `New` from its older version `Old` (rewriting the rows still stored as
    /// `Old`, see [`Database::migrate_from`]): in the background, once every node's code knows
    /// the new version. Tools that read old rows (exports) use the same function.
    ///
    /// A new version of a model that has rows needs this, or [`App::migrate`]: without, the app
    /// refuses to start, rather than find a row it can't read later.
    pub fn migrate_from<Old: Model, New: Model>(mut self, upgrade: impl Fn(Old) -> New + Send + Sync + 'static) -> Result<App, haplak_db::Error> {
        let upgrade = Arc::new(upgrade);
        let for_tools = upgrade.clone();
        self.models = std::mem::take(&mut self.models).upgrade::<Old, New>(move |old| for_tools(old))?;
        self.migrations.push((New::NAME, New::TABLE_ID, New::VERSION, Arc::new(move |db: &Database| db.migrate_from::<Old, New>(|old| upgrade(old)))));
        Ok(self)
    }

    /// As [`App::migrate_from`], for a version of `M` that can read its older rows as they are:
    /// each field it has gained has `#[serde(default)]`, or only its indexes have changed.
    ///
    /// ```ignore
    /// haplak::App::new(models).migrate::<Product>()
    /// ```
    pub fn migrate<M: Model>(mut self) -> App {
        self.models = std::mem::take(&mut self.models).reads_older::<M>();
        self.migrations.push((M::NAME, M::TABLE_ID, M::VERSION, Arc::new(|db: &Database| db.migrate::<M>())));
        self
    }

    /// What to do once a `#[deadline]` field has passed: `handler` gets the row and the time,
    /// in a transaction that commits on one node of the cluster, once. It must delete the row,
    /// or set its deadline later (see [`Database::on_deadline`]).
    ///
    /// ```ignore
    /// haplak::App::new(models).on_deadline(BasketIndex::empty_at, empty_basket)
    ///
    /// fn empty_basket(tx: &mut Tx, basket: Basket, now: ClusterTime) -> Result<(), Error> { .. }
    /// ```
    ///
    /// A handler that needs the app's settings, or its messages, is given in the router
    /// instead, with `ctx.db.on_deadline(..)`. Every `#[deadline]` needs one or the other: the
    /// app refuses to start without.
    pub fn on_deadline<M: Model>(mut self, index: Index<M, ClusterTime>, handler: impl Fn(&mut Tx, M, ClusterTime) -> Result<(), haplak_db::Error> + Send + Sync + 'static) -> App {
        self.deadlines.push(Box::new(move |db| db.on_deadline(index, handler)));
        self
    }

    /// The app's models, with the enabled features' (`auth`'s users, `mail`'s outbox), and
    /// the framework's own (which code each node runs).
    pub fn models(&self) -> Result<Models, haplak_db::Error> {
        let models = self.models.clone().define::<NodeCode>()?;
        #[cfg(feature = "auth")]
        let models = haplak_auth::models(models)?;
        #[cfg(all(feature = "mail", not(feature = "auth")))]
        let models = haplak_mail::models(models)?;
        Ok(models)
    }

    /// Every catalogue: haplak-view's, the features', and the app's; offering only the
    /// languages the app's own catalogues are in (if it has any).
    pub fn i18n(&self) -> Result<Arc<I18n>, String> {
        let mut catalogues = vec![haplak_view::CATALOGUE, crate::CATALOGUE];
        #[cfg(feature = "auth")]
        catalogues.push(haplak_auth::CATALOGUE);
        catalogues.extend(self.catalogues.iter().cloned());
        let i18n = I18n::new(&catalogues, &self.locale)?;
        // The languages the app's own messages are in: a library's other translations don't
        // make the app speak them.
        let mut spoken: Vec<&str> = Vec::new();
        for (tag, _, _) in self.catalogues.iter().flat_map(|c| c.0.iter()) {
            if !spoken.contains(tag) {
                spoken.push(tag);
            }
        }
        Ok(Arc::new(if spoken.is_empty() { i18n } else { i18n.only(&spoken) }))
    }

    /// Serves the app, or runs the subcommand given, from the command line (see the crate's
    /// documentation for the subcommands).
    pub fn run(self, router: impl FnOnce(&Context) -> Result<axum::Router, String>) -> Result<()> {
        crate::cli::run(self, router)
    }

    /// Starts the app from `config`: spawns the node, opens the database (waiting for a
    /// quorum), starts the mail worker and the users, builds the router with `router`, adds
    /// `/up`, and serves it. Returns once it serves.
    pub async fn start(self, config: Config, router: impl FnOnce(&Context) -> Result<axum::Router, String>) -> Result<Running> {
        let secret: Arc<[u8]> = std::fs::read(&config.secret_file).map_err(|e| format!("{}: {e}", config.secret_file.display()))?.into();
        let models = self.models()?;
        let i18n = self.i18n()?;

        // The node, and the database kept in step with its log.
        let node = haplak_consensus::spawn(config.node.clone())?;
        let id = node.id();
        let db_config = config.db.clone();
        let known: Vec<(TableId, u32)> = models.schema().models.iter().map(|(m, def)| (*m, def.version)).collect();
        let db = Arc::new(tokio::task::spawn_blocking(move || Database::open(node, models, db_config)).await??);
        // Nothing is written until this node serves (a quorum functioning, and caught up),
        // however long that takes: on a cluster's first start its nodes come up one by one,
        // and a node that gave up and exited would only hold the others back.
        wait_until_serving(&db, id).await?;
        // Which model versions this node's code knows, for migrations to wait on.
        let code = NodeCode { node: id, models: known };
        db.write_async(move |tx| tx.put(code.clone())).await?;
        let status = db.node().status().snapshot();
        if status.snapshots_installed > 0 {
            println!("n{id}: caught up from a snapshot of a peer's database (the log now starts at slot {})", status.log_base);
        }

        // Migrations, in the background. Each waits until every node's code knows the new
        // version (once one finishes, older code can no longer write the model, so in a
        // rolling upgrade it must wait for the last node), then runs.
        if !self.migrations.is_empty() {
            let (db, migrations) = (db.clone(), self.migrations);
            std::thread::spawn(move || {
                for (name, model, version, migrate) in migrations {
                    if !wait_for_every_node(&db, id, name, model, version) {
                        return;
                    }
                    if let Err(e) = migrate(&db) {
                        eprintln!("n{id}: migrating {name}: {e}");
                    }
                }
            });
        }

        #[cfg(feature = "auth")]
        let auth_config = {
            let mut c = match &self.auth {
                Some(from) => from(&config)?,
                None => haplak_auth::AuthConfig { app_name: self.name.clone(), ..Default::default() },
            };
            if c.base_url.is_none() {
                c.base_url = config.base_url.clone();
            }
            c
        };

        // Email: queued in the database, sent by a worker on every node (each email by one).
        #[cfg(feature = "mail")]
        let mailer = {
            let transport = match (&self.transport, &self.transport_from) {
                (Some(t), _) => t.clone(),
                (None, Some(make)) => make(&config, &db, &secret)?,
                (None, None) => config.mail.transport(&format!("n{id}"))?,
            };
            #[cfg(feature = "auth")]
            let sender = auth_config.app_name.clone();
            #[cfg(not(feature = "auth"))]
            let sender = self.name.clone();
            haplak_mail::deliver(db.clone(), transport, config.mail.from_address(&sender))
        };

        #[cfg(feature = "tls")]
        let https = config.tls.is_some();
        #[cfg(not(feature = "tls"))]
        let https = false;
        // Over HTTPS, the browser sends the session cookie over HTTPS only.
        let sessions = SessionCookie::new(&secret, "session").secure(https);
        #[cfg(feature = "auth")]
        let first_user = auth_config.first_user.clone().unwrap_or_default();
        #[cfg(feature = "auth")]
        let auth = Arc::new(haplak_auth::Auth::new(db.clone(), sessions.clone(), &secret, auth_config).with_mail(i18n.clone()));

        let (shutdown, stopped) = tokio::sync::watch::channel(false);
        // With `tls`, the certificate: ordered in the background, if the node has none yet.
        #[cfg(feature = "tls")]
        let tls = match &config.tls {
            Some(tls_config) => {
                let tls = haplak_tls::start(tls_config.clone(), &config.node.clone().normalise()?, db.node())?;
                // For the status page, which shows its names and expiry.
                #[cfg(feature = "auth")]
                crate::status::note_certificate(&db, Arc::new(tls.handle()));
                Some(tls)
            }
            None => None,
        };
        let context = Context {
            db: db.clone(),
            #[cfg(feature = "auth")]
            auth: auth.clone(),
            i18n,
            sessions,
            secret,
            node: id,
            config: config.clone(),
            #[cfg(feature = "tls")]
            tls: tls.as_ref().map(haplak_tls::Tls::handle),
            services: crate::tcp::Services::new(stopped.clone()),
        };
        // Deadlines: the app's own, then any its router gives. One with none would pass, and
        // nothing would happen.
        for give in self.deadlines {
            give(&db)?;
        }
        let routes = router(&context)?;
        if let Some(missing) = db.unhandled_deadlines().first() {
            let (model, field) = missing.split_once('.').unwrap_or((missing, ""));
            return Err(format!("{missing} is a #[deadline], but nothing says what to do once it passes: add .on_deadline({model}Index::{field}, ..) to the App, or ctx.db.on_deadline(..) to its router").into());
        }
        let security = Arc::new(self.security);
        // `/up` and `/metrics`, for operators and their tools, beside the app's own routes;
        // every response counted for `/metrics`.
        let counters = Arc::new(crate::metrics::Counters::default());
        let operations = || up::router(db.clone()).merge(crate::metrics::router(db.clone(), config.db.path.clone(), counters.clone()));
        let app = crate::metrics::counted(crate::serving::secured(routes.merge(operations()), security.clone(), https), counters.clone());

        // The users: migrated if need be, and the first user, an admin; the node that
        // registers them shows the password, once.
        #[cfg(feature = "auth")]
        tokio::spawn(async move {
            match auth.start().await {
                Ok(Some(password)) => println!("n{id}: registered the first user, {first_user}, with password {password} (change it on the account page)"),
                Ok(None) => {}
                Err(e) => eprintln!("n{id}: could not register the first user: {e}"),
            }
        });

        let stopping = move || {
            let mut stopped = stopped.clone();
            async move {
                let _ = stopped.wait_for(|s| *s).await;
            }
        };
        let listener = tokio::net::TcpListener::bind(config.http).await?;
        let addr = listener.local_addr()?;
        let mut servers = Vec::new();

        // With `tls`: HTTPS on its own address, and the plain address sending visitors there.
        #[cfg(feature = "tls")]
        let (https_addr, app) = match &tls {
            Some(tls) => {
                let tcp = tokio::net::TcpListener::bind(config.https_addr()).await?;
                let tls_listener = crate::serving::TlsListener::new(tcp, tls.server_config(), config.proxy_protocol)?;
                let https_addr = axum::serve::Listener::local_addr(&tls_listener)?;
                let stopped = stopping();
                servers.push(tokio::spawn(async move {
                    axum::serve(tls_listener, app.into_make_service_with_connect_info::<ClientAddr>()).with_graceful_shutdown(stopped).await
                }));
                // Behind haplak-mux, visitors reach HTTPS on 443, not on the node's own port.
                let public_port = if config.proxy_protocol { 443 } else { https_addr.port() };
                let plain = crate::metrics::counted(crate::serving::secured(crate::serving::redirect(operations(), public_port), security, false), counters.clone());
                (Some(https_addr), plain)
            }
            None => (None, app),
        };
        #[cfg(not(feature = "tls"))]
        let https_addr = None;

        let stopped = stopping();
        let service = app.into_make_service_with_connect_info::<ClientAddr>();
        servers.push(if config.proxy_protocol {
            let listener = crate::serving::ProxyListener::new(listener)?;
            tokio::spawn(async move { axum::serve(listener, service).with_graceful_shutdown(stopped).await })
        } else {
            tokio::spawn(async move { axum::serve(listener, service).with_graceful_shutdown(stopped).await })
        });
        Ok(Running {
            addr,
            https: https_addr,
            context,
            shutdown: Some(shutdown),
            servers,
            #[cfg(feature = "tls")]
            tls,
            #[cfg(feature = "mail")]
            mailer: Some(mailer),
        })
    }
}

/// Waits until `db`'s node serves, as `/up` judges it: a quorum functioning, and caught up.
/// Once it has waited a few seconds it says, every few seconds, what for. Fails only if the
/// node stops meanwhile.
async fn wait_until_serving(db: &Database, id: u16) -> Result<()> {
    const SAY_EVERY: Duration = Duration::from_secs(5);
    let mut say_at = std::time::Instant::now() + SAY_EVERY;
    loop {
        if let Some(why) = db.stopped() {
            return Err(format!("stopped while waiting to serve: {why}").into());
        }
        let Some(waiting) = up::judge(&db.node().status().snapshot(), db).waiting_for() else { return Ok(()) };
        if std::time::Instant::now() >= say_at {
            println!("n{id}: {waiting}");
            say_at += SAY_EVERY;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Waits until every node has said its code knows `model` at `version` (see [`NodeCode`]),
/// saying once that it's waiting. False if the database stops first.
fn wait_for_every_node(db: &Database, id: u16, name: &str, model: TableId, version: u32) -> bool {
    let nodes = db.node().cluster_size() as u16;
    let mut said = false;
    loop {
        match db.read(haplak_db::Freshness::Local, |tx| tx.all::<NodeCode>()) {
            Ok(rows) if every_node_knows(&rows, nodes, model, version) => return true,
            Ok(_) if !said => {
                println!("n{id}: migrating {name} to version {version} once every node runs code that knows it");
                said = true;
            }
            Ok(_) => {}
            Err(_) => return false,
        }
        std::thread::sleep(MIGRATION_WAIT);
    }
}

/// How often a waiting migration looks again.
const MIGRATION_WAIT: Duration = Duration::from_millis(500);

impl Running {
    /// The app's URL (`http://127.0.0.1:8080`, or with `tls`, `https://[::]:443`).
    pub fn url(&self) -> String {
        match self.https {
            Some(https) => format!("https://{https}"),
            None => format!("http://{}", self.addr),
        }
    }

    /// Waits until this node's database stops by itself, and says why: it has met a change it
    /// can't read, its disk has failed, or its contents differ from the other nodes'. Nothing
    /// can be saved here from then on, so a program should exit ([`App::run`] does), for
    /// visitors to be sent to the other nodes.
    pub async fn failed(&self) -> String {
        loop {
            if let Some(why) = self.context.db.stopped() {
                return why;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Stops serving (waiting up to [`STOP_GRACE`] for open connections), then the mail
    /// worker, then deadlines and the database (with a last durable commit), then the node, so a node
    /// stopped in a test no longer takes part in the cluster.
    pub async fn stop(mut self) -> Result<()> {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(true);
        }
        for mut server in std::mem::take(&mut self.servers) {
            match tokio::time::timeout(STOP_GRACE, &mut server).await {
                Ok(served) => served??,
                Err(_) => server.abort(),
            }
        }
        // The app's own services, each within the same grace.
        for service in self.context.services.take() {
            let _ = service.await;
        }
        #[cfg(feature = "tls")]
        if let Some(tls) = self.tls.take() {
            tokio::task::spawn_blocking(move || tls.shutdown()).await?;
        }
        #[cfg(feature = "mail")]
        if let Some(mailer) = self.mailer.take() {
            mailer.stop();
        }
        let db = self.context.db.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            db.stop()?;
            Ok(db.node().stop()?)
        })
        .await??;
        Ok(())
    }
}
