//! A node's host, as `haplak deploy init --host` and `deploy.json` give it: its IP address,
//! and the node's name besides `nodeN`, if it has one.
//!
//! A name here has to be one the node accepts when it starts, so it's refused by the machine
//! `deploy init` runs on, not by the hosts. haplak-consensus has those rules, which this
//! crate doesn't depend on: `haplak`'s tests check that the two agree.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;

/// `192.0.2.10`, or `192.0.2.10,ev`. (No IP address contains a comma.)
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Host {
    pub ip: IpAddr,
    /// The node's name besides `nodeN`, in lower case: `ev`, which the cluster's DNS serves
    /// as `ev.<zone>`.
    pub name: Option<String>,
}

impl FromStr for Host {
    type Err = String;

    fn from_str(s: &str) -> Result<Host, String> {
        let (ip, name) = match s.split_once(',') {
            Some((ip, name)) => (ip, Some(name)),
            None => (s, None),
        };
        let ip = ip.trim().parse().map_err(|_| format!("{ip:?} isn't an IP address (the node's peers reach it there, and the DNS delegation needs it)"))?;
        Ok(Host { ip, name: name.map(|n| node_name(n.trim())).transpose()? })
    }
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.name {
            Some(name) => write!(f, "{},{name}", self.ip),
            None => write!(f, "{}", self.ip),
        }
    }
}

impl TryFrom<String> for Host {
    type Error = String;

    fn try_from(s: String) -> Result<Host, String> {
        s.parse()
    }
}

impl From<Host> for String {
    fn from(h: Host) -> String {
        h.to_string()
    }
}

/// A node's name, in lower case: one DNS label, which doesn't already mean something in the
/// cluster's zone, or to `deploy.sh`.
fn node_name(name: &str) -> Result<String, String> {
    let lower = name.to_ascii_lowercase();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if lower.contains('.') || !crate::core::route::valid_name(&lower) {
        return Err(format!("the node name {name:?} must be 1 to 63 letters, digits and '-', not starting or ending with '-'"));
    }
    if digits(&lower) {
        return Err(format!("the node name {name:?} is a number, which deploy.sh takes as a node's number"));
    }
    if lower == "leader" || lower == "www" || lower.strip_prefix("node").is_some_and(digits) {
        return Err(format!("the node name {name:?} already means something in the cluster's zone"));
    }
    Ok(lower)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(s: &str) -> Host {
        s.parse().unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    #[test]
    fn with_and_without_a_name() {
        assert_eq!(host("192.0.2.10"), Host { ip: "192.0.2.10".parse().unwrap(), name: None });
        assert_eq!(host("192.0.2.10,ev"), Host { ip: "192.0.2.10".parse().unwrap(), name: Some("ev".into()) });
        assert_eq!(host("2001:db8::30,hk"), Host { ip: "2001:db8::30".parse().unwrap(), name: Some("hk".into()) });
        assert_eq!(host("192.0.2.10,EV").name.as_deref(), Some("ev"), "in lower case, as the nodes use it");
        for s in ["192.0.2.10", "192.0.2.10,ev", "2001:db8::30,hk"] {
            assert_eq!(host(s).to_string(), s);
        }
    }

    #[test]
    fn to_json_and_back() {
        let hosts = vec![host("192.0.2.10,ev"), host("2001:db8::30")];
        let json = serde_json::to_string(&hosts).unwrap();
        assert_eq!(json, r#"["192.0.2.10,ev","2001:db8::30"]"#);
        assert_eq!(serde_json::from_str::<Vec<Host>>(&json).unwrap(), hosts);
        assert!(serde_json::from_str::<Host>(r#""192.0.2.10,www""#).unwrap_err().to_string().contains("www"), "checked from a file too");
    }

    #[test]
    fn what_is_refused() {
        let err = |s: &str| s.parse::<Host>().unwrap_err();
        for s in ["", "a.example.com", "192.0.2", "192.0.2.10:7400", ",ev"] {
            assert!(err(s).contains("IP address"), "{s}");
        }
        let long = "x".repeat(64);
        for name in ["", "new_york", "ny.us", "-ny", "ny-", "ny,us", "münchen", &long] {
            assert!(err(&format!("192.0.2.10,{name}")).contains("letters, digits"), "{name}");
        }
        for name in ["7", "007"] {
            assert!(err(&format!("192.0.2.10,{name}")).contains("number"), "{name}");
        }
        for name in ["node0", "Node12", "leader", "www", "WWW"] {
            assert!(err(&format!("192.0.2.10,{name}")).contains("already means"), "{name}");
        }
        for name in ["1st", "node", "node-a", "node1a", "check"] {
            assert_eq!(host(&format!("192.0.2.10,{name}")).name.as_deref(), Some(name));
        }
    }
}
