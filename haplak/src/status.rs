//! The status page (`/admin/status`, with `auth`): this node's view of the cluster, for
//! admins, brought up to date every second. An app adds it to one of its live sessions, so
//! it has the app's layout:
//!
//! ```ignore
//! let admin = haplak::status::pages(admin);
//! ```

use crate::core::status::View;
use haplak_auth::HasAuth;
use haplak_db::Database;
use haplak_view::{LiveContext, LiveSession, LiveView, Params, Refusal, Rendered, Template, msg};
use std::any::Any;
use std::time::Duration;

/// Where the page is.
pub const PATH: &str = "/admin/status";

/// How often the page looks again.
const EVERY: Duration = Duration::from_secs(1);

/// Adds the status page to `session` (any session: the page lets only admins in).
pub fn pages<S: HasAuth>(session: LiveSession<S>) -> LiveSession<S> {
    session.live::<StatusLive>(PATH)
}

/// This node's view now.
pub fn view(db: &Database) -> View {
    let status = db.node().status().snapshot();
    View::of(&status, &crate::up::judge(&status, db))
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
    heard: Option<String>,
    rtt: Option<String>,
}

#[derive(Template)]
#[template("status.heex")]
struct StatusPage {
    heading: String,
    state: String,
    serving: bool,
    leader: String,
    applied: String,
    log: String,
    clock: String,
    clock_out: bool,
    digests: String,
    digests_bad: bool,
    blobs: String,
    up_for: String,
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
        let view = view(&auth.db);
        ctx.send_interval(EVERY, Tick);
        Ok(StatusLive { view })
    }

    async fn handle_info(&mut self, ctx: &mut LiveContext<S>, message: Box<dyn Any + Send>) {
        if message.is::<Tick>() {
            self.view = view(&ctx.state().auth().db);
        }
    }

    fn render(&self, ctx: &LiveContext<S>) -> Rendered {
        let v = &self.view;
        let t = |m| ctx.t(m);
        let nodes = v
            .nodes
            .iter()
            .map(|n| NodeText { id: n.id, name: n.name.clone(), me: n.me, leader: n.leader, functioning: n.functioning, heard: n.heard.as_ref().map(t), rtt: n.rtt.as_ref().map(t) })
            .collect();
        StatusPage {
            heading: t(&msg!("haplak-status-heading", node = v.node)),
            state: t(&v.state),
            serving: v.serving,
            leader: t(&v.leader),
            applied: t(&v.applied),
            log: t(&v.log),
            clock: t(&v.clock),
            clock_out: v.clock_out,
            digests: t(&v.digests),
            digests_bad: v.digests_bad,
            blobs: t(&v.blobs),
            up_for: t(&v.up_for),
            nodes,
        }
        .render(ctx.lang())
    }
}
