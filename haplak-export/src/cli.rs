//! `myapp export` and `myapp import`: subcommands an app adds to its command line, and the
//! same structs as JSON config (for scheduled exports).
//!
//! ```ignore
//! #[derive(clap::Subcommand)]
//! enum Cmd {
//!     Serve,
//!     Export(haplak_export::cli::ExportArgs),
//!     Import(haplak_export::cli::ImportArgs),
//! }
//! ```
//!
//! `export` reads a **stopped** node's files (one process may open a database file at a time),
//! without changing them. For a running node, use its admin download (see [`crate::web`]):
//! `curl -b cookies.txt 'https://n0.example.org/admin/export?format=postgres' > dump.sql`.
//!
//! `import` writes through a running cluster: run it on one node (instead of serving), while
//! the others serve.

#[cfg(feature = "json")]
use crate::Imported;
use crate::{Error, ExportOptions, Format, Summary};
#[cfg(feature = "json")]
use haplak_db::Database;
use haplak_db::{DbConfig, Models};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;

fn default_format() -> Format {
    crate::cli_default_format()
}

/// `export`: a snapshot (or with `--since`, changes) of a stopped node's database.
#[derive(clap::Args, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportArgs {
    /// The format.
    #[arg(long, value_enum, default_value_t = default_format())]
    #[serde(default = "default_format")]
    pub format: Format,
    /// Models to export, by name or table, comma-separated [default: every model].
    #[arg(long, value_delimiter = ',')]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// Export the changes from this slot (the `next` an earlier export printed), not a snapshot.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    /// A backup, for `import` to restore: include the fields marked `#[export(skip)]`
    /// (personal data, say) or `#[secret]` (passwords' hashes), and copy blobs beside the output (`<output>.blobs/`). Deleting
    /// data in the cluster can't reach a backup.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub backup: bool,
    /// Compress the output with gzip.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gzip: bool,
    /// The file to write, which only you may read [default: standard output].
    #[arg(long, short)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<PathBuf>,
}

/// Runs `export` against a stopped node: its haplak-consensus config (for the data directory and the
/// cluster's name) and its database config.
pub fn export(args: &ExportArgs, node: &haplak_consensus::NodeConfig, db: &DbConfig, models: &Models) -> Result<Summary, Error> {
    let node = node.clone().normalise().map_err(Error::Refused)?;
    let data_dir = node.data_dir.clone().expect("normalise sets data_dir");
    let mut opts = ExportOptions::new(args.format);
    opts.models = args.models.clone();
    opts.backup = args.backup;
    let mut out: Box<dyn Write> = match &args.output {
        Some(path) => {
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "export".into());
            opts.blobs_dir = opts.backup.then(|| path.with_file_name(format!("{name}.blobs")));
            if let Some(dir) = opts.blobs_dir.as_ref().filter(|d| d.exists()) {
                crate::private::own_directory(dir)?; // an earlier backup's, perhaps
            }
            Box::new(std::io::BufWriter::new(crate::private::file(path)?))
        }
        None => Box::new(std::io::BufWriter::new(std::io::stdout().lock())),
    };
    let summary = if args.gzip {
        let mut gz = flate2::write::GzEncoder::new(out, flate2::Compression::default());
        let s = crate::export_offline(models, &db.path, &data_dir, &node.cluster, args.since, &opts, &mut gz)?;
        out = gz.finish()?;
        s
    } else {
        crate::export_offline(models, &db.path, &data_dir, &node.cluster, args.since, &opts, &mut out)?
    };
    out.flush()?;
    Ok(summary)
}

/// What to say when `export` is done (to standard error, as the export may be on standard
/// output).
pub fn report(s: &Summary) -> String {
    let left_out = if s.left_out.is_empty() { String::new() } else { format!(" (left out, as only a backup may hold their keys: {})", s.left_out.join(", ")) };
    format!("exported {} rows of {}{left_out}; every slot below {} is included: next time, export with --since {}", s.rows, s.models.join(", "), s.next, s.next)
}

/// `import`: restores a JSON snapshot export into an empty database (a new cluster).
#[cfg(feature = "json")]
#[derive(clap::Args, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportArgs {
    /// The backup to restore (a JSON export made with `--backup`; its blobs beside it, in
    /// `<file>.blobs/`).
    pub input: PathBuf,
}

#[cfg(feature = "json")]
pub fn import(args: &ImportArgs, db: &Database) -> Result<Imported, Error> {
    crate::import_json(db, &args.input)
}

#[cfg(feature = "json")]
pub fn import_report(i: &Imported) -> String {
    format!(
        "imported {} rows in {} transactions ({} blobs uploaded again), from cluster {:?} at slot {} ({})",
        i.rows, i.transactions, i.uploaded, i.from_cluster, i.from_slot, i.from_time
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct App {
        #[command(subcommand)]
        cmd: Cmd,
    }

    #[derive(clap::Subcommand)]
    enum Cmd {
        Export(ExportArgs),
    }

    #[test]
    fn arguments_and_config_are_one_struct() {
        let App { cmd: Cmd::Export(a) } = App::try_parse_from(["app", "export", "--models", "account,event", "--since", "12", "-o", "x.jsonl"]).unwrap();
        assert_eq!(a.format, crate::cli_default_format());
        assert_eq!((a.models.len(), a.since, a.output.as_deref()), (2, Some(12), Some(std::path::Path::new("x.jsonl"))));
        // The same as JSON (a scheduled export's config), with defaults for what's left out.
        let json = serde_json::to_string(&a).unwrap();
        assert_eq!(serde_json::from_str::<ExportArgs>(&json).unwrap(), a);
        let minimal: ExportArgs = serde_json::from_str(r#"{"since": 3}"#).unwrap();
        assert_eq!((minimal.format, minimal.since, minimal.gzip), (crate::cli_default_format(), Some(3), false));
        assert!(serde_json::from_str::<ExportArgs>(r#"{"sinse": 3}"#).is_err(), "unknown fields are refused");
    }
}
