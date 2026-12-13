//! Client for appending a string to a running cluster.

use crate::core::msg::Wire;
use crate::core::types::{CmdId, Slot};
use crate::net::{read_wire, write_frame, CONNECT_TIMEOUT};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// Submits `text` to the node at `addr` and waits up to `timeout` for it to
/// be committed.  With a `key`, a retry after a timeout is safe: a command
/// whose key was already committed is answered with the original slot.
pub fn submit(addr: SocketAddr, text: &str, key: Option<&str>, timeout: Duration) -> Result<(Slot, CmdId), String> {
    let mut s = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(|e| format!("connect {addr}: {e}"))?;
    s.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    s.set_write_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    let submit = Wire::Submit { text: text.to_string(), key: key.map(String::from) };
    write_frame(&mut s, &submit.encode()).map_err(|e| format!("send: {e}"))?;
    match read_wire(&mut s) {
        Ok(Wire::Committed { slot, id }) => Ok((slot, id)),
        Ok(Wire::Error { reason }) => Err(reason),
        Ok(other) => Err(format!("unexpected reply {other:?}")),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
            Err(format!("timed out after {} ms (it may still be committed later)", timeout.as_millis()))
        }
        Err(e) => Err(format!("receive: {e}")),
    }
}
