//! Work no request asks for: emptying idle baskets, and the daily
//! low-stock report. A thread on every node does it, every minute; the
//! rules in `core` say which node does what, and each change is a
//! transaction that checks again, so doing anything twice is harmless.

use crate::App;
use crate::clock::now_ms;
use crate::core::stock::fewest_first;
use crate::core::{daily, idle};
use crate::models::{Basket, Product, ProductIndex, Task};
use crate::settings::Settings;
use haplak::auth::Auth;
use haplak::db::{Database, Error, Freshness};
use haplak::mail::Mail;
use haplak::msg;
use haplak::view::{I18n, TimeZone};
use std::sync::Weak;
use std::time::Duration;

// ANCHOR: start
/// How often the work is looked for, and the longest it waits after
/// failures.
const EVERY: Duration = Duration::from_secs(60);
const LONGEST: Duration = Duration::from_secs(10 * 60);

/// Starts the work on this node, `me` of `nodes`. It stops when the shop
/// does: it holds the shop only weakly.
pub fn start(app: Weak<App>, me: u16, nodes: u16) {
    std::thread::spawn(move || {
        let mut wait = EVERY;
        loop {
            std::thread::sleep(wait);
            let Some(app) = app.upgrade() else { return }; // <1>
            let now = now_ms();
            let done = sweep_idle(&app.db, me, nodes, now).and_then(|_| {
                let (db, auth, i18n) = (&app.db, &app.auth, &app.i18n);
                low_stock_report(db, auth, i18n, &app.settings, now)
            });
            wait = match done {
                Ok(_) => EVERY,
                Err(e) => {
                    eprintln!("n{me}: background work failed: {e}");
                    (wait * 2).min(LONGEST) // <2>
                }
            };
        }
    });
}
// ANCHOR_END: start

// ANCHOR: sweep
/// Empties the baskets that are idle at `now_ms` and that node `me` should
/// empty, putting their products back on the shelf. How many it emptied.
pub fn sweep_idle(
    db: &Database,
    me: u16,
    nodes: u16,
    now_ms: u64,
) -> Result<usize, Error> {
    let baskets = db.read(Freshness::Local, |tx| tx.all::<Basket>())?;
    let mut emptied = 0;
    for basket in baskets {
        if idle::is_due(&basket.id, basket.changed_ms, now_ms, me, nodes)
            && empty_if_idle(db, basket.id, now_ms)?
        {
            emptied += 1;
        }
    }
    Ok(emptied)
}

/// Empties one basket, if it's still there and still idle.
fn empty_if_idle(
    db: &Database,
    id: String,
    now_ms: u64,
) -> Result<bool, Error> {
    let emptied = db.write(|tx| {
        let Some(basket) = tx.get::<Basket, _>(&id)? else {
            return Ok(false); // <1>
        };
        if !idle::is_idle(basket.changed_ms, now_ms) {
            return Ok(false); // <2>
        }
        for line in &basket.lines {
            let mut product = tx.follow(&line.product)?;
            product.stock += line.quantity;
            tx.update(product)?;
        }
        tx.delete::<Basket, _>(&id)?;
        Ok(true)
    })?;
    Ok(emptied.value)
}
// ANCHOR_END: sweep

// ANCHOR: report
/// The task that sends the low-stock report.
const LOW_STOCK: &str = "low-stock-report";

/// Sends the admins the day's low-stock report, if it's due at `now_ms`
/// and no node has sent it today. Whether this node sent it.
pub fn low_stock_report(
    db: &Database,
    auth: &Auth,
    i18n: &I18n,
    settings: &Settings,
    now_ms: u64,
) -> Result<bool, Error> {
    let Some(day) = daily::due_day(now_ms, settings.report_hour) else {
        return Ok(false);
    };
    let low = settings.low_stock;
    let last = db.read(Freshness::Local, |tx| {
        Ok(tx.get::<Task, _>(LOW_STOCK)?.map_or(0, |t| t.last_day))
    })?;
    if last >= day {
        return Ok(false); // <1>
    }

    // The report, and an email to each admin with an address, made
    // before the transaction, so a retry queues the same ones.
    let lang = i18n.lang(i18n.default_locale(), TimeZone::UTC);
    let products = db.read(Freshness::Local, |tx| {
        match tx.range_by(ProductIndex::stock, ..=low) {
            Err(Error::IndexBuilding { .. }) => {
                let mut products = tx.all::<Product>()?;
                products.retain(|p| p.stock <= low);
                fewest_first(&mut products);
                Ok(products)
            }
            found => found,
        }
    })?;
    // A discontinued product has none, and needs none.
    let products: Vec<Product> =
        products.into_iter().filter(|p| !p.discontinued).collect();
    let lines: Vec<String> = products
        .iter()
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
    let mut mails = Vec::new();
    for admin in auth.users()?.into_iter().filter(|u| u.admin) {
        let Some(address) = &admin.email else {
            continue;
        };
        let mail = Mail::new(address, &subject, &text)?;
        mails.push(mail.about(&admin.mail_tag()));
    }

    let sent = db.write(|tx| {
        let task = tx.get::<Task, _>(LOW_STOCK)?;
        if task.is_some_and(|t| t.last_day >= day) {
            return Ok(false); // <2>
        }
        let name = LOW_STOCK.to_string();
        let task = Task {
            name,
            last_day: day,
        };
        tx.put(task)?; // <3>
        for mail in &mails {
            mail.queue(tx)?;
        }
        Ok(true)
    })?;
    Ok(sent.value)
}
// ANCHOR_END: report
