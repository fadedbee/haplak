//! The data pages (`/admin/data`, with `auth`): every table, a table's rows a page at a time,
//! and one row with links along its references, for admins, and only to read. An app adds them
//! to one of its live sessions, so they have the app's layout:
//!
//! ```ignore
//! let admin = haplak::data::pages(admin);
//! ```
//!
//! They show what this node has applied. Fields marked `#[export(skip)]` or `#[secret]` are
//! never shown: for the first, use the app's console on a stopped node (`shop console
//! --show-hidden`). See [`haplak_db::console`].

use crate::core::data::Asked;
pub use crate::core::data::PATH;
use haplak_auth::HasAuth;
use haplak_db::console::{Console, ShownRow, ShownSum, TableLine};
use haplak_db::core::console::{ShownValue, cell};
use haplak_db::{Database, Error};
use haplak_view::{LiveContext, LiveSession, LiveView, Params, Refusal, Rendered, Template, msg};
use std::sync::Arc;

/// Adds the data pages to `session` (any session: the pages let only admins in).
pub fn pages<S: HasAuth>(session: LiveSession<S>) -> LiveSession<S> {
    session.live::<TablesLive>(PATH).live::<TableLive>(&format!("{PATH}/{{model}}"))
}

/// Refuses anyone who isn't an admin.
async fn admins_only<S: HasAuth>(ctx: &LiveContext<S>) -> Result<(), Refusal> {
    match ctx.state().auth().user(ctx.session()).await {
        None => Err(Refusal::Redirect(haplak_auth::paths::login())),
        Some(me) if !me.admin => Err(Refusal::Status(403, msg!("haplak-data-forbidden"))),
        Some(_) => Ok(()),
    }
}

/// Reads from a snapshot of what `db`'s node has applied, off the async threads.
async fn look<T: Send + 'static>(db: &Arc<Database>, read: impl FnOnce(&Console<'_>) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let db = db.clone();
    let looked = tokio::task::spawn_blocking(move || {
        let snapshot = db.snapshot().map_err(|e: Error| e.to_string())?;
        read(&Console::new(db.models(), &snapshot))
    });
    looked.await.map_err(|e| e.to_string())?
}

/// Every table.
#[derive(Template)]
#[template("data.heex")]
pub struct TablesLive {
    tables: Vec<TableLine>,
    problem: Option<String>,
}

#[haplak_view::async_trait]
impl<S: HasAuth> LiveView<S> for TablesLive {
    async fn mount(ctx: &mut LiveContext<S>, _: &Params) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("haplak-data-title")));
        admins_only(ctx).await?;
        Ok(match look(&ctx.state().auth().db, |c| Ok(c.tables())).await {
            Ok(tables) => TablesLive { tables, problem: None },
            Err(e) => TablesLive { tables: Vec::new(), problem: Some(e) },
        })
    }

    fn render(&self, ctx: &LiveContext<S>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

/// A value, as the template shows it: with a link, if it leads to a row.
struct Cell {
    text: String,
    to: Option<String>,
    /// It says that the value isn't shown, rather than being it.
    withheld: bool,
}

/// A row's value on its own page: its field's name, and it.
struct Field {
    name: String,
    cell: Cell,
}

/// How many groups of each grouped sum a table's page shows.
const SUM_GROUPS: usize = 20;

/// One line of a table's sums: a total, one group's total, or why a sum isn't shown.
struct SumLine {
    name: String,
    /// The group (its index and key), or nothing for the whole table's total.
    group: String,
    total: String,
    /// It says why, or that there are more groups, rather than being a total.
    muted: bool,
}

/// A link to the rows of another table that refer to one.
struct Link {
    text: String,
    to: String,
}

/// What a table's page has read.
enum Found {
    Rows { rows: Vec<ShownRow>, more: bool },
    /// The row with the key asked for (if there is one), and what may refer to it: each model,
    /// and the index to look in.
    Row(Option<ShownRow>, Vec<(String, String)>),
}

/// One table's rows, or one of its rows.
pub struct TableLive {
    asked: Asked,
    /// How many rows the table has.
    count: u64,
    /// The primary key's field (none if it isn't shown), and the indexes rows may be found by.
    key_field: Option<String>,
    indexes: Vec<String>,
    /// The table's sums (on its page, not a row's).
    sums: Vec<ShownSum>,
    found: Result<Found, String>,
}

#[derive(Template)]
#[template("data_table.heex")]
struct TablePage<'a> {
    model: &'a str,
    count: u64,
    problem: Option<&'a str>,
    /// One row's page, rather than the table's.
    one: bool,
    /// The row's key, when there is no such row.
    missing: Option<&'a str>,
    fields: Vec<Field>,
    referring: Vec<Link>,
    back: String,
    by: &'a str,
    indexes: &'a [String],
    range: &'a str,
    first: bool,
    heads: Vec<String>,
    rows: Vec<Vec<Cell>>,
    more: Option<String>,
    sums: Vec<SumLine>,
}

impl TableLive {
    async fn read<S: HasAuth>(&mut self, ctx: &LiveContext<S>) {
        let asked = self.asked.clone();
        let read = look(&ctx.state().auth().db, move |c| {
            let found = match &asked.key {
                Some(key) => c.get(&asked.model, key).and_then(|row| Ok(Found::Row(row, c.referring(&asked.model)?))),
                None => c.list(&asked.list()).map(|l| Found::Rows { rows: l.rows, more: l.more }),
            };
            let indexes = c.indexes(&asked.model)?.into_iter().map(|i| i.name.clone()).collect();
            let sums = if asked.key.is_none() { c.sums(&asked.model, SUM_GROUPS)? } else { Vec::new() };
            Ok((c.count(&asked.model, None)?, c.key_field(&asked.model)?.map(String::from), indexes, sums, found))
        });
        match read.await {
            Ok((count, key_field, indexes, sums, found)) => (self.count, self.key_field, self.indexes, self.sums, self.found) = (count, key_field, indexes, sums, found),
            Err(e) => self.found = Err(e),
        }
    }
}

#[haplak_view::async_trait]
impl<S: HasAuth> LiveView<S> for TableLive {
    async fn mount(ctx: &mut LiveContext<S>, params: &Params) -> Result<Self, Refusal> {
        admins_only(ctx).await?;
        let mut asked = Asked::from_params(params);
        let model = asked.model.clone();
        // Its name as the code has it, whatever case the address has it in.
        let named = look(&ctx.state().auth().db, move |c| Ok(c.named(&model)));
        match named.await {
            Ok(Some(name)) => asked.model = name,
            Ok(None) => return Err(Refusal::not_found(msg!("haplak-data-no-table", model = asked.model))),
            Err(e) => return Err(Refusal::unavailable(msg!("haplak-data-problem", error = e))),
        }
        ctx.set_title(&asked.model);
        Ok(TableLive { asked, count: 0, key_field: None, indexes: Vec::new(), sums: Vec::new(), found: Ok(Found::Row(None, Vec::new())) })
    }

    async fn handle_params(&mut self, ctx: &mut LiveContext<S>, params: &Params) {
        // The page may have been open for days: whoever it is may no longer be an admin.
        if admins_only(ctx).await.is_err() {
            return ctx.redirect(PATH);
        }
        self.asked = Asked { model: self.asked.model.clone(), ..Asked::from_params(params) };
        self.read(ctx).await;
    }

    fn render(&self, ctx: &LiveContext<S>) -> Rendered {
        let a = &self.asked;
        let cell = |value: &ShownValue, to: Option<Asked>, short: bool| match value {
            ShownValue::Text(t) => Cell { text: if short { cell(t) } else { t.clone() }, to: to.map(|a| a.path()), withheld: false },
            ShownValue::Hidden => Cell { text: ctx.t(&msg!("haplak-data-hidden")), to: None, withheld: true },
            ShownValue::Secret => Cell { text: ctx.t(&msg!("haplak-data-secret")), to: None, withheld: true },
        };
        let named = |names: &Option<(String, String)>| names.as_ref().map(|(m, k)| Asked::row(m, k));
        let mut page = TablePage {
            model: &a.model,
            count: self.count,
            problem: None,
            one: a.key.is_some(),
            missing: None,
            fields: Vec::new(),
            referring: Vec::new(),
            back: Asked::table(&a.model).path(),
            by: a.by.as_deref().unwrap_or(""),
            indexes: &self.indexes,
            range: &a.range,
            first: a.first,
            heads: Vec::new(),
            rows: Vec::new(),
            more: None,
            sums: Vec::new(),
        };
        for s in &self.sums {
            let line = |group: String, total: String, muted: bool| SumLine { name: s.name.clone(), group, total, muted };
            let by = s.by.as_deref().unwrap_or("");
            match (&s.withheld, s.total) {
                (Some(why), _) => page.sums.push(line(String::new(), ctx.t(&msg!("haplak-data-sum-withheld", why = why.as_str())), true)),
                (None, Some(total)) => page.sums.push(line(String::new(), total.to_string(), false)),
                (None, None) if s.groups.is_empty() => page.sums.push(line(by.to_string(), ctx.t(&msg!("haplak-data-sum-no-groups")), true)),
                (None, None) => {
                    page.sums.extend(s.groups.iter().map(|(key, total)| line(format!("{by} {key}"), total.to_string(), false)));
                    if s.more {
                        page.sums.push(line(by.to_string(), ctx.t(&msg!("haplak-data-sum-more", shown = SUM_GROUPS)), true));
                    }
                }
            }
        }
        match &self.found {
            Err(e) => page.problem = Some(e),
            Ok(Found::Row(None, _)) => page.missing = a.key.as_deref(),
            Ok(Found::Row(Some(row), referring)) => {
                let whole = row.fields.iter().map(|f| Field { name: f.name.clone(), cell: cell(&f.value, named(&f.names), false) });
                let inside = row.inside.iter().map(|(path, m, k)| Field { name: path.clone(), cell: cell(&ShownValue::Text(format!("{m} {k}")), Some(Asked::row(m, k)), false) });
                page.fields = whole.chain(inside).collect();
                let key = row.key.as_deref().unwrap_or("");
                page.referring = referring.iter().map(|(m, index)| Link { text: format!("{m}, {index}"), to: Asked::with(m, index, key).path() }).collect();
            }
            Ok(Found::Rows { rows, more }) => {
                for f in rows.iter().flat_map(|r| &r.fields) {
                    if !page.heads.contains(&f.name) {
                        page.heads.push(f.name.clone());
                    }
                }
                let line = |r: &ShownRow| -> Vec<Cell> {
                    let of = |head: &String| {
                        let Some(f) = r.fields.iter().find(|f| f.name == *head) else { return Cell { text: String::new(), to: None, withheld: false } };
                        // The key leads to the row's own page, even if it is a reference too.
                        let own = r.key.as_ref().filter(|_| Some(&f.name) == self.key_field.as_ref()).map(|k| Asked::row(&a.model, k));
                        cell(&f.value, own.or_else(|| named(&f.names)), true)
                    };
                    page.heads.iter().map(of).collect()
                };
                page.rows = rows.iter().map(line).collect();
                page.more = if *more { a.more().map(|a| a.path()) } else { None };
            }
        }
        page.render(ctx.lang())
    }
}
