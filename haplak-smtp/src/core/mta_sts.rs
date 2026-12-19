//! MTA-STS (RFC 8461): a domain's word that its mail servers have TLS, and which they are.

/// A domain's policy, from `https://mta-sts.<domain>/.well-known/mta-sts.txt`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub mode: Mode,
    /// Names its servers must have: `mx.example.com`, or `*.example.com`.
    pub mx: Vec<String>,
    /// How long to keep it, in seconds.
    pub max_age: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Send only to its servers, over TLS with a good certificate.
    Enforce,
    /// As without, but report what would have failed.
    Testing,
    None,
}

/// The longest a policy is kept: a year.
pub const MAX_AGE: u64 = 31_557_600;

impl Policy {
    pub fn parse(text: &str) -> Result<Policy, String> {
        let (mut version, mut mode, mut mx, mut max_age) = (false, None, Vec::new(), None);
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let (key, value) = line.split_once(':').ok_or_else(|| format!("not a field: {line:?}"))?;
            let value = value.trim();
            match key.trim() {
                "version" => version = value == "STSv1",
                "mode" => {
                    mode = Some(match value {
                        "enforce" => Mode::Enforce,
                        "testing" => Mode::Testing,
                        "none" => Mode::None,
                        _ => return Err(format!("unknown mode {value:?}")),
                    })
                }
                "mx" => mx.push(value.trim_end_matches('.').to_ascii_lowercase()),
                "max_age" => max_age = Some(value.parse::<u64>().map_err(|_| "max_age isn't a number")?.min(MAX_AGE)),
                _ => {}
            }
        }
        if !version {
            return Err("not an STSv1 policy".into());
        }
        let mode = mode.ok_or("no mode")?;
        if mx.is_empty() && mode != Mode::None {
            return Err("no mx".into());
        }
        Ok(Policy { mode, mx, max_age: max_age.ok_or("no max_age")? })
    }

    /// Whether `host` is one of its mail servers. `*.example.com` stands for one label.
    pub fn allows(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.mx.iter().any(|m| match m.strip_prefix("*.") {
            Some(rest) => host.split_once('.').is_some_and(|(label, h)| !label.is_empty() && h == rest),
            None => *m == host,
        })
    }

    /// As served: what [`Policy::parse`] reads.
    pub fn text(&self) -> String {
        let mode = match self.mode {
            Mode::Enforce => "enforce",
            Mode::Testing => "testing",
            Mode::None => "none",
        };
        let mx: String = self.mx.iter().map(|m| format!("mx: {m}\r\n")).collect();
        format!("version: STSv1\r\nmode: {mode}\r\n{mx}max_age: {}\r\n", self.max_age)
    }
}

/// The policy's id, from the TXT record at `_mta-sts.<domain>`: a new id means a new policy.
/// `None` if the domain has no policy (or says so badly).
pub fn record_id<'a>(txt: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut ours = txt.into_iter().filter(|t| t.starts_with("v=STSv1"));
    let record = ours.next()?;
    if ours.next().is_some() {
        return None;
    }
    let id = record.split(';').filter_map(|f| f.trim().strip_prefix("id=")).next()?.trim();
    (!id.is_empty() && id.len() <= 32 && id.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policies() {
        let p = Policy::parse("version: STSv1\nmode: enforce\nmx: mail.example.com\nmx: *.Example.net\nmax_age: 604800\n").unwrap();
        assert_eq!((p.mode, p.max_age), (Mode::Enforce, 604_800));
        assert!(p.allows("mail.example.com.") && p.allows("A.example.net"));
        assert!(!p.allows("example.net") && !p.allows("a.b.example.net") && !p.allows("x.example.com"));
        assert_eq!(Policy::parse(&p.text()).unwrap(), p);
        for bad in ["", "mode: enforce\nmx: a\nmax_age: 1", "version: STSv1\nmode: enforce\nmax_age: 1", "version: STSv1\nmode: x\nmx: a\nmax_age: 1", "version: STSv1\nmode: testing\nmx: a\nmax_age: x", "<html>"] {
            assert!(Policy::parse(bad).is_err(), "{bad:?}");
        }
        assert!(Policy::parse("version: STSv1\nmode: none\nmax_age: 1").is_ok());
    }

    #[test]
    fn records() {
        assert_eq!(record_id(["v=spf1 -all", "v=STSv1; id=20261217T00;"]), Some("20261217T00".into()));
        assert_eq!(record_id(["v=STSv1; id=1", "v=STSv1; id=2"]), None);
        assert_eq!(record_id(["v=STSv1; id=a b"]), None);
        assert_eq!(record_id([]), None);
    }
}
