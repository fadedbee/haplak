//! The session resource (RFC 8620 §2): what a client is told first.

use super::request::{CORE, MAIL, QUOTA, SUBMISSION, VACATION, WEBSOCKET};
use serde_json::{Value, json};

/// The limits a server keeps to, and tells clients of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_size_upload: u64,
    /// The most uploads an account may have going on at once.
    pub max_concurrent_upload: u32,
    pub max_size_request: u64,
    /// The most requests an account may have going on at once, over HTTP and WebSockets.
    pub max_concurrent_requests: u32,
    pub max_calls_in_request: u32,
    pub max_objects_in_get: u32,
    pub max_objects_in_set: u32,
    /// The most results a query gives at once.
    pub max_query_results: u32,
    /// The longest mailbox name, in bytes.
    pub max_size_mailbox_name: u32,
    /// The most that an email's attachments may add up to, when one is made.
    pub max_size_attachments: u64,
    /// The most that one request's whole answer may take, counted as it is made. A call
    /// that would go past it answers `requestTooLarge`, and those before it are answered.
    pub max_response_bytes: u64,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            max_size_upload: 50 << 20,
            max_concurrent_upload: 4,
            max_size_request: 10 << 20,
            max_concurrent_requests: 4,
            max_calls_in_request: 32,
            max_objects_in_get: 500,
            max_objects_in_set: 500,
            max_query_results: 1000,
            max_size_mailbox_name: 200,
            max_size_attachments: 50 << 20,
            max_response_bytes: 32 << 20,
        }
    }
}

/// Who the session is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Who {
    pub username: String,
    pub account_id: String,
    /// What the account is called: its address, say.
    pub account_name: String,
}

/// The session object, for a server at `base` (`https://mail.example.com`, with no `/` at
/// its end).
pub fn session(base: &str, who: &Who, limits: &Limits, sort_options: &[&str]) -> Value {
    let account = &who.account_id;
    let state = state(who, limits);
    let ws = format!("{}/jmap/ws", base.replacen("https://", "wss://", 1).replacen("http://", "ws://", 1));
    json!({
        "capabilities": {
            CORE: {
                "maxSizeUpload": limits.max_size_upload,
                "maxConcurrentUpload": limits.max_concurrent_upload,
                "maxSizeRequest": limits.max_size_request,
                "maxConcurrentRequests": limits.max_concurrent_requests,
                "maxCallsInRequest": limits.max_calls_in_request,
                "maxObjectsInGet": limits.max_objects_in_get,
                "maxObjectsInSet": limits.max_objects_in_set,
                "collationAlgorithms": super::query::COLLATIONS,
            },
            MAIL: {},
            SUBMISSION: {},
            QUOTA: {},
            VACATION: {},
            WEBSOCKET: { "url": ws, "supportsPush": true },
        },
        "accounts": {
            account: {
                "name": who.account_name,
                "isPersonal": true,
                "isReadOnly": false,
                "accountCapabilities": {
                    MAIL: {
                        "maxMailboxesPerEmail": 1,
                        "maxMailboxDepth": null,
                        "maxSizeMailboxName": limits.max_size_mailbox_name,
                        "maxSizeAttachmentsPerEmail": limits.max_size_attachments,
                        "emailQuerySortOptions": sort_options,
                        "mayCreateTopLevelMailbox": true,
                    },
                    SUBMISSION: { "maxDelayedSend": 0, "submissionExtensions": {} },
                    QUOTA: {},
                    VACATION: {},
                },
            },
        },
        "primaryAccounts": { MAIL: account, SUBMISSION: account, QUOTA: account, VACATION: account },
        "username": who.username,
        "apiUrl": format!("{base}/jmap/"),
        "downloadUrl": format!("{base}/jmap/download/{{accountId}}/{{blobId}}/{{name}}?accept={{type}}"),
        "uploadUrl": format!("{base}/jmap/upload/{{accountId}}/"),
        "eventSourceUrl": format!("{base}/jmap/eventsource/?types={{types}}&closeafter={{closeafter}}&ping={{ping}}"),
        "state": state,
    })
}

/// The session's state: it changes only if what the session says (but its URLs) does.
pub fn state(who: &Who, limits: &Limits) -> String {
    // FNV-1a, of what the session says.
    let said = format!("{who:?}{limits:?}");
    let hash = said.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    format!("{:x}", hash & 0xffff_ffff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_says_where_everything_is() {
        let who = Who { username: "ann@example.test".into(), account_id: "A7".into(), account_name: "ann@example.test".into() };
        let s = session("https://mail.example.test", &who, &Limits::default(), &["receivedAt"]);
        assert_eq!(s["apiUrl"], "https://mail.example.test/jmap/");
        assert_eq!(s["uploadUrl"], "https://mail.example.test/jmap/upload/{accountId}/");
        assert_eq!(s["primaryAccounts"][MAIL], "A7");
        assert_eq!(s["capabilities"][WEBSOCKET]["url"], "wss://mail.example.test/jmap/ws");
        assert_eq!(s["accounts"]["A7"]["accountCapabilities"][MAIL]["maxMailboxesPerEmail"], 1);
        assert_eq!(s["state"], state(&who, &Limits::default()));
        assert_ne!(state(&who, &Limits::default()), state(&Who { account_id: "A8".into(), ..who }, &Limits::default()));
    }
}
