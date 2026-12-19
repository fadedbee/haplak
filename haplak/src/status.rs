//! The status page (`/admin/status`, with `auth`): this node's view of the cluster, for
//! admins, brought up to date every second. An app adds it to one of its live sessions, so
//! it has the app's layout:
//!
//! ```ignore
//! let admin = haplak::status::pages(admin);
//! ```

use crate::core::status::{Local, View};
use haplak_auth::HasAuth;
use haplak_db::Database;
use haplak_view::{LiveContext, LiveSession, LiveView, Params, Refusal, Rendered, Template, msg};
use std::any::Any;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// Where the page is.
pub const PATH: &str = "/admin/status";

/// How often the page looks again.
const EVERY: Duration = Duration::from_secs(1);

/// Adds the status page to `session` (any session: the page lets only admins in).
pub fn pages<S: HasAuth>(session: LiveSession<S>) -> LiveSession<S> {
    session.live::<StatusLive>(PATH)
}

/// This node's view now, with `connections` WebSockets open to it.
pub fn view(db: &Database, connections: usize) -> View {
    let status = db.node().status().snapshot();
    let now_s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let local = Local { connections, certificate: certificate(db), now_s, failing: db.failing_deadlines() };
    View::of(&status, &crate::up::judge(&status, db), &local)
}

/// What the page asks of a node's certificate: its names, and when it expires.
pub(crate) trait CertificateSource: Send + Sync {
    fn names(&self) -> Vec<String>;
    fn not_after(&self) -> Option<i64>;
}

#[cfg(feature = "tls")]
impl CertificateSource for haplak_tls::TlsHandle {
    fn names(&self) -> Vec<String> {
        haplak_tls::TlsHandle::names(self)
    }
    fn not_after(&self) -> Option<i64> {
        haplak_tls::TlsHandle::not_after(self)
    }
}

/// The certificates of the nodes this process runs, by their database: the page has only the
/// app's state, which needn't hold one, and a process may run several nodes (as tests do).
type Certificates = Vec<(Weak<Database>, Arc<dyn CertificateSource>)>;
static CERTIFICATES: Mutex<Certificates> = Mutex::new(Vec::new());

/// Notes `db`'s node's certificate, for its status page (`App::start` calls it, with `tls`).
#[cfg(feature = "tls")]
pub(crate) fn note_certificate(db: &Arc<Database>, source: Arc<dyn CertificateSource>) {
    let mut certificates = CERTIFICATES.lock().expect("certificates lock");
    certificates.retain(|(d, _)| d.strong_count() > 0 && !std::ptr::eq(d.as_ptr(), Arc::as_ptr(db)));
    certificates.push((Arc::downgrade(db), source));
}

/// `db`'s node's certificate, if it serves HTTPS.
fn certificate(db: &Database) -> Option<crate::core::status::Certificate> {
    let certificates = CERTIFICATES.lock().expect("certificates lock");
    let (_, source) = certificates.iter().find(|(d, _)| d.strong_count() > 0 && std::ptr::eq(d.as_ptr(), db))?;
    Some(crate::core::status::Certificate { names: source.names(), not_after: source.not_after() })
}

/// A letter to the page: time to look again.
#[derive(Clone)]
struct Tick;

/// The live page.
pub struct StatusLive {
    view: View,
}

/// One node, as the template shows it.
struct NodeText {
    id: u16,
    name: String,
    me: bool,
    leader: bool,
    functioning: bool,
    addr: String,
    heard: Option<String>,
    rtt: Option<String>,
    rtt_min: Option<String>,
}

#[derive(Template)]
#[template("status.heex")]
struct StatusPage {
    heading: String,
    state: String,
    serving: bool,
    cluster: String,
    quorum: String,
    quorum_short: bool,
    leader: String,
    applied: String,
    log: String,
    clock: String,
    clock_out: bool,
    digests: String,
    digests_bad: bool,
    blobs: String,
    up_for: String,
    connections: String,
    dropped: String,
    certificate: Option<String>,
    certificate_bad: bool,
    deadlines: Vec<String>,
    nodes: Vec<NodeText>,
}

#[haplak_view::async_trait]
impl<S: HasAuth> LiveView<S> for StatusLive {
    async fn mount(ctx: &mut LiveContext<S>, _: &Params) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("haplak-status-title")));
        let auth = ctx.state().auth();
        let Some(me) = auth.user(ctx.session()).await else { return Err(Refusal::Redirect(haplak_auth::paths::login())) };
        if !me.admin {
            return Err(Refusal::Status(403, msg!("haplak-status-forbidden")));
        }
        let view = view(&auth.db, ctx.open_connections());
        ctx.send_interval(EVERY, Tick);
        Ok(StatusLive { view })
    }

    async fn handle_info(&mut self, ctx: &mut LiveContext<S>, message: Box<dyn Any + Send>) {
        if message.is::<Tick>() {
            self.view = view(&ctx.state().auth().db, ctx.open_connections());
        }
    }

    fn render(&self, ctx: &LiveContext<S>) -> Rendered {
        let v = &self.view;
        let t = |m| ctx.t(m);
        let nodes = v
            .nodes
            .iter()
            .map(|n| NodeText {
                id: n.id,
                name: n.name.clone(),
                me: n.me,
                leader: n.leader,
                functioning: n.functioning,
                addr: n.addr.clone(),
                heard: n.heard.as_ref().map(t),
                rtt: n.rtt.as_ref().map(t),
                rtt_min: n.rtt_min.as_ref().map(t),
            })
            .collect();
        StatusPage {
            heading: t(&msg!("haplak-status-heading", node = v.node)),
            state: t(&v.state),
            serving: v.serving,
            cluster: t(&v.cluster),
            quorum: t(&v.quorum),
            quorum_short: v.quorum_short,
            leader: t(&v.leader),
            applied: t(&v.applied),
            log: t(&v.log),
            clock: t(&v.clock),
            clock_out: v.clock_out,
            digests: t(&v.digests),
            digests_bad: v.digests_bad,
            blobs: t(&v.blobs),
            up_for: t(&v.up_for),
            connections: t(&v.connections),
            dropped: t(&v.dropped),
            certificate: v.certificate.as_ref().map(t),
            certificate_bad: v.certificate_bad,
            deadlines: v.deadlines.iter().map(t).collect(),
            nodes,
        }
        .render(ctx.lang())
    }
}
