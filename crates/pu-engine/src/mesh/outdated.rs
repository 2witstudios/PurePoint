//! What a v0.17 computer or phone is told when it dials this one: update
//! PurePoint. It speaks `pu-peer/1`, `pu-hub/1` or `pu-device/1`, which this
//! version doesn't serve; left to the TLS alert, its person would read that
//! this computer can't be reached. Each gets the one answer it shows as a
//! version mismatch, and nothing else.

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};

/// The protocols of v0.17.
pub const PEER: &[u8] = b"pu-peer/1";
pub const HUB: &[u8] = b"pu-hub/1";
pub const DEVICE: &[u8] = b"pu-device/1";

/// How long the whole answer may take.
const DEADLINE: Duration = Duration::from_secs(5);

const PREFACE: &[u8] = b"PUMUX 1\n";
const OPEN: u8 = 1;
const OPEN_OK: u8 = 2;
const DATA: u8 = 4;
const EOF: u8 = 5;
/// The longest v0.17 frame, after its length.
const LONGEST: u32 = 5 + 64 * 1024;

/// Tell a computer: `hello` is this one's, whose versions its own don't
/// include, on the first channel it opens. It reports `PEER_VERSION`.
pub async fn refuse_computer<S>(tls: &mut S, hello: &impl serde::Serialize)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let answer = async {
        let mut line = serde_json::to_vec(hello).map_err(std::io::Error::other)?;
        line.push(b'\n');
        tls.write_all(PREFACE).await?;
        tls.flush().await?;
        let mut preface = [0u8; PREFACE.len()];
        tls.read_exact(&mut preface).await?;
        let channel = loop {
            let len = tls.read_u32().await?;
            if !(5..=LONGEST).contains(&len) {
                return Ok(());
            }
            let kind = tls.read_u8().await?;
            let channel = tls.read_u32().await?;
            if kind == OPEN {
                break channel;
            }
            let payload = &mut (&mut *tls).take(u64::from(len - 5));
            tokio::io::copy(payload, &mut tokio::io::sink()).await?;
        };
        let mut out = Vec::new();
        for (kind, payload) in [(OPEN_OK, &[][..]), (DATA, &line), (EOF, &[])] {
            out.extend_from_slice(&(5 + payload.len() as u32).to_be_bytes());
            out.push(kind);
            out.extend_from_slice(&channel.to_be_bytes());
            out.extend_from_slice(payload);
        }
        tls.write_all(&out).await?;
        finish(tls).await
    };
    let _ = tokio::time::timeout(DEADLINE, answer).await;
}

/// Tell a phone, which asks for a WebSocket: any answer that isn't HTTP
/// reads there as "Update PurePoint on both".
pub async fn refuse_device<S>(tls: &mut S)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let answer = async {
        let mut first = [0u8; 1024];
        let _ = tls.read(&mut first).await?;
        tls.write_all(b"Update PurePoint on this device to use this computer.\r\n\r\n")
            .await?;
        finish(tls).await
    };
    let _ = tokio::time::timeout(DEADLINE, answer).await;
}

/// End the sending side, then wait for the other to hang up: closing with
/// its bytes unread could lose the answer.
async fn finish<S: AsyncRead + AsyncWrite + Unpin>(tls: &mut S) -> std::io::Result<()> {
    tls.shutdown().await?;
    tokio::io::copy(tls, &mut tokio::io::sink()).await?;
    Ok(())
}
