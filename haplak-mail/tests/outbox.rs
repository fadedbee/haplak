//! The outbox on a three-node cluster in one process: each email sent once, by one node,
//! with its content cleared afterwards; failures recorded; a permanent failure given up on;
//! and a forgotten person's emails never sent.

use haplak_db::{Database, DbConfig, Freshness, Id, Models};
use haplak_mail::{Dead, Deliverer, Email, EmailContent, Mail, Memory, Outgoing, SendError, State, Transport, deliver, forget};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const FROM: &str = "Test <test@example.com>";

fn free_port() -> u16 {
    loop {
        let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = udp.local_addr().unwrap().port();
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("haplak-mail-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Three nodes on free ports (started again on others if a port is taken meanwhile), each
/// with its database open.
fn cluster(dir: &Path) -> Vec<Arc<Database>> {
    let nodes = 'ports: loop {
        let peers: Vec<haplak_consensus::Peer> = (0..3).map(|i| haplak_consensus::Peer::new(i, ([127, 0, 0, 1], free_port()).into())).collect();
        let mut nodes = Vec::new();
        for i in 0..3u16 {
            match haplak_consensus::spawn(haplak_consensus::NodeConfig { id: i, peers: peers.clone(), data_dir: Some(dir.join(format!("n{i}"))), quiet: true, secret: Some(haplak_consensus::TEST_SECRET.into()), ..Default::default() }) {
                Ok(n) => nodes.push(n),
                Err(_) => {
                    nodes.into_iter().for_each(|n: haplak_consensus::NodeHandle| drop(n.shutdown()));
                    continue 'ports;
                }
            }
        }
        break nodes;
    };
    std::thread::scope(|s| {
        let handles: Vec<_> = nodes
            .into_iter()
            .enumerate()
            .map(|(i, node)| {
                s.spawn(move || {
                    let config = DbConfig { path: dir.join(format!("n{i}.redb")), max_retries: 1_000, write_timeout_ms: 60_000, ..DbConfig::default() };
                    Arc::new(Database::open(node, haplak_mail::models(Models::new()).unwrap(), config).unwrap())
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    })
}

fn workers(dbs: &[Arc<Database>], memory: &Memory) -> Vec<Deliverer> {
    dbs.iter().map(|db| deliver(db.clone(), Arc::new(memory.clone()), FROM.into())).collect()
}

fn stop(dir: PathBuf, workers: Vec<Deliverer>, dbs: Vec<Arc<Database>>) {
    workers.into_iter().for_each(Deliverer::stop);
    for db in dbs {
        db.stop().unwrap();
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Waits (up to ten seconds) for `f` to hold.
fn eventually(mut f: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

fn email(db: &Database, id: &str) -> Email {
    db.read(Freshness::Latest, |tx| tx.get::<Email, str>(id)).unwrap().unwrap()
}

/// What email `id` says, if that is still kept.
fn content(db: &Database, id: &str) -> Option<EmailContent> {
    let id = Id::<Email>::new(id.to_string());
    db.read(Freshness::Latest, move |tx| tx.get::<EmailContent, _>(&id)).unwrap()
}

#[test]
fn each_email_goes_once_through_one_node_and_its_content_is_cleared() {
    let dir = temp_dir("once");
    let dbs = cluster(&dir);
    let memory = Memory::default();
    let workers = workers(&dbs, &memory);

    let mut ids = Vec::new();
    for i in 0..12 {
        let mail = Mail::new(&format!("person{i}@example.com"), &format!("Hello {i}"), "Some text.").unwrap();
        ids.push(mail.id().to_string());
        dbs[i % 3].write(|tx| mail.queue(tx)).unwrap();
    }
    assert!(eventually(|| memory.sent().len() >= 12), "sent {}", memory.sent().len());
    std::thread::sleep(Duration::from_millis(300));
    let sent = memory.sent();
    assert_eq!(sent.len(), 12, "each once");
    let mut message_ids: Vec<&str> = sent.iter().map(|m| m.message_id.as_str()).collect();
    message_ids.sort();
    message_ids.dedup();
    assert_eq!(message_ids.len(), 12);
    assert!(sent.iter().all(|m| m.from == FROM && m.message_id.ends_with("@example.com>")));
    // Every node records it sent, and none keeps its content.
    assert!(eventually(|| ids.iter().all(|id| email(&dbs[0], id).state == State::Sent)));
    for id in &ids {
        assert!(dbs.iter().all(|db| content(db, id).is_none()), "{id}");
    }
    // What happened is dated in the order of the log, the same on every node.
    for id in &ids {
        let e = email(&dbs[0], id);
        assert!(e.queued_at.time().is_some() && e.done_at.is_some_and(|at| e.queued_at <= at), "{e:?}");
        assert!(e.node.is_some() && e.due_at.is_none(), "{e:?}");
        assert_eq!(email(&dbs[1], id), e);
    }
    stop(dir, workers, dbs);
}

#[test]
fn failures_are_recorded_and_a_permanent_one_is_given_up_on() {
    let dir = temp_dir("fail");
    let dbs = cluster(&dir);
    let memory = Memory::default();
    memory.fail_next(SendError { error: "451 try later".into(), permanent: false });
    let workers = workers(&dbs, &memory);
    let a = Mail::new("ann@example.com", "First", "text").unwrap();
    dbs[0].write(|tx| a.queue(tx)).unwrap();
    assert!(eventually(|| email(&dbs[0], a.id()).state == State::Failed));
    let e = email(&dbs[2], a.id());
    assert_eq!(e.attempts, 1);
    assert_eq!(content(&dbs[2], a.id()).map(|c| c.to), Some("ann@example.com".into()), "kept, to try again");
    assert!(e.due_at.unwrap() >= e.queued_at.time().unwrap() + Duration::from_secs(59), "tried again after a minute");

    memory.fail_next(SendError { error: "550 no such user".into(), permanent: true });
    let b = Mail::new("bob@example.com", "Second", "text").unwrap();
    dbs[1].write(|tx| b.queue(tx)).unwrap();
    assert!(eventually(|| email(&dbs[0], b.id()).why == Some(Dead::Permanent)));
    assert!(dbs.iter().all(|db| content(db, b.id()).is_none()));
    assert!(memory.sent().is_empty());
    stop(dir, workers, dbs);
}

#[test]
fn an_email_is_due_when_its_transaction_begins() {
    let dir = temp_dir("due");
    let dbs = cluster(&dir);
    let mail = Mail::new("ann@example.com", "Hello", "text").unwrap();
    std::thread::sleep(Duration::from_millis(300)); // however long ago it was made
    let before = dbs[0].now();
    let queued = dbs[0].write(|tx| mail.queue(tx)).unwrap();
    let e = email(&dbs[1], mail.id());
    assert!(e.due_at.unwrap() >= before && e.due_at.unwrap() <= dbs[0].now(), "{e:?} from {before}");
    assert_eq!(Some(e.queued_at), queued.time);
    stop(dir, Vec::new(), dbs);
}

#[test]
fn a_forgotten_persons_emails_are_cleared_and_never_sent() {
    let dir = temp_dir("forget");
    let dbs = cluster(&dir);
    let a = Mail::new("ann@example.com", "To Ann", "text").unwrap().about("ann");
    let b = Mail::new("bob@example.com", "To Bob", "text").unwrap().about("bob");
    dbs[0].write(|tx| a.queue(tx).and_then(|()| b.queue(tx))).unwrap();
    // A request to be forgotten wants every email there is: a write that finds nothing writes
    // nothing, and so is never checked against the log, so read up to date first.
    dbs[1].catch_up(Freshness::Latest).unwrap();
    let forgotten = dbs[1].write(|tx| forget(tx, "ann")).unwrap();
    assert_eq!(forgotten.value, 1);
    let memory = Memory::default();
    let workers = workers(&dbs, &memory);
    assert!(eventually(|| memory.sent().len() == 1));
    std::thread::sleep(Duration::from_millis(300));
    let sent = memory.sent();
    assert_eq!((sent.len(), sent[0].to.as_str()), (1, "bob@example.com"));
    let e = email(&dbs[2], a.id());
    assert_eq!((e.state, e.why), (State::Dead, Some(Dead::Forgotten)));
    assert_eq!(content(&dbs[2], a.id()), None);
    stop(dir, workers, dbs);
}

/// Says which node is sending, then waits to be told that it's sent.
struct Held {
    node: usize,
    sending: mpsc::Sender<usize>,
    go_on: Arc<Mutex<mpsc::Receiver<()>>>,
}

impl Transport for Held {
    fn send(&self, _: &Outgoing) -> Result<Option<String>, SendError> {
        self.sending.send(self.node).unwrap();
        self.go_on.lock().unwrap().recv().unwrap();
        Ok(None)
    }
}

/// The majority is lost while an email is being sent: that it was sent is recorded once the
/// majority is back, so it isn't sent again.
#[test]
fn what_became_of_an_email_is_recorded_once_a_majority_is_back() {
    let dir = temp_dir("majority");
    let mut dbs: Vec<Option<Arc<Database>>> = cluster(&dir).into_iter().map(Some).collect();
    let ((sending, sends), (say_go_on, go_on)) = (mpsc::channel(), mpsc::channel());
    let go_on = Arc::new(Mutex::new(go_on));
    let held = |node| Arc::new(Held { node, sending: sending.clone(), go_on: go_on.clone() });
    let mut workers: Vec<Option<Deliverer>> = dbs.iter().enumerate().map(|(i, db)| Some(deliver(db.clone().unwrap(), held(i), FROM.into()))).collect();
    let mail = Mail::new("ann@example.com", "Hello", "Some text.").unwrap();
    let id = mail.id().to_string();
    dbs[0].as_ref().unwrap().write(|tx| mail.queue(tx)).unwrap();
    let sender = sends.recv_timeout(Duration::from_secs(10)).expect("a node sends it");

    let db = dbs[sender].clone().unwrap();
    let peers: Vec<_> = db.node().status().snapshot().nodes.iter().map(|n| haplak_consensus::Peer::new(n.id, n.addr)).collect();
    for i in (0..3).filter(|i| *i != sender) {
        workers[i].take().unwrap().stop();
        let db = dbs[i].take().unwrap();
        db.stop().unwrap();
        db.node().stop().unwrap();
    }
    assert!(eventually(|| !db.node().status().snapshot().quorum()), "it sees that they're gone");
    say_go_on.send(()).unwrap();
    std::thread::sleep(Duration::from_millis(1_500));
    let state = |db: &Database| db.read(Freshness::Local, |tx| tx.get::<Email, str>(&id)).unwrap().unwrap().state;
    assert_eq!(state(&db), State::Claimed, "it can't be recorded yet");

    let back = (sender + 1) % 3;
    let node = haplak_consensus::spawn(haplak_consensus::NodeConfig { id: back as u16, peers, data_dir: Some(dir.join(format!("n{back}"))), quiet: true, secret: Some(haplak_consensus::TEST_SECRET.into()), ..Default::default() }).unwrap();
    let config = DbConfig { path: dir.join(format!("n{back}.redb")), ..DbConfig::default() };
    let other = Arc::new(Database::open(node, haplak_mail::models(Models::new()).unwrap(), config).unwrap());
    assert!(eventually(|| state(&db) == State::Sent), "{:?}", state(&db));
    assert!(sends.try_recv().is_err(), "sent once");
    stop(dir, workers.into_iter().flatten().collect(), vec![db, other]);
}
