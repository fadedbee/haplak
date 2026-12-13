//! haplak-db's command line.
//!
//! `haplak-db verify FILE...` opens each database file read-only (its node must be
//! stopped) and prints how far it has applied the log and its full-state hash: the hash
//! its dump would end with (see `haplak_db::core::dump`), the same on every node at the
//! same slot. Given several files, it says whether they agree: databases stopped at the same
//! slot must hold exactly the same. Exits 1 if they don't, or a file can't be read.
//!
//! `haplak-db compact-file FILE...` rewrites each database file (its node must be
//! stopped) without its free pages, and prints its size before and after (see
//! `haplak_db::file`; opening a database does this on its own when more than half of a
//! large file is free).

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "haplak-db", about = "haplak-db's tools")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print each database's position and full-state hash, and whether they agree.
    Verify {
        /// Database files (`db.redb`), whose nodes are stopped.
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Rewrite each database file without its free pages.
    CompactFile {
        /// Database files (`db.redb`), whose nodes are stopped.
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Also pack partly filled pages: slower, and inserts are slower afterwards until
        /// pages split again.
        #[arg(long)]
        maximum: bool,
    },
}

fn main() -> ExitCode {
    match Cli::parse().cmd {
        Cmd::Verify { files } => verify(&files),
        Cmd::CompactFile { files, maximum } => compact_files(&files, maximum),
    }
}

fn mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / (1 << 20) as f64)
}

fn compact_files(files: &[PathBuf], maximum: bool) -> ExitCode {
    for file in files {
        if !file.exists() {
            eprintln!("{}: no such file", file.display());
            return ExitCode::FAILURE;
        }
        let done = redb::Database::open(file)
            .map_err(|e| format!("{e} (is its node still running?)"))
            .and_then(|mut db| haplak_db::file::compact_file(&mut db, file, maximum));
        match done {
            Ok((before, after)) => println!(
                "{}: {} ({}% free) became {} ({}% free)",
                file.display(),
                mib(before.file_bytes),
                before.free_percent(),
                mib(after.file_bytes),
                after.free_percent()
            ),
            Err(e) => {
                eprintln!("{}: {e}", file.display());
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}

fn verify(files: &[PathBuf]) -> ExitCode {
    match haplak_db::verify(files) {
        Ok(v) => {
            println!("{}", v.report());
            if v.agree() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
