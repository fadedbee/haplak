//! LiveView uploads over a real socket, driven by the test client as the
//! JavaScript client drives them: choosing files, the preflight, binary
//! chunks on `lvu:` channels, progress, and consuming the entries.

use haplak_view::testing::{LiveClient, TestFile};
use haplak_view::upload::UploadWriter;
use haplak_view::{EntryMeta, Live, Message, LiveContext, LiveSession, LiveView, MakeWriter, Params, Refusal, Rendered, Template, TempFiles, TempUpload, UploadConfig, UploadRef};
use std::any::Any;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

const SECRET: &[u8] = b"a secret for the upload tests, long enough";

#[derive(Default)]
struct App;

#[derive(Template)]
#[template("tests/upload.heex")]
struct Photos {
    photo: UploadRef,
    saved: Vec<String>,
}

#[haplak_view::async_trait]
impl LiveView<App> for Photos {
    async fn mount(ctx: &mut LiveContext<App>, _: &Params) -> Result<Self, Refusal> {
        let cfg = UploadConfig { accept: vec![".png".into(), "image/jpeg".into()], max_entries: 2, max_file_size: 200_000, chunk_size: 10_000, ..UploadConfig::default() };
        let photo = ctx.allow_upload("photo", cfg, Slow(TempFiles::default()));
        Ok(Photos { photo, saved: Vec::new() })
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<App>, event: &str, params: &Params) {
        match event {
            "save" => {
                for (entry, result) in ctx.consume_uploaded_entries("photo").await {
                    let t = result.downcast::<TempUpload>().expect("a temp file");
                    let bytes = std::fs::read(&t.path).unwrap();
                    self.saved.push(format!("{}: {} bytes, first {}", entry.meta.name, bytes.len(), bytes.first().copied().unwrap_or(0)));
                }
            }
            "cancel" => ctx.cancel_upload("photo", params.value("ref")),
            _ => {}
        }
    }

    async fn handle_info(&mut self, _: &mut LiveContext<App>, _: Box<dyn Any + Send>) {}

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

/// Temporary files, finishing slowly (as storing on other nodes is), and
/// refusing files named "refuse.png" at preflight.
struct Slow(TempFiles);

struct SlowWriter(Box<dyn UploadWriter>);

impl MakeWriter for Slow {
    fn make(&self, entry: &EntryMeta) -> Result<Box<dyn UploadWriter>, Message> {
        if entry.name == "refuse.png" {
            return Err(Message::new("short of disk"));
        }
        Ok(Box::new(SlowWriter(self.0.make(entry)?)))
    }
}

impl UploadWriter for SlowWriter {
    fn write_chunk(&mut self, data: &[u8]) -> Result<(), Message> {
        self.0.write_chunk(data)
    }
    fn finish(self: Box<Self>) -> Result<Box<dyn Any + Send>, Message> {
        std::thread::sleep(Duration::from_millis(300));
        self.0.finish()
    }
    fn abort(self: Box<Self>) {
        self.0.abort()
    }
}

async fn serve() -> SocketAddr {
    let live = Live::new(Arc::new(App), SECRET).live_session(LiveSession::new("public").live::<Photos>("/photos"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, live.router()).await });
    addr
}

fn png(len: usize, first: u8) -> Vec<u8> {
    let mut v = vec![7u8; len];
    v[0] = first;
    v
}

#[tokio::test]
async fn files_are_checked_uploaded_in_chunks_stored_and_consumed() {
    let addr = serve().await;
    let mut c = LiveClient::connect(addr, "/photos", None).await.unwrap();
    let html = c.html();
    assert!(html.contains("data-phx-hook=\"Phoenix.LiveFileUpload\"") && html.contains("accept=\".png,image/jpeg\"") && html.contains(" multiple"), "{html}");
    // Too large, not accepted, and too many are shown as soon as chosen.
    let big = vec![0u8; 300_000];
    let bad = [
        TestFile { name: "a.png", media_type: "image/png", content: &big },
        TestFile { name: "b.gif", media_type: "image/gif", content: b"gif" },
        TestFile { name: "c.png", media_type: "image/png", content: b"x" },
    ];
    c.choose("validate", "photo", &bad).await.unwrap();
    let html = c.html();
    assert!(html.contains("too large: at most 200 kB") && html.contains("not an accepted type") && html.contains("too many files: at most 2"), "{html}");
    let refused = c.upload("validate", "photo", &bad).await.unwrap().unwrap_err();
    assert!(!refused.is_empty());

    // Two good files: chunked, then storing, then stored; the submit waits.
    let (one, two) = (png(25_000, 1), png(9_999, 2));
    let mut c = LiveClient::connect(addr, "/photos", None).await.unwrap();
    let files = [TestFile { name: "one.png", media_type: "image/png", content: &one }, TestFile { name: "two.jpg", media_type: "image/jpeg", content: &two }];
    c.upload("validate", "photo", &files).await.unwrap().unwrap();
    assert!(c.html().contains("data-phx-hook=\"Phoenix.LiveImgPreview\""), "{}", c.html());
    c.submit("save", &[]).await.unwrap();
    let html = c.html();
    assert!(html.contains("one.png: 25000 bytes, first 1") && html.contains("two.jpg: 9999 bytes, first 2"), "{html}");
    assert!(!html.contains("class=\"status\""), "consumed entries leave the upload: {html}");

    // A writer that refuses at preflight refuses the lot, before any chunk.
    let mut c = LiveClient::connect(addr, "/photos", None).await.unwrap();
    let errs = c.upload("validate", "photo", &[TestFile { name: "refuse.png", media_type: "image/png", content: b"x" }]).await.unwrap().unwrap_err();
    assert_eq!(errs[0].1, "short of disk");
}

#[tokio::test]
async fn upload_channels_need_their_token_and_cancelled_entries_stop() {
    let addr = serve().await;
    let mut c = LiveClient::connect(addr, "/photos", None).await.unwrap();
    let data = png(30_000, 3);
    let files = [TestFile { name: "x.png", media_type: "image/png", content: &data }];
    let refs = c.choose("validate", "photo", &files).await.unwrap();
    let tokens = c.preflight("photo", &refs, &files).await.unwrap().unwrap();
    assert!(c.join_upload(&refs[0], "forged").await.unwrap_err().contains("invalid upload token"));
    // A token for another entry doesn't open this one.
    assert!(c.join_upload("99", &tokens[0].1).await.unwrap_err().contains("invalid upload token"));
    let jr = c.join_upload(&refs[0], &tokens[0].1).await.unwrap();
    c.send_chunk(&refs[0], &jr, &data[..10_000]).await.unwrap();
    c.progress("photo", &refs[0], 33).await.unwrap();
    assert!(c.html().contains("33%"), "{}", c.html());
    // More than the file's declared size is refused.
    assert!(c.send_chunk(&refs[0], &jr, &vec![0; 25_000]).await.unwrap_err().contains("too_large"));
    // Cancelled, its channel takes no more.
    c.click("cancel", &[("ref", &refs[0])]).await.unwrap();
    assert!(!c.html().contains("x.png"), "{}", c.html());
    assert!(c.send_chunk(&refs[0], &jr, &data[..10]).await.is_err());
}
