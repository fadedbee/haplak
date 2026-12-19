use std::fmt;

/// A command, with its arguments checked. Message numbers count from one.
#[derive(Clone, PartialEq, Eq)]
pub enum Command {
    Capa,
    Stls,
    User(String),
    Pass(String),
    /// `AUTH`, with a mechanism and perhaps an initial response (still in base 64). `AUTH`
    /// alone lists the mechanisms.
    Auth(Option<String>, Option<String>),
    Utf8,
    Quit,
    Stat,
    List(Option<u32>),
    Retr(u32),
    Dele(u32),
    Noop,
    Rset,
    Top(u32, u32),
    Uidl(Option<u32>),
}

/// Passwords aren't written to logs.
impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Command::Pass(_) => f.write_str("Pass(..)"),
            Command::Auth(m, r) => write!(f, "Auth({m:?}, {})", if r.is_some() { "Some(..)" } else { "None" }),
            Command::User(u) => write!(f, "User({u:?})"),
            Command::List(n) => write!(f, "List({n:?})"),
            Command::Retr(n) => write!(f, "Retr({n})"),
            Command::Dele(n) => write!(f, "Dele({n})"),
            Command::Top(n, l) => write!(f, "Top({n}, {l})"),
            Command::Uidl(n) => write!(f, "Uidl({n:?})"),
            other => f.write_str(match other {
                Command::Capa => "Capa",
                Command::Stls => "Stls",
                Command::Utf8 => "Utf8",
                Command::Quit => "Quit",
                Command::Stat => "Stat",
                Command::Noop => "Noop",
                _ => "Rset",
            }),
        }
    }
}

/// Why a line isn't a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wrong {
    Unknown,
    /// The command is known, but not its arguments.
    Arguments,
}

/// The longest command line, without its CRLF. RFC 2449 allows 255 octets; a password
/// with spaces may need more.
pub const LONGEST: usize = 1024;

fn number(s: Option<&str>) -> Result<u32, Wrong> {
    let s = s.ok_or(Wrong::Arguments)?;
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Wrong::Arguments);
    }
    s.parse().map_err(|_| Wrong::Arguments)
}

fn optional(s: Option<&str>) -> Result<Option<u32>, Wrong> {
    s.map(|s| number(Some(s))).transpose()
}

/// Parses a line, without its CRLF.
pub fn parse(line: &str) -> Result<Command, Wrong> {
    let (keyword, rest) = match line.split_once(' ') {
        Some((k, r)) => (k, Some(r)),
        None => (line, None),
    };
    let mut args = rest.unwrap_or("").split(' ').filter(|a| !a.is_empty());
    let mut next = || args.next();
    let command = match keyword.to_ascii_uppercase().as_str() {
        "CAPA" => Command::Capa,
        "STLS" => Command::Stls,
        "UTF8" => Command::Utf8,
        "QUIT" => Command::Quit,
        "STAT" => Command::Stat,
        "NOOP" => Command::Noop,
        "RSET" => Command::Rset,
        "USER" => Command::User(next().ok_or(Wrong::Arguments)?.to_string()),
        // The password is the rest of the line, spaces and all.
        "PASS" => return rest.filter(|r| !r.is_empty()).map(|r| Command::Pass(r.to_string())).ok_or(Wrong::Arguments),
        "AUTH" => {
            let mechanism = next().map(|m| m.to_ascii_uppercase());
            Command::Auth(mechanism, next().map(str::to_string))
        }
        "LIST" => Command::List(optional(next())?),
        "UIDL" => Command::Uidl(optional(next())?),
        "RETR" => Command::Retr(number(next())?),
        "DELE" => Command::Dele(number(next())?),
        "TOP" => Command::Top(number(next())?, number(next())?),
        _ => return Err(Wrong::Unknown),
    };
    if next().is_some() {
        return Err(Wrong::Arguments);
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_parsed_with_their_arguments() {
        assert_eq!(parse("capa"), Ok(Command::Capa));
        assert_eq!(parse("USER ann@b.test"), Ok(Command::User("ann@b.test".into())));
        assert_eq!(parse("PASS abcd efgh ijkl mnop"), Ok(Command::Pass("abcd efgh ijkl mnop".into())));
        assert_eq!(parse("PASS"), Err(Wrong::Arguments));
        assert_eq!(parse("AUTH PLAIN AGEAYg=="), Ok(Command::Auth(Some("PLAIN".into()), Some("AGEAYg==".into()))));
        assert_eq!(parse("AUTH"), Ok(Command::Auth(None, None)));
        assert_eq!(parse("LIST"), Ok(Command::List(None)));
        assert_eq!(parse("LIST 2"), Ok(Command::List(Some(2))));
        assert_eq!(parse("TOP 1 10"), Ok(Command::Top(1, 10)));
        assert_eq!(parse("TOP 1"), Err(Wrong::Arguments));
        assert_eq!(parse("RETR -1"), Err(Wrong::Arguments));
        assert_eq!(parse("RETR 99999999999"), Err(Wrong::Arguments));
        assert_eq!(parse("STAT 1"), Err(Wrong::Arguments));
        assert_eq!(parse("APOP ann x"), Err(Wrong::Unknown));
        assert_eq!(format!("{:?}", parse("PASS secret").unwrap()), "Pass(..)");
    }
}
