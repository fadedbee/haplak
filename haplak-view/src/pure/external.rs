//! Uploads that go straight from the browser to somewhere else.

use serde_json::{Map, Value};

/// How the browser sends a file elsewhere: the name of the app's uploader (its JavaScript, on
/// `window.HaplakUploaders`) and what that needs to know (`entry.meta` there), such as a URL
/// signed for this one file.
#[derive(Debug, Clone, PartialEq)]
pub struct External {
    uploader: String,
    details: Map<String, Value>,
}

impl External {
    pub fn new(uploader: &str) -> Self {
        External { uploader: uploader.into(), details: Map::new() }
    }

    /// With one more detail for the uploader. The browser sees it.
    pub fn with(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.details.insert(name.into(), value.into());
        self
    }

    pub fn detail(&self, name: &str) -> Option<&Value> {
        self.details.get(name)
    }

    /// As the preflight's answer gives it.
    pub fn to_json(&self) -> Value {
        let mut m = self.details.clone();
        m.insert("uploader".into(), Value::String(self.uploader.clone()));
        Value::Object(m)
    }
}
