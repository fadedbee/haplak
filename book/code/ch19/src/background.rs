//! Work nobody asks for: emptying baskets left alone, and the daily
//! low-stock report. Each is a row with a deadline, which the database
//! hands to its function here once the deadline passes, on one node of
//! the cluster, in a transaction.

use crate::core::daily;
use crate::models::{Basket, ProductIndex, Task, TaskIndex};
use crate::settings::Settings;
use haplak::auth::User;
use haplak::db::{ClusterTime, Error, Tx};
use haplak::mail::Mail;
use haplak::msg;
use haplak::view::{Lang, TimeZone};

// ANCHOR: empty
/// Empties a basket left alone too long, putting its products back on the
/// shelf.
pub fn empty_basket(
    tx: &mut Tx,
    basket: Basket,
    _now: ClusterTime,
) -> Result<(), Error> {
    for line in &basket.lines {
        let mut product = tx.follow(&line.product)?;
        product.stock += line.quantity;
        tx.update(product)?;
    }
    tx.delete::<Basket, _>(&basket.id)?;
    Ok(())
}
// ANCHOR_END: empty

// ANCHOR: schedule
/// The task that sends the low-stock report.
const LOW_STOCK: &str = "low-stock-report";

/// Schedules the report for the settings' hour, unless one is owed
/// already, and says how it's sent.
pub fn schedule(
    ctx: &haplak::Context,
    settings: Settings,
) -> Result<(), Error> {
    let now = ctx.db.now();
    let next_at = daily::next_at(settings.report_hour, now);
    ctx.db.write(|tx| {
        let task = tx.get::<Task, _>(LOW_STOCK)?;
        if task.is_none_or(|t| t.next_at > now) {
            let name = LOW_STOCK.into();
            tx.put(Task { name, next_at })?;
        }
        Ok(())
    })?;
    let lang = ctx.i18n.lang(ctx.i18n.default_locale(), TimeZone::UTC);
    ctx.db
        .on_deadline(TaskIndex::next_at, move |tx, task, now| {
            low_stock_report(tx, task, now, &lang, &settings)
        })
}
// ANCHOR_END: schedule

// ANCHOR: report
/// Emails the admins the products running low, and moves the task's
/// deadline to tomorrow.
fn low_stock_report(
    tx: &mut Tx,
    task: Task,
    now: ClusterTime,
    lang: &Lang,
    settings: &Settings,
) -> Result<(), Error> {
    let low = tx.range_by(ProductIndex::stock, ..=settings.low_stock)?;
    let lines: Vec<String> = low
        .iter()
        .filter(|p| !p.discontinued)
        .map(|p| {
            let line = msg!(
                "app-report-line",
                name = p.name.as_str(),
                count = p.stock
            );
            lang.t(&line)
        })
        .collect();
    let subject = lang.t(&msg!("app-report-subject", shop = crate::NAME));
    let text = lines.join("\n");
    for admin in tx.all::<User>()?.into_iter().filter(|u| u.admin) {
        let Some(address) = &admin.email else {
            continue;
        };
        let mail = Mail::new(address, &subject, &text)?;
        mail.about(&admin.mail_tag()).queue(tx)?; // <1>
    }
    let next_at = daily::next_at(settings.report_hour, now);
    tx.update(Task { next_at, ..task })?; // <2>
    Ok(())
}
// ANCHOR_END: report
