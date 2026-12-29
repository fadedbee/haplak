//! Exports with blobs: `--backup` (skipped fields and blob files, in SQL and JSON, and back
//! through import), and the admin download behind the app's guard.

mod common;

use haplak_db::{Blob, Freshness};
use haplak_export::{web, ExportOptions, Format};
use common::*;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::sync::Arc;

#[haplak_db::model(table_id = 3, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Doc {
    #[primary_key]
    id: u32,
    #[blob]
    file: Blob,
}

fn with_docs() -> haplak_db::Models {
    models().define::<Doc>().unwrap()
}

#[test]
fn skipped_fields_and_blobs_go_into_exports_only_for_a_backup_and_come_back_on_import() {
    let dir = temp_dir("blobs");
    let db = open(&dir.join("a"), free_port(), with_docs());
    let uploaded = db.upload(&b"the file's content"[..]).unwrap();
    db.write(|tx| {
        let mut a = account(1);
        a.phone = Some("07000 111222".into());
        tx.insert(a)?;
        tx.insert(Doc { id: 1, file: uploaded.clone() })
    })
    .unwrap();
    let hex = uploaded.commitment().hex();

    // Not a backup: no phone, the blob's commitment only, and nothing copied.
    let mut sql = Vec::new();
    haplak_export::snapshot(&db, &ExportOptions::new(Format::Postgres), &mut sql).unwrap();
    let sql = String::from_utf8(sql).unwrap();
    assert!(!sql.contains("07000 111222") && !sql.contains("\"phone\"") && sql.contains(&hex), "{sql}");

    // A backup: the phone, and the file copied beside the export.
    let mut opts = ExportOptions::new(Format::Postgres);
    opts.backup = true;
    opts.blobs_dir = Some(dir.join("dump.sql.blobs"));
    let mut sql = Vec::new();
    haplak_export::snapshot(&db, &opts, &mut sql).unwrap();
    let sql = String::from_utf8(sql).unwrap();
    assert!(sql.contains("07000 111222") && sql.contains(&hex), "{sql}");
    assert_eq!(std::fs::read(dir.join("dump.sql.blobs").join(&hex)).unwrap(), b"the file's content");

    // JSON, then back into a new cluster: the file is uploaded again.
    let backup = dir.join("backup.jsonl");
    let mut opts = ExportOptions::new(Format::Json);
    opts.backup = true;
    opts.blobs_dir = Some(dir.join("backup.jsonl.blobs"));
    haplak_export::snapshot(&db, &opts, &mut std::fs::File::create(&backup).unwrap()).unwrap();
    db.shutdown().unwrap();
    let fresh = open(&dir.join("b"), free_port(), with_docs());
    let done = haplak_export::import_json(&fresh, &backup).unwrap();
    assert_eq!((done.rows, done.uploaded), (2, 1));
    let doc: Doc = fresh.read(Freshness::Local, |tx| tx.get::<Doc, _>(&1)).unwrap().unwrap();
    assert_ne!(doc.file.commitment(), uploaded.commitment(), "uploaded again, with a new commitment");
    let (_, mut f) = fresh.open_blob(&doc.file).unwrap();
    let mut content = Vec::new();
    f.read_to_end(&mut content).unwrap();
    assert_eq!(content, b"the file's content");
    let a: Account = fresh.read(Freshness::Local, |tx| tx.get::<Account, _>(&1)).unwrap().unwrap();
    assert_eq!(a.phone.as_deref(), Some("07000 111222"));
    fresh.shutdown().unwrap();

    // A backup whose blob is missing is refused.
    std::fs::remove_file(dir.join("backup.jsonl.blobs").join(&hex)).unwrap();
    let other = open(&dir.join("c"), free_port(), with_docs());
    assert!(haplak_export::import_json(&other, &backup).is_err());
    other.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(feature = "cli")]
#[test]
fn only_its_owner_may_read_a_backup() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("private");
    let db = open(&dir, free_port(), with_docs());
    let file = db.upload(&b"the file's content"[..]).unwrap();
    db.write(move |tx| tx.insert(Doc { id: 1, file: file.clone() })).unwrap();
    db.shutdown().unwrap();

    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let (output, blobs) = (dir.join("b.jsonl"), dir.join("b.jsonl.blobs"));
    let args = haplak_export::cli::ExportArgs { format: Format::Json, models: Vec::new(), since: None, backup: true, gzip: false, output: Some(output.clone()) };
    let export = || haplak_export::cli::export(&args, &node_config(&dir, 1), &db_config(&dir), &with_docs()).unwrap();
    export();
    let blob = std::fs::read_dir(&blobs).unwrap().next().unwrap().unwrap().path();
    assert_eq!((mode(&output), mode(&blobs), mode(&blob)), (0o600, 0o700, 0o600));

    // Over an earlier one that anyone could read.
    std::fs::set_permissions(&output, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::set_permissions(&blobs, std::fs::Permissions::from_mode(0o755)).unwrap();
    export();
    assert_eq!((mode(&output), mode(&blobs)), (0o600, 0o700));
    // A device stays as it is.
    let null = std::path::Path::new("/dev/null");
    let before = mode(null);
    haplak_export::cli::export(&haplak_export::cli::ExportArgs { backup: false, output: Some(null.into()), ..args.clone() }, &node_config(&dir, 1), &db_config(&dir), &with_docs()).unwrap();
    assert_eq!(mode(null), before);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_admin_download_streams_behind_the_apps_guard() {
    use axum::body::Body;
    use axum::http::{header, Request, StatusCode};
    use tower::ServiceExt;

    let dir = temp_dir("web");
    let db = Arc::new(open(&dir, free_port(), models()));
    db.write(|tx| tx.insert(account(1))).unwrap();
    let guard: web::Guard = Arc::new(|parts| {
        if parts.headers.get("x-admin").is_some() {
            Ok(())
        } else {
            Err(axum::response::IntoResponse::into_response((StatusCode::FORBIDDEN, "admins only")))
        }
    });
    let router = web::router(db.clone(), guard);
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let get = |uri: &str, admin: bool, gzip: bool| {
            let mut r = Request::builder().uri(uri);
            if admin {
                r = r.header("x-admin", "yes");
            }
            if gzip {
                r = r.header(header::ACCEPT_ENCODING, "gzip, br");
            }
            router.clone().oneshot(r.body(Body::empty()).unwrap())
        };
        let body = |res: axum::response::Response| async move { axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap() };

        // The app's check comes first.
        assert_eq!(get("/admin/export", false, false).await.unwrap().status(), StatusCode::FORBIDDEN);
        // A PostgreSQL snapshot, as a download.
        let res = get("/admin/export?format=postgres", true, false).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert!(res.headers()[header::CONTENT_DISPOSITION].to_str().unwrap().ends_with("-snapshot.sql\""));
        let text = body(res).await;
        assert!(String::from_utf8_lossy(&text).starts_with("-- haplak-db export (postgres)"));
        // Compressed in transit when the browser accepts it.
        let res = get("/admin/export?format=json", true, true).await.unwrap();
        assert_eq!(res.headers()[header::CONTENT_ENCODING], "gzip");
        let mut json = String::new();
        flate2::read::GzDecoder::new(&body(res).await[..]).read_to_string(&mut json).unwrap();
        assert!(json.contains("\"haplak_export\":1"));
        // A backup never leaves this way; a refusal before the first byte is a status.
        assert_eq!(get("/admin/export?backup=true", true, false).await.unwrap().status(), StatusCode::FORBIDDEN);
        let res = get("/admin/export?models=Nope", true, false).await.unwrap();
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert!(String::from_utf8_lossy(&body(res).await).contains("no model \"Nope\""));
        // Changes since a slot.
        let res = get(&format!("/admin/export?format=mariadb&since={}", db.applied().0), true, false).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert!(String::from_utf8_lossy(&body(res).await).contains("copy_must_be_at_slot_"));
    });
    drop(rt);
    drop(router);
    Arc::try_unwrap(db).ok().unwrap().shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
