//! `haplak`, Haplak's creator: it writes new apps. It never runs them: each app's own
//! `run.sh` does that.
//!
//! ```text
//! haplak new shop --starter minimal     a new app in shop/, ready for ./run.sh
//! haplak deploy init --host IP... --zone DOMAIN --agree-tos [--staging] [--direct]
//!                                        deploy/production/ (or staging/): configs, secrets
//!                                        and the script that deploys to real hosts
//! haplak package [--staging] [--mux]     target/haplak/*.deb, for each kind of host
//! haplak check-pure                      whether src/pure is pure
//! ```

mod check_pure;
mod pure;
mod deploy;
mod new;
mod package;

use crate::pure::names::Names;
use crate::pure::rename::Haplak;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

/// The haplak a new app depends on: this creator's own version, as the two are always the same
/// (plans/crate-versioning-policy.md; `tests/new.rs` fails while they differ).
const HAPLAK_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Parser)]
#[command(name = "haplak", version, about = "Haplak's creator: writes new apps")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Write a new app into a new directory, from a starter.
    New {
        /// The app's name: its crate's, its binary's and its directory's.
        name: String,
        /// What it starts with: `minimal` is one page and the layout around it.
        #[arg(long, default_value = "minimal")]
        starter: String,
        /// Where to write it [default: NAME, in this directory].
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Depend on a checkout of the framework (its `haplak` crate's directory) instead
        /// of the released `haplak`.
        #[arg(long, value_name = "DIR")]
        path: Option<PathBuf>,
        /// Don't make the app a git repository.
        #[arg(long)]
        no_git: bool,
    },
    /// Files for running the app on real hosts.
    #[command(subcommand)]
    Deploy(Deploy),
    /// Build the app (or haplak-mux) as a static Linux binary for each kind of host in
    /// deploy.json, and write a Debian package of it into target/haplak/. Prints each
    /// package's target and path.
    Package {
        /// The staging- package (deploy/staging/deploy.json).
        #[arg(long)]
        staging: bool,
        /// haplak-mux's package, built from the same place as the app's haplak.
        #[arg(long)]
        mux: bool,
        /// Only this target [default: each one deploy.json uses]; repeat for several.
        #[arg(long, value_name = "TARGET")]
        target: Vec<String>,
        /// Package this binary, already built for --target, instead of building one.
        #[arg(long, value_name = "FILE")]
        binary: Option<PathBuf>,
        /// The app's binary's name [default: from its Cargo.toml].
        #[arg(long)]
        app: Option<String>,
        /// The app's directory.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// Check that src/pure/ names nothing impure: only itself, libraries that just work things
    /// out, and other Haplak crates' pure code. (Clippy checks what it calls in the standard
    /// library: see clippy.toml.) Says too which files outside it could move in: a hint, which
    /// fails nothing.
    CheckPure {
        /// The app's directory; or several.
        #[arg(default_value = ".")]
        path: Vec<PathBuf>,
    },
}

#[derive(Subcommand)]
enum Deploy {
    /// Write deploy/production/ (or deploy/staging/): each node's config, the secrets, and
    /// the script that packages the app and installs it on each host, one at a time.
    Init {
        #[command(flatten)]
        config: haplak_config::DeployConfig,
        /// The app's binary's name [default: from its Cargo.toml].
        #[arg(long)]
        app: Option<String>,
        /// The app's directory.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
}

fn main() {
    if let Err(e) = run(Cli::parse()) {
        eprintln!("haplak: {e}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.cmd {
        Cmd::New {
            name,
            starter,
            dir,
            path,
            no_git,
        } => {
            let app = Names::new(&name)?;
            let haplak = match path {
                None => Haplak::Version(HAPLAK_VERSION.into()),
                Some(p) => {
                    let p = p
                        .canonicalize()
                        .map_err(|e| format!("{}: {e}", p.display()))?;
                    let manifest = std::fs::read_to_string(p.join("Cargo.toml"))
                        .map_err(|e| format!("{}: not the haplak crate ({e})", p.display()))?;
                    if !manifest.contains("\nname = \"haplak\"\n") {
                        return Err(format!("{}: not the haplak crate", p.display()));
                    }
                    Haplak::Path(p.display().to_string())
                }
            };
            let dir = dir.unwrap_or_else(|| PathBuf::from(&name));
            let files = new::new(&app, &starter, &dir, &haplak, !no_git)?;
            println!(
                "haplak: wrote {} ({files} files, from the {starter} starter). Next:\n\n    cd {}\n    ./run.sh\n",
                dir.display(),
                dir.display()
            );
            Ok(())
        }
        Cmd::Deploy(Deploy::Init { config, app, dir }) => {
            let written = deploy::init(&dir, app.as_deref(), &config)?;
            if written.is_empty() {
                println!("haplak: deploy/ is up to date");
            } else {
                for path in &written {
                    println!("wrote {path}");
                }
                let kind = crate::pure::deploy::dir_name(config.staging);
                println!("\nNext: read deploy/{kind}/README.md, then run\n    deploy/{kind}/deploy.sh --dry-run");
            }
            Ok(())
        }
        Cmd::CheckPure { path } => {
            let mut wrong = 0;
            for dir in &path {
                let report = check_pure::check_pure(dir)?;
                // Which app, where there are several.
                let of = if path.len() > 1 { format!("{}: ", dir.display()) } else { String::new() };
                for e in &report.errors {
                    eprintln!("error: {of}{e}");
                }
                for h in &report.hints {
                    println!("hint: {of}{h}");
                }
                wrong += report.errors.len();
            }
            match wrong {
                0 => Ok(()),
                1 => Err("src/pure names something that isn't pure".into()),
                n => Err(format!("src/pure names {n} things that aren't pure")),
            }
        }
        Cmd::Package { staging, mux, target, binary, app, dir } => {
            let req = package::Request { dir: &dir, app: app.as_deref(), staging, mux, targets: target, binary };
            for (target, path) in package::package(&req)? {
                println!("{target} {}", path.display());
            }
            Ok(())
        }
    }
}
