//! Phoenix Channel messages (the V2 JSON serializer the Phoenix JS client
//! uses): `[join_ref, ref, topic, event, payload]`.

use serde_json::{Value, json};

/// The protocol version the client asks for, as `?vsn=` on the socket URL.
pub const SERIALIZER_VSN: &str = "2.0.0";

#[derive(Debug, Clone, PartialEq)]
pub struct ChanMsg {
    pub join_ref: Option<String>,
    pub msg_ref: Option<String>,
    pub topic: String,
    pub event: String,
    pub payload: Value,
}

impl ChanMsg {
    pub fn parse(raw: &str) -> Option<Self> {
        let arr: Vec<Value> = serde_json::from_str(raw).ok()?;
        let [join_ref, msg_ref, topic, event, payload] = <[Value; 5]>::try_from(arr).ok()?;
        Some(ChanMsg {
            join_ref: join_ref.as_str().map(String::from),
            msg_ref: msg_ref.as_str().map(String::from),
            topic: topic.as_str()?.to_string(),
            event: event.as_str()?.to_string(),
            payload,
        })
    }

    pub fn encode(&self) -> String {
        json!([self.join_ref, self.msg_ref, self.topic, self.event, self.payload]).to_string()
    }

    /// Whether it's the client's heartbeat (its `ping`, too): answered as it arrives, beside
    /// whatever else the socket is doing.
    pub fn is_heartbeat(&self) -> bool {
        self.topic == "phoenix" && self.event == "heartbeat"
    }

    /// The `phx_reply` to this message.
    pub fn reply(&self, ok: bool, response: Value) -> String {
        let status = if ok { "ok" } else { "error" };
        ChanMsg {
            join_ref: self.join_ref.clone(),
            msg_ref: self.msg_ref.clone(),
            topic: self.topic.clone(),
            event: "phx_reply".into(),
            payload: json!({"status": status, "response": response}),
        }
        .encode()
    }

    /// A message the server sends unasked (a `diff`, say) to the channel
    /// joined as `join_ref`.
    pub fn push(join_ref: Option<&str>, topic: &str, event: &str, payload: Value) -> String {
        ChanMsg { join_ref: join_ref.map(String::from), msg_ref: None, topic: topic.into(), event: event.into(), payload }.encode()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip_and_replies_keep_the_refs() {
        let m = ChanMsg::parse(r#"["4","5","lv:phx-1","event",{"event":"inc"}]"#).unwrap();
        assert_eq!((m.join_ref.as_deref(), m.msg_ref.as_deref(), m.topic.as_str(), m.event.as_str()), (Some("4"), Some("5"), "lv:phx-1", "event"));
        assert_eq!(ChanMsg::parse(&m.encode()), Some(m.clone()));
        assert_eq!(m.reply(true, json!({"diff": {"0": "1"}})), r#"["4","5","lv:phx-1","phx_reply",{"response":{"diff":{"0":"1"}},"status":"ok"}]"#);
        assert_eq!(ChanMsg::push(Some("4"), "lv:phx-1", "diff", json!({})), r#"["4",null,"lv:phx-1","diff",{}]"#);
        assert_eq!(ChanMsg::parse(r#"[null,"1","phoenix","heartbeat",{}]"#).unwrap().join_ref, None);
        assert_eq!(ChanMsg::parse("[1,2,3]"), None);
        assert_eq!(ChanMsg::parse("not json"), None);
    }
}
