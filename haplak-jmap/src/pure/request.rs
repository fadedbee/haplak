//! Requests and responses (RFC 8620 §3.3 and §3.4), result references (§3.7), and the
//! creation ids that later calls may refer to (§5.3).

use super::error::{MethodError, RequestError};
use super::size::Room;
use serde::de::{self, Deserializer, SeqAccess, Visitor};
use serde::ser::{SerializeTuple, Serializer};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fmt;

pub const CORE: &str = "urn:ietf:params:jmap:core";
pub const MAIL: &str = "urn:ietf:params:jmap:mail";
pub const SUBMISSION: &str = "urn:ietf:params:jmap:submission";
pub const QUOTA: &str = "urn:ietf:params:jmap:quota";
pub const WEBSOCKET: &str = "urn:ietf:params:jmap:websocket";
pub const VACATION: &str = "urn:ietf:params:jmap:vacationresponse";

/// Every capability offered.
pub const CAPABILITIES: [&str; 6] = [CORE, MAIL, SUBMISSION, QUOTA, WEBSOCKET, VACATION];

/// Capabilities registered with IANA that aren't offered, which a request may still name:
/// some clients name all they know of. Their methods are unknown here.
const NOT_OFFERED: [&str; 8] = [
    "urn:ietf:params:jmap:mdn",
    "urn:ietf:params:jmap:smimeverify",
    "urn:ietf:params:jmap:blob",
    "urn:ietf:params:jmap:contacts",
    "urn:ietf:params:jmap:calendars",
    "urn:ietf:params:jmap:principals",
    "urn:ietf:params:jmap:sieve",
    "urn:ietf:params:jmap:submission:delayed",
];

/// A method call, or its response: `[name, arguments, callId]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Invocation {
    pub name: String,
    pub arguments: Map<String, Value>,
    pub call_id: String,
}

impl Invocation {
    pub fn new(name: impl Into<String>, arguments: Map<String, Value>, call_id: impl Into<String>) -> Invocation {
        Invocation { name: name.into(), arguments, call_id: call_id.into() }
    }

    pub fn error(error: &MethodError, call_id: &str) -> Invocation {
        let Value::Object(arguments) = error.to_json() else { unreachable!() };
        Invocation::new("error", arguments, call_id)
    }
}

impl Serialize for Invocation {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut t = s.serialize_tuple(3)?;
        t.serialize_element(&self.name)?;
        t.serialize_element(&self.arguments)?;
        t.serialize_element(&self.call_id)?;
        t.end()
    }
}

impl<'de> Deserialize<'de> for Invocation {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Invocation, D::Error> {
        struct Three;
        impl<'de> Visitor<'de> for Three {
            type Value = Invocation;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("[name, arguments, callId]")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Invocation, A::Error> {
                let name = seq.next_element()?.ok_or_else(|| de::Error::invalid_length(0, &self))?;
                let arguments = seq.next_element()?.ok_or_else(|| de::Error::invalid_length(1, &self))?;
                let call_id = seq.next_element()?.ok_or_else(|| de::Error::invalid_length(2, &self))?;
                if seq.next_element::<de::IgnoredAny>()?.is_some() {
                    return Err(de::Error::invalid_length(4, &self));
                }
                Ok(Invocation { name, arguments, call_id })
            }
        }
        d.deserialize_seq(Three)
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub using: Vec<String>,
    pub method_calls: Vec<Invocation>,
    #[serde(default)]
    pub created_ids: Option<HashMap<String, String>>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Response {
    pub method_responses: Vec<Invocation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_ids: Option<HashMap<String, String>>,
    pub session_state: String,
}

/// A request's bytes, read, and checked against what is offered.
pub fn parse(bytes: &[u8], max_calls: usize) -> Result<Request, RequestError> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| RequestError::NotJson)?;
    let request: Request = serde_json::from_value(value).map_err(|e| RequestError::NotRequest(e.to_string()))?;
    check(&request, max_calls)?;
    Ok(request)
}

pub fn check(request: &Request, max_calls: usize) -> Result<(), RequestError> {
    if let Some(unknown) = request.using.iter().find(|u| !CAPABILITIES.contains(&u.as_str()) && !NOT_OFFERED.contains(&u.as_str())) {
        return Err(RequestError::UnknownCapability(unknown.clone()));
    }
    if request.method_calls.len() > max_calls {
        return Err(RequestError::Limit("maxCallsInRequest"));
    }
    Ok(())
}

/// The arguments with each `#name` (a result reference) replaced by `name` and what it
/// points at, in the responses so far. What is copied out of them must fit in `room`.
pub fn resolve(mut arguments: Map<String, Value>, responses: &[Invocation], mut room: Room) -> Result<Map<String, Value>, MethodError> {
    let referring: Vec<String> = arguments.keys().filter(|k| k.starts_with('#')).cloned().collect();
    for key in referring {
        let name = &key[1..];
        if arguments.contains_key(name) {
            return Err(MethodError::invalid_arguments(format!("Both {name} and #{name} were given")));
        }
        let reference = arguments.remove(&key).unwrap_or_default();
        let (Some(of), Some(method), Some(path)) = (reference["resultOf"].as_str(), reference["name"].as_str(), reference["path"].as_str()) else {
            return Err(MethodError::invalid_result_reference(format!("#{name} isn't a result reference")));
        };
        let Some(response) = responses.iter().find(|r| r.call_id == of) else {
            return Err(MethodError::invalid_result_reference(format!("No call {of} came before")));
        };
        if response.name != method {
            return Err(MethodError::invalid_result_reference(format!("Call {of}'s response is {}, not {method}", response.name)));
        }
        let found = match path.strip_prefix('/') {
            Some(rest) => {
                let (token, after) = step(rest);
                response.arguments.get(&token).map_or(Ok(None), |v| pointer(v, after, &mut room))?
            }
            None if path.is_empty() => {
                room.take_map(&response.arguments)?;
                Some(Value::Object(response.arguments.clone()))
            }
            None => None,
        };
        let found = found.ok_or_else(|| MethodError::invalid_result_reference(format!("{path} points at nothing in {of}'s response")))?;
        arguments.insert(name.to_string(), found);
    }
    Ok(arguments)
}

/// What a JSON Pointer (RFC 6901) points at, where `*` in an array applies the rest of the
/// pointer to each item, flattening arrays it finds (RFC 8620 §3.7). `None` is for nothing,
/// and it's an error if the copy doesn't fit in `room`.
pub fn pointer(value: &Value, path: &str, room: &mut Room) -> Result<Option<Value>, MethodError> {
    let Some(rest) = path.strip_prefix('/') else {
        if !path.is_empty() {
            return Ok(None);
        }
        room.take(value)?;
        return Ok(Some(value.clone()));
    };
    let (token, after) = step(rest);
    match value {
        Value::Array(items) if token == "*" => {
            let mut all = Vec::new();
            for item in items {
                match pointer(item, after, room)? {
                    Some(Value::Array(inner)) => all.extend(inner),
                    Some(one) => all.push(one),
                    None => return Ok(None),
                }
            }
            Ok(Some(Value::Array(all)))
        }
        Value::Array(items) => token.parse::<usize>().ok().and_then(|i| items.get(i)).map_or(Ok(None), |v| pointer(v, after, room)),
        Value::Object(map) => map.get(&token).map_or(Ok(None), |v| pointer(v, after, room)),
        _ => Ok(None),
    }
}

/// A pointer's first token, unescaped, and the pointer after it.
fn step(rest: &str) -> (String, &str) {
    let (token, after) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    (token.replace("~1", "/").replace("~0", "~"), after)
}

/// An id, or `#name` for one made earlier in the request, as the id it is.
pub fn created(id: &str, ids: &HashMap<String, String>) -> Option<String> {
    match id.strip_prefix('#') {
        Some(name) => ids.get(name).cloned(),
        None => Some(id.to_string()),
    }
}

/// Whether `id` may be an id: 1 to 255 of `A-Za-z0-9_-`.
pub fn valid_id(id: &str) -> bool {
    (1..=255).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requests_are_read_and_checked() {
        let body = br#"{"using":["urn:ietf:params:jmap:core"],"methodCalls":[["Core/echo",{"x":1},"c1"]]}"#;
        let request = parse(body, 16).unwrap();
        assert_eq!(request.method_calls[0], Invocation::new("Core/echo", json!({"x": 1}).as_object().unwrap().clone(), "c1"));
        assert_eq!(parse(b"{", 16).unwrap_err(), RequestError::NotJson);
        assert!(matches!(parse(br#"{"using":[]}"#, 16), Err(RequestError::NotRequest(_))));
        let unknown = br#"{"using":["urn:example:x"],"methodCalls":[]}"#;
        assert_eq!(parse(unknown, 16).unwrap_err(), RequestError::UnknownCapability("urn:example:x".into()));
        assert_eq!(parse(body, 0).unwrap_err(), RequestError::Limit("maxCallsInRequest"));
        let named = br#"{"using":["urn:ietf:params:jmap:core","urn:ietf:params:jmap:vacationresponse"],"methodCalls":[]}"#;
        assert!(parse(named, 16).is_ok(), "a registered capability, not offered, may be named");
        assert!(serde_json::from_str::<Invocation>(r#"["a",{},"c","d"]"#).is_err());
    }

    #[test]
    fn result_references_point_into_earlier_responses() {
        let earlier = vec![
            Invocation::new("Email/query", json!({"ids": ["a", "b"]}).as_object().unwrap().clone(), "q"),
            Invocation::new("Email/get", json!({"list": [{"threadId": "t1"}, {"threadId": "t2"}]}).as_object().unwrap().clone(), "g"),
            Invocation::new("Thread/get", json!({"list": [{"emailIds": ["a", "b"]}, {"emailIds": ["c"]}]}).as_object().unwrap().clone(), "t"),
        ];
        let args = json!({"#ids": {"resultOf": "q", "name": "Email/query", "path": "/ids"}}).as_object().unwrap().clone();
        assert_eq!(resolve(args, &earlier, Room::new(1000)).unwrap()["ids"], json!(["a", "b"]));
        let args = json!({"#ids": {"resultOf": "g", "name": "Email/get", "path": "/list/*/threadId"}}).as_object().unwrap().clone();
        assert_eq!(resolve(args, &earlier, Room::new(1000)).unwrap()["ids"], json!(["t1", "t2"]));
        // Arrays found through `*` are flattened.
        let args = json!({"#ids": {"resultOf": "t", "name": "Thread/get", "path": "/list/*/emailIds"}}).as_object().unwrap().clone();
        assert_eq!(resolve(args.clone(), &earlier, Room::new(1000)).unwrap()["ids"], json!(["a", "b", "c"]));
        assert_eq!(resolve(args, &earlier, Room::new(100)).unwrap_err().kind, "requestTooLarge");
        let args = json!({"#all": {"resultOf": "q", "name": "Email/query", "path": ""}}).as_object().unwrap().clone();
        assert_eq!(resolve(args, &earlier, Room::new(1000)).unwrap()["all"], json!({"ids": ["a", "b"]}));
        for bad in [
            json!({"#ids": {"resultOf": "q", "name": "Email/get", "path": "/ids"}}),
            json!({"#ids": {"resultOf": "x", "name": "Email/query", "path": "/ids"}}),
            json!({"#ids": {"resultOf": "q", "name": "Email/query", "path": "/nothing"}}),
            json!({"#ids": "q"}),
        ] {
            assert_eq!(resolve(bad.as_object().unwrap().clone(), &earlier, Room::new(1000)).unwrap_err().kind, "invalidResultReference", "{bad}");
        }
        let both = json!({"ids": [], "#ids": {"resultOf": "q", "name": "Email/query", "path": "/ids"}});
        assert_eq!(resolve(both.as_object().unwrap().clone(), &earlier, Room::new(1000)).unwrap_err().kind, "invalidArguments");
        assert_eq!(pointer(&json!({"a/b": {"~": 1}}), "/a~1b/~0", &mut Room::new(1000)), Ok(Some(json!(1))));
    }

    #[test]
    fn ids_and_creation_ids() {
        assert!(valid_id("M12") && valid_id("a-b_c") && !valid_id("") && !valid_id("a.b") && !valid_id(&"a".repeat(256)));
        let ids = HashMap::from([("k1".to_string(), "M7".to_string())]);
        assert_eq!(created("#k1", &ids).as_deref(), Some("M7"));
        assert_eq!(created("M3", &ids).as_deref(), Some("M3"));
        assert_eq!(created("#k2", &ids), None);
    }
}
