//! The hub's ClientHello reader (C34, Rev 2.7 ruling 10).
//!
//! The hub routes a spliced session by the server name in the client's
//! first TLS message, and reads nothing else of the session. This module
//! holds no TLS configuration and never answers on TLS (ruling 9):
//!
//! - TCP segments are accumulated until exactly one TLS record is complete:
//!   at most [`MAX_RECORD`] bytes of payload, within the caller's deadline.
//! - That record must be a handshake record holding exactly one complete
//!   ClientHello. A ClientHello spread over more than one record, a record
//!   holding anything after it, or any malformed field is refused.
//! - Only the `server_name` and `application_layer_protocol_negotiation`
//!   extensions are read. A repeated extension is refused (RFC 8446 §4.2).
//!
//! The parser is pure and bounded by the record, and it is fuzzed
//! (`hello_tests.rs`) from real rustls and OpenSSL hellos.

use std::time::Duration;

use tokio::io::AsyncReadExt;

/// TLS record payload limit (RFC 8446 §5.1: 2^14) and so the hub's limit
/// on what it buffers before routing (C34: 16 KiB).
pub const MAX_RECORD: usize = 16 * 1024;
/// The record header.
const HEADER: usize = 5;
const HANDSHAKE: u8 = 22;
const CLIENT_HELLO: u8 = 1;
const EXT_SERVER_NAME: u16 = 0;
const EXT_ALPN: u16 = 16;
const HOST_NAME: u8 = 0;

/// What the hub may read of a ClientHello.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientHello {
    /// The `host_name` of `server_name`, lowercase ASCII.
    pub server_name: Option<String>,
    /// The offered ALPN protocols, in order.
    pub alpn: Vec<Vec<u8>>,
}

/// Why a hello is refused; the connection is then closed with nothing sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Not a handshake record, or a record over the limit.
    NotHandshake,
    /// The handshake isn't exactly one ClientHello filling the record.
    NotOneClientHello,
    /// A length or field that doesn't hold together.
    Malformed,
    /// The same extension twice.
    DuplicateExtension,
    /// The deadline passed first.
    Timeout,
    /// The connection closed or failed first.
    Closed,
}

/// The state of a buffer that may hold a ClientHello record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    /// More bytes are needed.
    Incomplete,
    /// One complete record, `len` bytes including its header, is a hello.
    Complete { hello: ClientHello, len: usize },
}

/// Read `buf` as the start of a connection.
pub fn parse(buf: &[u8]) -> Result<Progress, Refused> {
    if let Some(&kind) = buf.first()
        && kind != HANDSHAKE
    {
        return Err(Refused::NotHandshake);
    }
    // Legacy record version 0x03xx (RFC 8446 §5.1), refused as soon as its
    // first byte is in.
    if let Some(&major) = buf.get(1)
        && major != 3
    {
        return Err(Refused::NotHandshake);
    }
    if buf.len() < HEADER {
        return Ok(Progress::Incomplete);
    }
    let len = usize::from(u16::from_be_bytes([buf[3], buf[4]]));
    if len == 0 || len > MAX_RECORD {
        return Err(Refused::NotHandshake);
    }
    let Some(record) = buf.get(HEADER..HEADER + len) else {
        return Ok(Progress::Incomplete);
    };
    let hello = client_hello(record)?;
    Ok(Progress::Complete {
        hello,
        len: HEADER + len,
    })
}

/// A cursor over a byte slice that refuses on any overrun.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Refused> {
        if self.0.len() < n {
            return Err(Refused::Malformed);
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }
    fn u8(&mut self) -> Result<u8, Refused> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, Refused> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }
    fn u24(&mut self) -> Result<usize, Refused> {
        let b = self.take(3)?;
        Ok(usize::from(b[0]) << 16 | usize::from(b[1]) << 8 | usize::from(b[2]))
    }
    /// A sub-reader over a `u8`- or `u16`-length-prefixed vector.
    fn vec8(&mut self) -> Result<Reader<'a>, Refused> {
        let n = usize::from(self.u8()?);
        Ok(Reader(self.take(n)?))
    }
    fn vec16(&mut self) -> Result<Reader<'a>, Refused> {
        let n = usize::from(self.u16()?);
        Ok(Reader(self.take(n)?))
    }
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

fn client_hello(record: &[u8]) -> Result<ClientHello, Refused> {
    let mut r = Reader(record);
    if r.u8()? != CLIENT_HELLO {
        return Err(Refused::NotOneClientHello);
    }
    // Exactly one ClientHello, filling the record: no fragment, nothing
    // after it.
    let body_len = r.u24()?;
    if body_len != r.0.len() {
        return Err(Refused::NotOneClientHello);
    }
    let mut body = r;
    let version = body.u16()?;
    if version >> 8 != 3 {
        return Err(Refused::Malformed);
    }
    body.take(32)?; // random
    let session = body.vec8()?;
    if session.0.len() > 32 {
        return Err(Refused::Malformed);
    }
    let suites = body.vec16()?;
    if suites.0.is_empty() || suites.0.len() % 2 != 0 {
        return Err(Refused::Malformed);
    }
    if body.vec8()?.is_empty() {
        return Err(Refused::Malformed); // compression methods
    }
    // TLS 1.3 needs extensions (supported_versions at least).
    let mut extensions = body.vec16()?;
    if !body.is_empty() {
        return Err(Refused::Malformed);
    }
    let mut seen = Vec::new();
    let mut hello = ClientHello {
        server_name: None,
        alpn: Vec::new(),
    };
    while !extensions.is_empty() {
        let kind = extensions.u16()?;
        let mut data = extensions.vec16()?;
        if seen.contains(&kind) {
            return Err(Refused::DuplicateExtension);
        }
        seen.push(kind);
        match kind {
            EXT_SERVER_NAME => hello.server_name = Some(server_name(&mut data)?),
            EXT_ALPN => hello.alpn = alpn(&mut data)?,
            _ => {}
        }
    }
    Ok(hello)
}

fn server_name(data: &mut Reader<'_>) -> Result<String, Refused> {
    let mut list = data.vec16()?;
    if !data.is_empty() {
        return Err(Refused::Malformed);
    }
    let mut host = None;
    while !list.is_empty() {
        let kind = list.u8()?;
        let name = list.vec16()?.0;
        if kind != HOST_NAME {
            continue;
        }
        // One host_name only (RFC 6066 §3).
        if host.is_some() || name.is_empty() || name.len() > 255 {
            return Err(Refused::Malformed);
        }
        let valid = name
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'));
        if !valid {
            return Err(Refused::Malformed);
        }
        host = Some(String::from_utf8_lossy(name).to_ascii_lowercase());
    }
    host.ok_or(Refused::Malformed)
}

fn alpn(data: &mut Reader<'_>) -> Result<Vec<Vec<u8>>, Refused> {
    let mut list = data.vec16()?;
    if !data.is_empty() || list.is_empty() {
        return Err(Refused::Malformed);
    }
    let mut protocols = Vec::new();
    while !list.is_empty() {
        let protocol = list.vec8()?.0;
        if protocol.is_empty() {
            return Err(Refused::Malformed);
        }
        protocols.push(protocol.to_vec());
    }
    Ok(protocols)
}

/// Read from `stream` until it holds one complete ClientHello record,
/// within `deadline`. Returns the hello and every byte read, for the hub
/// to hand on unchanged: the record and anything the client already sent
/// after it.
pub async fn read<S: tokio::io::AsyncRead + Unpin>(
    stream: &mut S,
    deadline: Duration,
) -> Result<(ClientHello, Vec<u8>), Refused> {
    let read = async {
        let mut buf = Vec::with_capacity(512);
        let mut chunk = [0u8; 4096];
        loop {
            if let Progress::Complete { hello, .. } = parse(&buf)? {
                return Ok((hello, buf));
            }
            // Never more than one record plus what came with it.
            if buf.len() > HEADER + MAX_RECORD {
                return Err(Refused::NotHandshake);
            }
            let n = stream.read(&mut chunk).await.map_err(|_| Refused::Closed)?;
            if n == 0 {
                return Err(Refused::Closed);
            }
            buf.extend_from_slice(&chunk[..n]);
        }
    };
    tokio::time::timeout(deadline, read)
        .await
        .unwrap_or(Err(Refused::Timeout))
}

#[cfg(test)]
#[path = "hello_tests.rs"]
mod tests;
