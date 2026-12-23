//! Frame codec for the multiplexed relay (`docs/product/machines.md`,
//! Multiplexed relay, MACH-013).
//!
//! A frame is a 4-byte big-endian length (of everything after it), a 1-byte
//! type, a 4-byte big-endian channel id and a payload. Decoding is strict:
//! a length outside `5..=16389`, an unknown type, a payload of the wrong size
//! for its type, or a channel id of the wrong kind is a protocol error.

use std::fmt;
use std::io;

use tokio::io::{AsyncRead, AsyncReadExt};

/// Largest `data` payload (16 KiB): what one channel can hold another up by.
pub const MAX_PAYLOAD: usize = 16 * 1024;
/// Smallest frame length: type plus channel id.
pub const MIN_LEN: u32 = 5;
/// Largest frame length: type, channel id and a full payload.
pub const MAX_LEN: u32 = MIN_LEN + MAX_PAYLOAD as u32;

pub const TYPE_OPEN: u8 = 1;
pub const TYPE_OPEN_OK: u8 = 2;
pub const TYPE_OPEN_FAIL: u8 = 3;
pub const TYPE_DATA: u8 = 4;
pub const TYPE_EOF: u8 = 5;
pub const TYPE_CLOSE: u8 = 6;
pub const TYPE_WINDOW: u8 = 7;
pub const TYPE_PING: u8 = 8;
pub const TYPE_PONG: u8 = 9;
pub const TYPE_BLOCKED: u8 = 10;
pub const TYPE_RECLAIM: u8 = 11;
pub const TYPE_RETURNED: u8 = 12;

/// `open_fail` reason: no daemon answered (the plain relay's exit 69).
pub const REASON_NO_DAEMON: u8 = 1;
/// `open_fail` reason: the session already holds its maximum of channels.
pub const REASON_TOO_MANY_CHANNELS: u8 = 2;
/// `open_fail` reason: anything else.
pub const REASON_OTHER: u8 = 3;

/// One decoded frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    /// Open a channel, with the credit its answers may use.
    Open {
        id: u32,
        credit: u32,
    },
    /// The channel is open, with the credit the client may use.
    OpenOk {
        id: u32,
        credit: u32,
    },
    OpenFail {
        id: u32,
        reason: u8,
        message: String,
    },
    Data {
        id: u32,
        bytes: Vec<u8>,
    },
    Eof {
        id: u32,
    },
    Close {
        id: u32,
    },
    Window {
        id: u32,
        credit: u32,
    },
    Ping {
        data: [u8; 8],
    },
    Pong {
        data: [u8; 8],
    },
    /// The sender has data for the channel and no credit left.
    Blocked {
        id: u32,
    },
    /// The receiver asks for up to `credit` unused bytes of credit back.
    Reclaim {
        id: u32,
        credit: u32,
    },
    /// The answer to `Reclaim`: how much credit the sender gave up.
    Returned {
        id: u32,
        credit: u32,
    },
}

/// Why a frame could not be read.
#[derive(Debug)]
pub enum FrameError {
    /// The stream failed, or ended inside a frame.
    Io(io::Error),
    /// The bytes are not a valid frame.
    Protocol(String),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::Io(e) => write!(f, "{e}"),
            FrameError::Protocol(m) => write!(f, "protocol error: {m}"),
        }
    }
}

impl std::error::Error for FrameError {}

fn protocol(message: impl Into<String>) -> FrameError {
    FrameError::Protocol(message.into())
}

impl Frame {
    /// The frame's type byte.
    pub fn kind(&self) -> u8 {
        match self {
            Frame::Open { .. } => TYPE_OPEN,
            Frame::OpenOk { .. } => TYPE_OPEN_OK,
            Frame::OpenFail { .. } => TYPE_OPEN_FAIL,
            Frame::Data { .. } => TYPE_DATA,
            Frame::Eof { .. } => TYPE_EOF,
            Frame::Close { .. } => TYPE_CLOSE,
            Frame::Window { .. } => TYPE_WINDOW,
            Frame::Ping { .. } => TYPE_PING,
            Frame::Pong { .. } => TYPE_PONG,
            Frame::Blocked { .. } => TYPE_BLOCKED,
            Frame::Reclaim { .. } => TYPE_RECLAIM,
            Frame::Returned { .. } => TYPE_RETURNED,
        }
    }

    /// The frame's channel id (0 for `ping` and `pong`).
    pub fn channel(&self) -> u32 {
        match self {
            Frame::Open { id, .. }
            | Frame::OpenOk { id, .. }
            | Frame::OpenFail { id, .. }
            | Frame::Data { id, .. }
            | Frame::Eof { id }
            | Frame::Close { id }
            | Frame::Window { id, .. }
            | Frame::Blocked { id }
            | Frame::Reclaim { id, .. }
            | Frame::Returned { id, .. } => *id,
            Frame::Ping { .. } | Frame::Pong { .. } => 0,
        }
    }

    /// Append the encoded frame to `out`. An `open_fail` message is cut at a
    /// character boundary to fit; `data` must hold 1 – 16 KiB.
    pub fn encode(&self, out: &mut Vec<u8>) {
        let start = out.len();
        out.extend_from_slice(&[0; 4]);
        out.push(self.kind());
        out.extend_from_slice(&self.channel().to_be_bytes());
        match self {
            Frame::OpenFail {
                reason, message, ..
            } => {
                out.push(*reason);
                let mut end = message.len().min(MAX_PAYLOAD - 1);
                while !message.is_char_boundary(end) {
                    end -= 1;
                }
                out.extend_from_slice(&message.as_bytes()[..end]);
            }
            Frame::Data { bytes, .. } => {
                debug_assert!(!bytes.is_empty() && bytes.len() <= MAX_PAYLOAD);
                out.extend_from_slice(bytes);
            }
            Frame::Open { credit, .. }
            | Frame::OpenOk { credit, .. }
            | Frame::Window { credit, .. }
            | Frame::Reclaim { credit, .. }
            | Frame::Returned { credit, .. } => out.extend_from_slice(&credit.to_be_bytes()),
            Frame::Ping { data } | Frame::Pong { data } => out.extend_from_slice(data),
            Frame::Eof { .. } | Frame::Close { .. } | Frame::Blocked { .. } => {}
        }
        let len = (out.len() - start - 4) as u32;
        out[start..start + 4].copy_from_slice(&len.to_be_bytes());
    }

    /// The encoded frame.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.encode(&mut out);
        out
    }

    /// Decode a frame body: everything after the length prefix.
    pub fn decode(body: &[u8]) -> Result<Frame, FrameError> {
        check_len(body.len() as u64)?;
        let id = u32::from_be_bytes([body[1], body[2], body[3], body[4]]);
        Self::from_parts(body[0], id, body[5..].to_vec())
    }

    fn from_parts(kind: u8, id: u32, payload: Vec<u8>) -> Result<Frame, FrameError> {
        let need_channel = || {
            if id == 0 {
                Err(protocol(format!("frame type {kind} on channel 0")))
            } else {
                Ok(())
            }
        };
        let need_empty = || {
            if payload.is_empty() {
                Ok(())
            } else {
                Err(protocol(format!(
                    "frame type {kind} carries {} payload bytes, expected none",
                    payload.len()
                )))
            }
        };
        let eight = || -> Result<[u8; 8], FrameError> {
            if id != 0 {
                return Err(protocol(format!("frame type {kind} on channel {id}")));
            }
            payload.as_slice().try_into().map_err(|_| {
                protocol(format!(
                    "frame type {kind} carries {} payload bytes, expected 8",
                    payload.len()
                ))
            })
        };
        match kind {
            TYPE_EOF | TYPE_CLOSE | TYPE_BLOCKED => {
                need_channel()?;
                need_empty()?;
                Ok(match kind {
                    TYPE_EOF => Frame::Eof { id },
                    TYPE_CLOSE => Frame::Close { id },
                    _ => Frame::Blocked { id },
                })
            }
            TYPE_OPEN_FAIL => {
                need_channel()?;
                let Some((&reason, message)) = payload.split_first() else {
                    return Err(protocol("open_fail without a reason"));
                };
                Ok(Frame::OpenFail {
                    id,
                    reason,
                    message: String::from_utf8_lossy(message).into_owned(),
                })
            }
            TYPE_DATA => {
                need_channel()?;
                if payload.is_empty() {
                    return Err(protocol("empty data frame"));
                }
                Ok(Frame::Data { id, bytes: payload })
            }
            TYPE_OPEN | TYPE_OPEN_OK | TYPE_WINDOW | TYPE_RECLAIM | TYPE_RETURNED => {
                need_channel()?;
                let credit: [u8; 4] = payload.as_slice().try_into().map_err(|_| {
                    protocol(format!(
                        "frame type {kind} carries {} payload bytes, expected 4",
                        payload.len()
                    ))
                })?;
                let credit = u32::from_be_bytes(credit);
                Ok(match kind {
                    TYPE_OPEN => Frame::Open { id, credit },
                    TYPE_OPEN_OK => Frame::OpenOk { id, credit },
                    TYPE_WINDOW => Frame::Window { id, credit },
                    TYPE_RECLAIM => Frame::Reclaim { id, credit },
                    _ => Frame::Returned { id, credit },
                })
            }
            TYPE_PING => Ok(Frame::Ping { data: eight()? }),
            TYPE_PONG => Ok(Frame::Pong { data: eight()? }),
            other => Err(protocol(format!("unknown frame type {other}"))),
        }
    }
}

fn check_len(len: u64) -> Result<(), FrameError> {
    if len < u64::from(MIN_LEN) || len > u64::from(MAX_LEN) {
        return Err(protocol(format!(
            "frame length {len} outside {MIN_LEN}..={MAX_LEN}"
        )));
    }
    Ok(())
}

/// Read one frame. `Ok(None)` is a clean end of stream at a frame boundary;
/// a stream ending inside a frame is an `UnexpectedEof` io error. The length
/// is checked before the body is read, so a bad length never allocates.
pub async fn read_frame<R: AsyncRead + Unpin>(read: &mut R) -> Result<Option<Frame>, FrameError> {
    let mut len = [0u8; 4];
    let first = read.read(&mut len).await.map_err(FrameError::Io)?;
    if first == 0 {
        return Ok(None);
    }
    read.read_exact(&mut len[first..])
        .await
        .map_err(FrameError::Io)?;
    let len = u32::from_be_bytes(len);
    check_len(u64::from(len))?;
    let kind = read.read_u8().await.map_err(FrameError::Io)?;
    let id = read.read_u32().await.map_err(FrameError::Io)?;
    // The payload is read into the vector the frame keeps.
    let size = (len - MIN_LEN) as usize;
    let mut payload = Vec::with_capacity(size);
    let mut rest = read.take(size as u64);
    while payload.len() < size {
        if rest.read_buf(&mut payload).await.map_err(FrameError::Io)? == 0 {
            return Err(FrameError::Io(io::ErrorKind::UnexpectedEof.into()));
        }
    }
    Frame::from_parts(kind, id, payload).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_types() -> Vec<Frame> {
        vec![
            Frame::Open {
                id: 1,
                credit: 8 * 1024,
            },
            Frame::OpenOk {
                id: 2,
                credit: 8 * 1024,
            },
            Frame::OpenFail {
                id: 3,
                reason: REASON_NO_DAEMON,
                message: "no daemon at /x — é".into(),
            },
            Frame::Data {
                id: u32::MAX,
                bytes: vec![7; MAX_PAYLOAD],
            },
            Frame::Data {
                id: 4,
                bytes: vec![0],
            },
            Frame::Eof { id: 5 },
            Frame::Close { id: 6 },
            Frame::Window {
                id: 7,
                credit: 256 * 1024,
            },
            Frame::Ping {
                data: [1, 2, 3, 4, 5, 6, 7, 8],
            },
            Frame::Pong { data: [9; 8] },
            Frame::Blocked { id: 8 },
            Frame::Reclaim {
                id: 9,
                credit: 1024,
            },
            Frame::Returned { id: 9, credit: 512 },
        ]
    }

    fn with_len(body: &[u8]) -> Vec<u8> {
        let mut out = (body.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(body);
        out
    }

    async fn read_one(bytes: &[u8]) -> Result<Option<Frame>, FrameError> {
        let mut r = bytes;
        read_frame(&mut r).await
    }

    #[tokio::test]
    async fn given_every_frame_type_should_round_trip() {
        for frame in all_types() {
            // given
            let bytes = frame.to_bytes();

            // when
            let decoded = read_one(&bytes).await.unwrap();

            // then
            assert_eq!(decoded, Some(frame));
        }
    }

    #[tokio::test]
    async fn given_frames_back_to_back_should_read_each_then_clean_eof() {
        // given
        let mut bytes = Vec::new();
        for frame in all_types() {
            frame.encode(&mut bytes);
        }
        let mut r = &bytes[..];

        // when
        let mut decoded = Vec::new();
        while let Some(frame) = read_frame(&mut r).await.unwrap() {
            decoded.push(frame);
        }

        // then
        assert_eq!(decoded, all_types());
    }

    /// docs/reference/fixtures/mux/frames.txt, also read by the Swift client's tests.
    #[tokio::test]
    async fn given_the_shared_frames_should_decode_and_encode_them_alike() {
        // given
        let shared = include_str!("../../../../docs/reference/fixtures/mux/frames.txt");
        let mut decoded = Vec::new();

        for line in shared.lines().filter(|line| !line.starts_with('#')) {
            let (sample, name) = line.split_once(" # ").unwrap();
            let (kind, hex) = sample.split_once(' ').unwrap();
            let bytes: Vec<u8> = (0..hex.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
                .collect();

            // when
            let result = read_one(&bytes).await;

            // then
            if kind == "bad" {
                assert!(
                    matches!(result, Err(FrameError::Protocol(_))),
                    "{name}: {result:?}"
                );
                continue;
            }
            let frame = result.unwrap().unwrap();
            assert_eq!(frame.to_bytes(), bytes, "{name}");
            decoded.push(frame);
        }
        let mut expected = all_types();
        expected[3] = Frame::Data {
            id: u32::MAX,
            bytes: vec![7; 8],
        };
        assert_eq!(decoded, expected);
    }

    #[test]
    fn given_frame_should_encode_big_endian_header() {
        // given
        let frame = Frame::Window {
            id: 0x0102_0304,
            credit: 0x0A0B_0C0D,
        };

        // when
        let bytes = frame.to_bytes();

        // then
        assert_eq!(
            bytes,
            vec![0, 0, 0, 9, 7, 1, 2, 3, 4, 0x0A, 0x0B, 0x0C, 0x0D]
        );
    }

    #[tokio::test]
    async fn given_length_below_five_should_be_a_protocol_error() {
        for len in 0u32..5 {
            // given
            let mut bytes = len.to_be_bytes().to_vec();
            bytes.extend_from_slice(&[TYPE_OPEN, 0, 0, 0, 1]);

            // when
            let result = read_one(&bytes).await;

            // then
            assert!(
                matches!(result, Err(FrameError::Protocol(_))),
                "len {len}: {result:?}"
            );
        }
    }

    #[tokio::test]
    async fn given_length_above_16389_should_be_rejected_before_reading_body() {
        // given: only the length, no body at all
        let bytes = (MAX_LEN + 1).to_be_bytes();

        // when
        let result = read_one(&bytes).await;

        // then
        assert!(matches!(result, Err(FrameError::Protocol(_))), "{result:?}");
        assert!(matches!(
            read_one(&u32::MAX.to_be_bytes()).await,
            Err(FrameError::Protocol(_))
        ));
    }

    #[tokio::test]
    async fn given_length_exactly_16389_should_decode() {
        // given
        let mut body = vec![TYPE_DATA, 0, 0, 0, 1];
        body.extend(std::iter::repeat_n(5u8, MAX_PAYLOAD));

        // when
        let result = read_one(&with_len(&body)).await;

        // then
        assert!(
            matches!(result, Ok(Some(Frame::Data { id: 1, ref bytes })) if bytes.len() == MAX_PAYLOAD)
        );
    }

    #[tokio::test]
    async fn given_unknown_type_should_be_a_protocol_error() {
        for kind in [0u8, 13, 255] {
            // given
            let bytes = with_len(&[kind, 0, 0, 0, 1]);

            // when
            let result = read_one(&bytes).await;

            // then
            assert!(
                matches!(result, Err(FrameError::Protocol(_))),
                "type {kind}: {result:?}"
            );
        }
    }

    #[test]
    fn given_wrong_payload_or_channel_should_be_a_protocol_error() {
        // given
        let bad: Vec<Vec<u8>> = vec![
            vec![TYPE_OPEN, 0, 0, 0, 0, 0, 0, 0, 1], // open on channel 0
            vec![TYPE_OPEN, 0, 0, 0, 1],             // open without credit
            vec![TYPE_BLOCKED, 0, 0, 0, 1, 9],       // blocked with payload
            vec![TYPE_CLOSE, 0, 0, 0, 1, 9],         // close with payload
            vec![TYPE_DATA, 0, 0, 0, 1],             // empty data
            vec![TYPE_DATA, 0, 0, 0, 0, 1],          // data on channel 0
            vec![TYPE_OPEN_FAIL, 0, 0, 0, 1],        // open_fail without reason
            vec![TYPE_WINDOW, 0, 0, 0, 1, 0, 0, 1],  // short window
            vec![TYPE_PING, 0, 0, 0, 0, 1, 2, 3],    // short ping
            vec![TYPE_PONG, 0, 0, 0, 1, 1, 2, 3, 4, 5, 6, 7, 8], // pong on a channel
        ];

        for body in bad {
            // when
            let result = Frame::decode(&body);

            // then
            assert!(
                matches!(result, Err(FrameError::Protocol(_))),
                "{body:?}: {result:?}"
            );
        }
    }

    #[tokio::test]
    async fn given_stream_ending_inside_a_frame_should_be_unexpected_eof() {
        // given
        let bytes = Frame::Data {
            id: 1,
            bytes: vec![1; 100],
        }
        .to_bytes();

        for cut in [2, 4, 7, 50] {
            // when
            let result = read_one(&bytes[..cut]).await;

            // then
            assert!(
                matches!(&result, Err(FrameError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof),
                "cut {cut}: {result:?}"
            );
        }
    }

    #[test]
    fn given_oversized_open_fail_message_should_truncate_to_fit() {
        // given
        let frame = Frame::OpenFail {
            id: 1,
            reason: REASON_OTHER,
            message: "é".repeat(MAX_PAYLOAD),
        };

        // when
        let bytes = frame.to_bytes();

        // then
        let len = u32::from_be_bytes(bytes[..4].try_into().unwrap());
        assert!(len <= MAX_LEN);
        assert!(matches!(
            Frame::decode(&bytes[4..]),
            Ok(Frame::OpenFail { message, .. }) if message.chars().all(|c| c == 'é')
        ));
    }
}
