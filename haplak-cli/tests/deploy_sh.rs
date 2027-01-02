//! `deploy.sh` and `host.sh`, run for real against pretend hosts (`pretend/`): directories,
//! with a stand-in for each program that reaches a host or changes one. A pretend node serves
//! while a majority of them run with the same data, so these tests see what visitors would.

use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const PROGRAMS: [&str; 14] = ["haplak-mux", "ssh", "scp", "sudo", "haplak", "dpkg-deb", "dpkg", "apt-get", "systemctl", "runuser", "install", "journalctl", "sleep", "ufw"];

/// An app's directory, and its pretend hosts, 192.0.2.0 to 192.0.2.(n-1).
struct World {
    dir: PathBuf,
    nodes: usize,
}

impl World {
    fn new(name: &str, nodes: usize) -> World {
        World::of_form(name, nodes, false)
    }

    fn of_form(name: &str, nodes: usize, direct: bool) -> World {
        let dir = std::env::temp_dir().join(format!("haplak-deploy-sh-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let world = World { dir, nodes };
        std::fs::create_dir_all(world.dir.join("bin")).unwrap();
        let pretend = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pretend");
        std::fs::copy(pretend.join("stand-in.sh"), world.dir.join("stand-in.sh")).unwrap();
        std::fs::set_permissions(world.dir.join("stand-in.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        for p in PROGRAMS {
            symlink(world.dir.join("stand-in.sh"), world.dir.join("bin").join(p)).unwrap();
        }
        std::fs::write(world.dir.join("Cargo.toml"), "[package]\nname = \"shop\"\n").unwrap();
        for i in 0..nodes {
            std::fs::create_dir(world.host(i)).unwrap();
        }
        world.init(direct, "none");
        std::fs::copy(world.dir.join("deploy/production/node-secret"), world.dir.join("first-cluster")).unwrap();
        world.release("1", "0", "yes", "no");
        world
    }

    /// `haplak deploy init`.
    fn init(&self, direct: bool, acme: &str) {
        let mut args: Vec<String> = ["deploy", "init", "--zone", "shop.example", "--agree-tos", "--acme", acme, "--dir", self.dir.to_str().unwrap()].map(String::from).into();
        for i in 0..self.nodes {
            args.extend(["--host".into(), format!("192.0.2.{i}")]);
        }
        if direct {
            args.push("--direct".into());
        }
        let out = Command::new(env!("CARGO_BIN_EXE_haplak")).args(args).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    /// A world whose nodes all run release 1 in direct form, with their firewalls on, and
    /// whose deployment has since been written again without --direct.
    fn leaving_direct(name: &str, nodes: usize) -> World {
        let world = World::of_form(name, nodes, true);
        world.ok(&["--firewall"]);
        world.clear();
        for i in 0..nodes {
            assert!(world.read(i, "etc/haplak/shop/route.json").contains("direct"));
        }
        world.init_again("none");
        world
    }

    /// The deployment written again, behind haplak-mux, with the same secrets.
    fn init_again(&self, acme: &str) {
        let production = self.dir.join("deploy/production");
        for f in ["deploy.json", "deploy.sh", "host.sh", "README.md", ".gitignore"] {
            std::fs::remove_file(production.join(f)).unwrap();
        }
        let _ = std::fs::remove_file(production.join("firewall.ufw"));
        for i in 0..self.nodes {
            std::fs::remove_file(production.join(format!("n{i}/config.json"))).unwrap();
        }
        self.init(false, acme);
    }

    /// Whether haplak-mux has node `i`'s ports.
    fn behind_mux(&self, i: usize) -> bool {
        self.host(i).join("mux-on").exists()
    }

    /// A world whose nodes all run release 1.
    fn deployed(name: &str, nodes: usize) -> World {
        let world = World::new(name, nodes);
        world.ok(&[]);
        world.clear();
        world
    }

    fn host(&self, i: usize) -> PathBuf {
        self.dir.join(format!("192.0.2.{i}"))
    }

    /// The package `haplak package` will make.
    fn release(&self, release: &str, check: &str, serves: &str, finishes: &str) {
        let app = include_str!("pretend/app.sh")
            .replace("\nRELEASE=1\n", &format!("\nRELEASE={release}\n"))
            .replace("\nCHECK=0 ", &format!("\nCHECK={check} "))
            .replace("\nSERVES=yes ", &format!("\nSERVES={serves} "))
            .replace("\nFINISHES=no ", &format!("\nFINISHES={finishes} "));
        for f in ["app.deb", "app.sh"] {
            std::fs::write(self.dir.join(f), &app).unwrap();
        }
    }

    fn clear(&self) {
        let _ = std::fs::remove_file(self.dir.join("trace"));
        let _ = std::fs::remove_file(self.dir.join("log"));
    }

    /// Runs deploy.sh, with no terminal, or at one where `typed` is typed.
    fn run(&self, args: &[&str], typed: Option<&str>) -> (bool, String) {
        let script = self.dir.join("deploy/production/deploy.sh");
        let mut command = match typed {
            None => {
                let mut c = Command::new("bash");
                c.arg(&script).args(args);
                c
            }
            Some(_) => {
                let mut c = Command::new("script");
                c.args(["-qec", &format!("bash {} {}", script.display(), args.join(" ")), "/dev/null"]);
                c
            }
        };
        let path = format!("{}:{}", self.dir.join("bin").display(), std::env::var("PATH").unwrap());
        let mut child = command.env("PATH", path).env("WORLD", &self.dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        // It may have refused already, and gone.
        let _ = writeln!(input, "{}", typed.unwrap_or(""));
        // (Held open: `script` would end the terminal with it.)
        let out = child.wait_with_output().unwrap();
        drop(input);
        (out.status.success(), String::from_utf8_lossy(&out.stdout).replace('\r', "") + &String::from_utf8_lossy(&out.stderr))
    }

    fn ok(&self, args: &[&str]) -> String {
        let (ok, text) = self.run(args, None);
        assert!(ok, "{args:?}: {text}");
        text
    }

    fn refuses(&self, args: &[&str], why: &str) -> String {
        let (ok, text) = self.run(args, None);
        assert!(!ok && text.contains(why), "{args:?}, for \"{why}\": {text}");
        text
    }

    fn read(&self, i: usize, path: &str) -> String {
        std::fs::read_to_string(self.host(i).join(path)).unwrap_or_default().trim().to_string()
    }

    /// The release each node runs (empty: none).
    fn running(&self) -> Vec<String> {
        (0..self.nodes).map(|i| self.read(i, "running").split(' ').next().unwrap().to_string()).collect()
    }

    /// After each change: how many nodes served the old data, and the new.
    fn trace(&self) -> Vec<(usize, usize)> {
        let text = std::fs::read_to_string(self.dir.join("trace")).unwrap_or_default();
        text.lines().map(|l| l.split(' ').take(2).map(|n| n.parse().unwrap()).collect::<Vec<usize>>()).map(|n| (n[0], n[1])).collect()
    }

    /// Nothing on any host was started or stopped.
    fn unchanged(&self) {
        assert!(self.trace().is_empty(), "{:?}", self.trace());
        assert!(self.running().iter().all(|r| r == "1"), "{:?}", self.running());
    }

    fn touch(&self, i: usize, name: &str) {
        std::fs::write(self.host(i).join(name), "").unwrap();
    }

    fn secret(&self) -> String {
        std::fs::read_to_string(self.dir.join("deploy/production/node-secret")).unwrap()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

#[test]
fn a_first_deploy_then_an_upgrade_one_node_at_a_time() {
    let world = World::new("rolling", 3);
    let shown = world.ok(&[]);
    assert!(shown.contains("nothing is installed here yet") && shown.contains("waiting for node 2 to serve"), "{shown}");
    assert_eq!(world.running(), ["1", "1", "1"]);
    world.clear();
    world.release("2", "0", "yes", "no");
    let shown = world.ok(&[]);
    assert!(shown.contains("the data is kept as it is"), "{shown}");
    assert_eq!(world.running(), ["2", "2", "2"]);
    assert!(world.trace().iter().all(|t| t.0 >= 2), "never two down: {:?}", world.trace());
    // The secrets aren't left in anyone's home directory.
    assert!(!world.host(0).join("home/.shop-deploy/secret").exists());
    // `check`.
    let shown = world.ok(&["check"]);
    assert_eq!(shown.matches("serving, with 3").count(), 3, "{shown}");
}

#[test]
fn a_node_without_its_certificate_is_waited_for() {
    let world = World::new("certificate", 3);
    world.init_again("staging");
    let (waits, none) = ("is waiting for its certificate", "it has no certificate yet, so HTTPS fails here");
    world.touch(2, "no-certificate");
    let shown = world.ok(&[]);
    assert_eq!((shown.matches(waits).count(), shown.matches(none).count()), (1, 1), "{shown}");
    assert!(shown.contains("deploy.sh: done"), "it's no failure: {shown}");
    assert_eq!(world.ok(&["check"]).matches(none).count(), 1);
    std::fs::remove_file(world.host(2).join("no-certificate")).unwrap();
    let shown = world.ok(&[]);
    assert!(!shown.contains(waits) && !world.ok(&["check"]).contains(none), "{shown}");
    // From another ACME server: the one it has won't do.
    world.init_again("production");
    world.touch(0, "no-certificate");
    let shown = world.ok(&[]);
    assert_eq!((shown.matches(waits).count(), shown.matches(none).count()), (1, 1), "{shown}");
}

#[test]
fn data_the_new_program_cannot_use_stops_it_before_anything_changes() {
    let world = World::deployed("refused", 3);
    world.release("2", "20", "yes", "no");
    let shown = world.refuses(&["--yes", "--unchecked"], "the new program can't use the data node 0 holds");
    assert!(shown.contains("deploy/production/deploy.sh wipe"), "{shown}");
    world.unchanged();
    // A program that can't say what it holds.
    world.release("2", "30", "yes", "no");
    world.refuses(&["--yes"], "node 0 can't say what it holds");
    world.unchanged();
    // A config that the new program doesn't accept.
    std::fs::write(world.dir.join("bad-config"), "").unwrap();
    world.refuses(&[], "can't run here with its new config");
    world.unchanged();
    std::fs::remove_file(world.dir.join("bad-config")).unwrap();
    world.ok(&["--unchecked"]);
    assert_eq!(world.running(), ["2", "2", "2"]);
}

#[test]
fn a_migration_is_asked_about_and_backed_up() {
    let world = World::deployed("migration", 3);
    world.release("2", "10", "yes", "yes");
    let shown = world.ok(&["--check-only"]);
    assert!(shown.contains("node 0 will be backed up first") && shown.contains("nothing was changed"), "{shown}");
    world.refuses(&[], "--yes goes on without asking");
    let (ok, shown) = world.run(&[], Some("n"));
    assert!(!ok && shown.contains("Go on? [y/N]") && shown.contains("nothing was changed"), "{shown}");
    world.unchanged();

    // Its backup fails: the old program is started again.
    world.touch(0, "export-fails");
    world.refuses(&["--yes"], "the backup failed, so nothing was changed");
    assert_eq!(world.running(), ["1", "1", "1"]);
    std::fs::remove_file(world.host(0).join("export-fails")).unwrap();
    world.clear();

    let (ok, shown) = world.run(&[], Some("y"));
    assert!(ok, "{shown}");
    assert_eq!(world.running(), ["2", "2", "2"]);
    assert!(world.trace().iter().all(|t| t.0 >= 2), "never two down: {:?}", world.trace());
    let backups = |i: usize| std::fs::read_dir(world.host(i).join("var/lib/haplak/shop/backups")).map(|d| d.map(|f| f.unwrap().path()).collect::<Vec<_>>()).unwrap_or_default();
    assert_eq!((backups(0).len(), backups(1).len()), (1, 0));
    assert_eq!(std::fs::read_to_string(backups(0)[0].join("backup.jsonl.gz")).unwrap(), "backup by 1\n", "by the old program");
    assert!(world.ok(&["check"]).contains("a backup from before a migration is in"));

    // The old program can't back it up (a newer one had begun the migration): the new one does.
    world.release("3", "10", "yes", "yes");
    world.touch(0, "export-2-fails");
    world.ok(&["--yes"]);
    assert_eq!(backups(0).len(), 1, "only the newest is kept");
    assert_eq!(std::fs::read_to_string(backups(0)[0].join("backup.jsonl.gz")).unwrap(), "backup by 3\n");
}

#[test]
fn a_program_that_does_not_serve_is_put_back() {
    let world = World::deployed("putback", 3);
    let config = world.read(0, "etc/haplak/shop/config.json");
    let file = world.dir.join("deploy/production/n0/config.json");
    std::fs::write(&file, std::fs::read_to_string(&file).unwrap() + "\n\n").unwrap();
    world.release("2", "10", "no", "no");
    let shown = world.refuses(&["--yes", "--no-backup"], "node 0 has its old program back, and serves");
    assert!(shown.contains("shop: why it doesn't serve"), "its log: {shown}");
    assert_eq!(world.running(), ["1", "1", "1"]);
    assert_eq!(world.read(0, "etc/haplak/shop/config.json"), config);
    assert_eq!(world.read(0, "usr/lib/systemd/system/shop.service"), "unit of 1");
    assert!(world.trace().iter().all(|t| t.0 >= 2), "{:?}", world.trace());

    // It fails to install at all.
    world.release("2", "0", "yes", "no");
    world.touch(1, "apt-fails");
    world.refuses(&[], "node 1 has its old program back, and serves");
    assert_eq!(world.running(), ["2", "1", "1"]);
}

#[test]
fn a_direct_form_cluster_moves_behind_the_mux() {
    let world = World::leaving_direct("to-mux", 3);
    world.release("2", "0", "yes", "no");
    let shown = world.ok(&[]);
    assert_eq!(shown.matches("changing from direct form to haplak-mux").count(), 3, "{shown}");
    assert_eq!(world.running(), ["2", "2", "2"]);
    assert!(world.trace().iter().all(|t| t.0 >= 2), "never two down: {:?}", world.trace());
    for i in 0..3 {
        assert!(world.behind_mux(i) && world.read(i, "etc/haplak/shop/route.json").contains("mux"));
        // Its firewall is still on, though this deploy didn't say --firewall.
        assert!(world.read(i, "firewall").contains("mux"));
        assert!(!world.host(i).join("etc/haplak/shop/firewall.ufw").exists());
    }
    // The next is an ordinary deploy.
    world.release("3", "0", "yes", "no");
    assert!(!world.ok(&[]).contains("direct form"));
    assert_eq!(world.running(), ["3", "3", "3"]);
}

#[test]
fn a_move_behind_the_mux_that_fails_is_put_back() {
    let world = World::leaving_direct("to-mux-putback", 3);
    world.release("2", "0", "no", "no");
    world.refuses(&[], "node 0 has its old program back, and serves");
    assert_eq!(world.running(), ["1", "1", "1"]);
    assert!(!world.behind_mux(0) && world.read(0, "etc/haplak/shop/route.json").contains("direct"));
    assert!(world.host(0).join("etc/haplak/shop/firewall.ufw").exists());
    // Tried again, with haplak-mux installed there already, but stopped.
    world.release("3", "0", "yes", "no");
    world.ok(&[]);
    assert_eq!(world.running(), ["3", "3", "3"]);
    assert!((0..3).all(|i| world.behind_mux(i)));
}

#[test]
fn a_wipe_moves_a_direct_form_cluster_behind_the_mux() {
    let world = World::leaving_direct("to-mux-wipe", 5);
    let secret = world.secret();
    // The new cluster never serves: all is as it was.
    world.release("2", "30", "no", "no");
    let (ok, shown) = world.run(&["wipe"], Some("shop.example"));
    assert!(!ok && shown.contains("the old data is back on every node"), "{shown}");
    assert_eq!((world.running(), world.secret()), (vec!["1".into(); 5], secret.clone()));
    assert!((0..5).all(|i| !world.behind_mux(i) && world.read(i, "etc/haplak/shop/route.json").contains("direct")));
    world.release("3", "30", "yes", "no");
    let (ok, shown) = world.run(&["wipe"], Some("shop.example"));
    assert!(ok, "{shown}");
    assert_eq!(world.running(), ["3"; 5]);
    assert_ne!(world.secret(), secret);
    assert!((0..5).all(|i| world.behind_mux(i) && world.read(i, "firewall").contains("mux")));
}

#[test]
fn a_finished_migration_cannot_be_undone() {
    // The last node fails. Whether its old program can go back is for the others to say.
    for (finishes, says) in [("yes", "the data may have been migrated"), ("no", "node 2 has its old program back")] {
        let world = World::deployed(&format!("finished-{finishes}"), 3);
        world.release("2", "10", "yes", finishes);
        world.touch(2, "apt-fails");
        let shown = world.refuses(&["--yes", "--no-backup"], says);
        assert_eq!(shown.contains("putting the old program back"), finishes == "no", "{shown}");
        assert_eq!(world.running(), ["2", "2", "1"]);
    }
}

#[test]
fn a_node_that_is_down_stops_it() {
    let world = World::deployed("down", 3);
    std::fs::remove_file(world.host(1).join("running")).unwrap();
    world.release("2", "0", "yes", "no");
    world.refuses(&[], "node 1 is down, and upgrading another would leave two down");
    assert!(world.trace().is_empty());
    world.ok(&["--allow-down"]);
    assert_eq!(world.running(), ["2", "2", "2"]);
    assert!(world.trace().iter().all(|t| t.0 >= 2), "node 1 went first: {:?}", world.trace());

    world.touch(2, "unreachable");
    world.release("3", "0", "yes", "no");
    world.refuses(&[], "can't reach node 2");
    assert_eq!(world.running(), ["2", "2", "2"]);
    world.ok(&["--allow-down"]);
    assert_eq!(world.running(), ["3", "3", "2"]);
    world.ok(&["0"]);

    // None serves: there's nothing to protect, so it needs no flag.
    std::fs::remove_file(world.host(2).join("unreachable")).unwrap();
    for i in 0..3 {
        let _ = std::fs::remove_file(world.host(i).join("running"));
    }
    world.release("4", "0", "yes", "no");
    world.ok(&[]);
    assert_eq!(world.running(), ["4", "4", "4"]);
}

#[test]
fn a_wipe_switches_at_the_majority() {
    for nodes in [1, 3, 5] {
        let world = World::deployed(&format!("wipe-{nodes}"), nodes);
        let secret = world.secret();
        world.release("2", "20", "yes", "no");
        for typed in ["y", "shop"] {
            let (ok, shown) = world.run(&["wipe"], Some(typed));
            assert!(!ok && shown.contains("Product: 12 rows") && shown.contains("that isn't shop.example: nothing was changed"), "{shown}");
        }
        world.refuses(&["wipe"], "without a terminal");
        world.refuses(&["wipe", "--yes"], "unknown argument");
        world.unchanged();
        assert_eq!(world.secret(), secret);

        let (ok, shown) = world.run(&["wipe"], Some("shop.example"));
        assert!(ok, "{shown}");
        assert_eq!(world.running(), vec!["2"; nodes]);
        for i in 0..nodes {
            assert_eq!(world.read(i, "var/lib/haplak/shop/cluster"), world.secret(), "a new cluster");
            assert_eq!(world.read(i, "var/lib/haplak/shop/log/tls/certificate"), "issued to 1", "its certificate is kept");
            assert_eq!(world.read(i, "var/lib/haplak/shop-before-wipe/data/cluster"), secret, "the old data is too");
        }
        assert_ne!(world.secret(), secret);
        // The two clusters never serve at once, and the gap is one stretch.
        let trace = world.trace();
        assert!(trace.iter().all(|t| t.0 == 0 || t.1 == 0), "{trace:?}");
        let gap = trace.iter().filter(|t| **t == (0, 0)).count();
        let first = trace.iter().position(|t| *t == (0, 0)).unwrap();
        assert!(trace[first..first + gap].iter().all(|t| *t == (0, 0)), "{nodes}: {trace:?}");
        assert_eq!(trace.last().unwrap(), &(0, nodes));

        // Until it's deleted, another is refused.
        let (ok, shown) = world.run(&["wipe"], Some("shop.example"));
        assert!(!ok && shown.contains("wipe --delete-old"), "{shown}");
        assert!(world.ok(&["check"]).contains("the data from before a wipe is in"));
        let (ok, shown) = world.run(&["wipe", "--delete-old"], Some("shop.example"));
        assert!(ok, "{shown}");
        assert!((0..nodes).all(|i| !world.host(i).join("var/lib/haplak/shop-before-wipe").exists()));
        assert!(!world.dir.join("deploy/production/before-wipe").exists());
        // And the next deploy is an ordinary one.
        world.release("3", "0", "yes", "no");
        world.ok(&[]);
        assert_eq!(world.running(), vec!["3"; nodes]);
    }
}

#[test]
fn a_wipe_that_fails_before_it_serves_is_undone() {
    let world = World::deployed("wipe-fails", 5);
    let secret = world.secret();
    let undone = |shown: &str| {
        assert!(shown.contains("the old data is back on every node: nothing was wiped"), "{shown}");
        assert_eq!(world.running(), ["1"; 5]);
        assert_eq!(world.secret(), secret);
        assert!((0..5).all(|i| world.read(i, "var/lib/haplak/shop/cluster") == secret && !world.host(i).join("var/lib/haplak/shop-before-wipe").exists()));
        assert!(!world.dir.join("deploy/production/wipe").exists());
        world.ok(&["check"]);
    };
    // The new cluster never serves.
    world.release("2", "20", "no", "no");
    let (ok, shown) = world.run(&["wipe"], Some("shop.example"));
    assert!(!ok && shown.contains("the new cluster doesn't serve: putting the old data back"), "{shown}");
    undone(&shown);
    // It needs root on every host, without a password.
    world.release("2", "20", "yes", "no");
    world.touch(1, "asks-password");
    world.refuses(&["wipe"], "wiping needs several hosts changed at once");
    std::fs::remove_file(world.host(1).join("asks-password")).unwrap();
}

#[test]
fn an_interrupted_wipe_is_undone_or_goes_on() {
    // deploy.sh is killed as it makes each change in turn, then run again.
    let mut seen = (0, 0);
    for stop_after in 1..=12 {
        let world = World::deployed(&format!("wipe-killed-{stop_after}"), 3);
        let secret = world.secret();
        world.release("2", "20", "yes", "no");
        let stand_in = world.dir.join("stand-in.sh");
        let text = std::fs::read_to_string(&stand_in).unwrap();
        // The laptop dies: every process of deploy.sh's, and what it runs on the hosts.
        let killer = text.replace("\nset -e\n", &format!("\nset -e\n[ ! -e \"$WORLD/dead\" ] || exit 255\ncase \"$(basename \"$0\") $1\" in 'systemctl st'* | 'systemctl restart' | 'dpkg --'*) echo >>\"$WORLD/changes\"; [ \"$(wc -l <\"$WORLD/changes\")\" -le {stop_after} ] || {{ touch \"$WORLD/dead\"; exit 255; }} ;; esac\n"));
        assert_ne!(killer, text);
        std::fs::write(&stand_in, killer).unwrap();
        let (ok, first) = world.run(&["wipe"], Some("shop.example"));
        std::fs::write(&stand_in, &text).unwrap();
        if ok {
            break;
        }
        // An ordinary deploy won't go on from there.
        world.refuses(&[], "a wipe was interrupted");
        let (ok, shown) = world.run(&["wipe"], Some("shop.example"));
        assert!(ok, "{stop_after}: {first}\n\nthen: {shown}");
        if shown.contains("the old data is back on every node. Starting again") {
            seen.0 += 1;
        } else {
            seen.1 += 1;
        }
        println!("{stop_after}: {seen:?} {:?}", world.trace());
        assert_eq!(world.running(), ["2"; 3], "{stop_after}: {shown}");
        assert_ne!(world.secret(), secret);
        for i in 0..3 {
            assert_eq!(world.read(i, "var/lib/haplak/shop/cluster"), world.secret(), "{stop_after}, node {i}");
            assert_eq!(world.read(i, "var/lib/haplak/shop-before-wipe/data/cluster"), secret, "{stop_after}, node {i}");
        }
    }
    assert!(seen.0 > 1 && seen.1 > 1, "both were tried: {seen:?}");
}
