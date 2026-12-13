//! Socket helpers: length-prefixed frames for TCP.  (Peer frames are built
//! and authenticated in [`crate::core::frame`].)

use crate::core::msg::Wire;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

pub use crate::core::frame::MAX_FRAME;
pub const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);

pub fn write_frame(stream: &mut TcpStream, bytes: &[u8]) -> io::Result<()> {
    let len = u32::try_from(bytes.len()).map_err(|_| io::Error::other("frame too large"))?;
    stream.write_all(&len.to_be_bytes())?;
    stream.write_all(bytes)?;
    stream.flush()
}

pub fn read_frame(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf)?;
    Ok(buf)
}

pub fn read_wire(stream: &mut TcpStream) -> io::Result<Wire> {
    let bytes = read_frame(stream)?;
    Wire::decode(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}
