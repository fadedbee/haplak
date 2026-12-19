//! What can go wrong: with a whole request (RFC 8620 §3.6.1, as problem details), with one
//! method call (§3.6.2), and with one object of a `/set` (§5.3).

use serde_json::{Map, Value, json};

/// A request refused as a whole, before any method is called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestError {
    UnknownCapability(String),
    NotJson,
    NotRequest(String),
    /// A limit of the session's, by its name (`maxCallsInRequest`, say).
    Limit(&'static str),
}

impl RequestError {
    /// The HTTP status, and the problem details (RFC 7807).
    pub fn problem(&self) -> (u16, Value) {
        let (kind, detail) = match self {
            RequestError::UnknownCapability(c) => ("unknownCapability", format!("The capability {c} isn't offered here")),
            RequestError::NotJson => ("notJSON", "That isn't JSON (in UTF-8, as an I-JSON object)".to_string()),
            RequestError::NotRequest(why) => ("notRequest", format!("That isn't a JMAP request: {why}")),
            RequestError::Limit(limit) => ("limit", format!("That is over the limit {limit}")),
        };
        let mut problem = json!({ "type": format!("urn:ietf:params:jmap:error:{kind}"), "status": 400, "detail": detail });
        if let RequestError::Limit(limit) = self {
            problem["limit"] = json!(limit);
        }
        (400, problem)
    }
}

/// A method call that failed: its response is `["error", {...}, callId]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MethodError {
    pub kind: &'static str,
    pub description: Option<String>,
}

impl MethodError {
    fn new(kind: &'static str, description: Option<String>) -> MethodError {
        MethodError { kind, description }
    }

    pub fn invalid_arguments(why: impl Into<String>) -> MethodError {
        MethodError::new("invalidArguments", Some(why.into()))
    }

    pub fn invalid_result_reference(why: impl Into<String>) -> MethodError {
        MethodError::new("invalidResultReference", Some(why.into()))
    }

    pub fn unknown_method() -> MethodError {
        MethodError::new("unknownMethod", None)
    }

    pub fn account_not_found() -> MethodError {
        MethodError::new("accountNotFound", None)
    }

    pub fn server_fail(why: impl Into<String>) -> MethodError {
        MethodError::new("serverFail", Some(why.into()))
    }

    pub fn server_unavailable() -> MethodError {
        MethodError::new("serverUnavailable", None)
    }

    pub fn cannot_calculate_changes() -> MethodError {
        MethodError::new("cannotCalculateChanges", None)
    }

    pub fn anchor_not_found() -> MethodError {
        MethodError::new("anchorNotFound", None)
    }

    pub fn unsupported_filter(why: impl Into<String>) -> MethodError {
        MethodError::new("unsupportedFilter", Some(why.into()))
    }

    pub fn unsupported_sort(why: impl Into<String>) -> MethodError {
        MethodError::new("unsupportedSort", Some(why.into()))
    }

    pub fn request_too_large() -> MethodError {
        MethodError::new("requestTooLarge", None)
    }

    pub fn state_mismatch() -> MethodError {
        MethodError::new("stateMismatch", None)
    }

    pub fn forbidden(why: impl Into<String>) -> MethodError {
        MethodError::new("forbidden", Some(why.into()))
    }

    pub fn to_json(&self) -> Value {
        let mut error = Map::new();
        error.insert("type".into(), json!(self.kind));
        if let Some(d) = &self.description {
            error.insert("description".into(), json!(d));
        }
        Value::Object(error)
    }
}

/// One object of a `/set` (or `/import`, or `/copy`) that couldn't be created, updated or
/// destroyed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetError {
    pub kind: &'static str,
    pub description: Option<String>,
    /// The properties at fault, for `invalidProperties`.
    pub properties: Vec<String>,
    /// The blobs not found, for `blobNotFound`.
    pub not_found: Vec<String>,
}

impl SetError {
    pub fn new(kind: &'static str, description: impl Into<String>) -> SetError {
        SetError { kind, description: Some(description.into()), properties: Vec::new(), not_found: Vec::new() }
    }

    pub fn not_found() -> SetError {
        SetError { kind: "notFound", description: None, properties: Vec::new(), not_found: Vec::new() }
    }

    pub fn invalid_properties(properties: &[&str], why: impl Into<String>) -> SetError {
        SetError { properties: properties.iter().map(|p| p.to_string()).collect(), ..SetError::new("invalidProperties", why) }
    }

    pub fn invalid_patch(why: impl Into<String>) -> SetError {
        SetError::new("invalidPatch", why)
    }

    pub fn forbidden(why: impl Into<String>) -> SetError {
        SetError::new("forbidden", why)
    }

    pub fn blob_not_found(ids: Vec<String>) -> SetError {
        SetError { not_found: ids, ..SetError::new("blobNotFound", "Those blobs aren't here, or no longer") }
    }

    pub fn to_json(&self) -> Value {
        let mut error = Map::new();
        error.insert("type".into(), json!(self.kind));
        if let Some(d) = &self.description {
            error.insert("description".into(), json!(d));
        }
        if !self.properties.is_empty() {
            error.insert("properties".into(), json!(self.properties));
        }
        if !self.not_found.is_empty() {
            error.insert("notFound".into(), json!(self.not_found));
        }
        Value::Object(error)
    }
}
