//! Several releases of one small app, for trying upgrades from one to another: which one this
//! is, `RELEASE` says, as it runs or as it was built.
//!
//! - `1` (the default): things have a name.
//! - `2`: they have a colour too, indexed, and the app migrates version 1's.
//! - `2-unread`: as 2, but nothing says how to read version 1's.
//! - `1-changed`: as 2, but still called version 1.
//! - `2-broken`: as 2, but it exits as it starts.
//!
//! `/add/NAME` adds a thing and `/count` counts them, on any node.

use haplak::axum::Router;
use haplak::axum::extract::Path;
use haplak::axum::routing::get;
use haplak::db::{Database, Freshness, Model, Models};
use haplak::{App, Context};
use std::sync::Arc;

mod v1 {
    use serde::{Deserialize, Serialize};
    #[haplak::model(table_id = 1, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug)]
    pub struct Thing {
        #[primary_key(serial)]
        pub id: u64,
        pub name: String,
    }
}

mod v2 {
    use serde::{Deserialize, Serialize};
    #[haplak::model(table_id = 1, version = 2)]
    #[derive(Serialize, Deserialize, Clone, Debug)]
    pub struct Thing {
        #[primary_key(serial)]
        pub id: u64,
        pub name: String,
        #[index]
        #[serde(default)]
        pub colour: String,
    }
}

mod changed {
    use serde::{Deserialize, Serialize};
    #[haplak::model(table_id = 1, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug)]
    pub struct Thing {
        #[primary_key(serial)]
        pub id: u64,
        pub name: String,
        #[index]
        #[serde(default)]
        pub colour: String,
    }
}

fn models<M: Model>() -> Models {
    Models::new().define::<M>().expect("one model")
}

async fn count<M: Model>(db: Arc<Database>) -> String {
    match db.read_async(Freshness::Latest, |tx| tx.count::<M>()).await {
        Ok(n) => n.to_string(),
        Err(e) => e.to_string(),
    }
}

async fn add<M: Model>(db: Arc<Database>, name: String, make: fn(u64, String) -> M) -> String {
    match db.write_async(move |tx| tx.insert_serial(|id| make(id, name.clone())).map(|_| ())).await {
        Ok(_) => "added".into(),
        Err(e) => e.to_string(),
    }
}

/// The pages, for things that are `M`s.
fn pages<M: Model>(ctx: &Context, make: fn(u64, String) -> M) -> Result<Router, String> {
    let (adding, counting) = (ctx.db.clone(), ctx.db.clone());
    Ok(Router::new()
        .route("/add/{name}", get(move |Path(name): Path<String>| add(adding.clone(), name, make)))
        .route("/count", get(move || count::<M>(counting.clone()))))
}

fn main() -> haplak::Result<()> {
    let release = std::env::var("RELEASE").ok().or(option_env!("RELEASE").map(str::to_string)).unwrap_or_else(|| "1".into());
    let make = |id, name| v2::Thing { id, name, colour: "red".into() };
    match release.as_str() {
        "1" => App::new(models::<v1::Thing>()).run(|ctx| pages(ctx, |id, name| v1::Thing { id, name })),
        "2" => App::new(models::<v2::Thing>()).migrate::<v2::Thing>().run(move |ctx| pages(ctx, make)),
        "2-unread" => App::new(models::<v2::Thing>()).run(move |ctx| pages(ctx, make)),
        "2-broken" => App::new(models::<v2::Thing>()).migrate::<v2::Thing>().run(|_| Err("this release is broken".into())),
        "1-changed" => App::new(models::<changed::Thing>()).run(|ctx| pages(ctx, |id, name| changed::Thing { id, name, colour: "red".into() })),
        other => Err(format!("RELEASE={other}: no such release").into()),
    }
}
