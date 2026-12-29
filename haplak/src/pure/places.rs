//! Where a command-line flag's value goes in a config file's JSON. Flags are grouped by the
//! struct that declares them (clap names each group after its struct), and each struct sits
//! at a known place in `haplak::Config`.

/// Each config struct's place in `haplak::Config`'s JSON.
pub const STRUCTS: &[(&str, &[&str])] = &[
    ("Config", &[]),
    ("NodeConfig", &["node"]),
    ("Timing", &["node", "timing"]),
    ("BlobsConfig", &["node", "blobs"]),
    ("CompactionConfig", &["node", "compaction"]),
    ("DnsConfig", &["node", "dns"]),
    ("DbConfig", &["db"]),
    ("MailConfig", &["mail"]),
    ("AuthOverrides", &["auth"]),
    ("TlsConfig", &["tls"]),
];

/// The JSON path of the flag `id`, declared by the struct `group`: its struct's place, then
/// its field. A flag's id is its field's name except where two structs' fields would clash.
/// `None` for a struct this table doesn't know.
pub fn path(group: &str, id: &str) -> Option<Vec<String>> {
    let (_, place) = STRUCTS.iter().find(|(g, _)| *g == group)?;
    let field = match (group, id) {
        ("Config", "app_secret_file") => "secret_file",
        ("BlobsConfig", id) => id.strip_prefix("blobs_").unwrap_or(id),
        // `--dns` turns DNS on: the object's presence, not a field (see `is_presence`).
        ("DnsConfig", "dns") | ("TlsConfig", "tls") => return Some(place.iter().map(|s| s.to_string()).collect()),
        ("TlsConfig", "tls_name") => "names",
        ("TlsConfig", "tls_no_node_name") => "node_name",
        ("TlsConfig", id) => id.strip_prefix("tls_").unwrap_or(id),
        (_, id) => id,
    };
    Some(place.iter().map(|s| s.to_string()).chain([field.to_string()]).collect())
}

/// A flag whose value is the presence of its struct's object (`--dns`): it adds the object
/// if the file has none, and otherwise leaves it as it is.
pub fn is_presence(group: &str, id: &str) -> bool {
    matches!((group, id), ("DnsConfig", "dns") | ("TlsConfig", "tls"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(path("Config", "http").unwrap(), ["http"]);
        assert_eq!(path("Config", "app_secret_file").unwrap(), ["secret_file"]);
        assert_eq!(path("NodeConfig", "peers").unwrap(), ["node", "peers"]);
        assert_eq!(path("Timing", "tick_ms").unwrap(), ["node", "timing", "tick_ms"]);
        assert_eq!(path("BlobsConfig", "blobs_max_bytes").unwrap(), ["node", "blobs", "max_bytes"]);
        assert_eq!(path("DnsConfig", "dns").unwrap(), ["node", "dns"]);
        assert_eq!(path("DbConfig", "path").unwrap(), ["db", "path"]);
        assert_eq!(path("AuthOverrides", "admins_need_2fa").unwrap(), ["auth", "admins_need_2fa"]);
        assert_eq!(path("Other", "x"), None);
        assert!(is_presence("DnsConfig", "dns") && !is_presence("DnsConfig", "zone"));
        assert_eq!(path("TlsConfig", "tls").unwrap(), ["tls"]);
        assert_eq!(path("TlsConfig", "tls_name").unwrap(), ["tls", "names"]);
        assert_eq!(path("TlsConfig", "tls_no_node_name").unwrap(), ["tls", "node_name"]);
        assert_eq!(path("TlsConfig", "tls_agree_tos").unwrap(), ["tls", "agree_tos"]);
        assert!(is_presence("TlsConfig", "tls"));
    }
}
