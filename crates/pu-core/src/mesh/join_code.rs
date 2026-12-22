//! The code a machine joins a mesh with (V8): one line of text a person
//! copies from a machine in the mesh to the new one, `pu mesh join <code>`.
//!
//! - It is opaque: only daemons read it, and the apps pass it through.
//! - `pu-` and unpadded base64url of: the version (1 byte), SHA-256 of the
//!   mesh root's DER (32), the token (32), the expiry (Unix seconds, 4
//!   bytes, big-endian), the inviting machine's member ID (18 characters),
//!   its addresses and the hub's (`host:port`, `,` between them and `;`
//!   between the two lists), and the first 4 bytes of SHA-256 over all of
//!   that, so a cut-off paste is told apart from an old code.
//! - It holds no key and no grant. It pins the mesh root and the machine
//!   that answers; that machine still checks the token, once, and an admin
//!   still approves the join.

use base64::Engine as _;
use sha2::Digest as _;

use super::invite::{TOKEN_BYTES, is_host_port, is_id};

/// The code format this build reads and writes.
pub const VERSION: u8 = 1;
/// How long a code lives (V8: 15 minutes, since PurePoint may still have to
/// be installed on the new machine).
pub const TTL_SECONDS: i64 = 15 * 60;
/// What every code starts with.
pub const PREFIX: &str = "pu-";
/// The most addresses of each kind a code carries.
pub const MAX_ADDRESSES: usize = 8;

const CHECKSUM_LEN: usize = 4;
const MEMBER_ID_LEN: usize = 18;
/// Version, root, token, expiry and member ID.
const FIXED_LEN: usize = 1 + 32 + TOKEN_BYTES + 4 + MEMBER_ID_LEN;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinCode {
    /// SHA-256 of the mesh root certificate's DER.
    pub root_sha256: [u8; 32],
    /// The single-use token, as [`super::invite::new_token`] makes it.
    pub token: String,
    pub expires_at: i64,
    /// The member ID of the machine that made the code (`m-…`).
    pub computer: String,
    /// That machine's own addresses, each passing the LANP rule.
    pub endpoints: Vec<String>,
    /// The hub's signed addresses, which may be public.
    pub hub: Vec<String>,
}

/// Why a code is refused before anything is dialled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeRefusal {
    /// Not a join code at all.
    NotACode,
    /// Characters are missing or changed.
    Incomplete,
    /// A version this build doesn't read.
    Version,
    /// Past its expiry.
    Expired,
    /// It expires further ahead than a code lives: this machine's clock is
    /// behind.
    Clock,
}

impl std::fmt::Display for CodeRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotACode => {
                "that is not a join code: run `pu mesh invite` on a machine in the mesh to get one"
            }
            Self::Incomplete => "the code is incomplete: copy the whole line again",
            Self::Version => "the code is from a newer PurePoint: update this machine",
            Self::Expired => {
                "the code has expired: make a new one (if it is new, check this machine's clock)"
            }
            Self::Clock => "this machine's clock is behind: set it, then try again",
        })
    }
}

impl std::error::Error for CodeRefusal {}

fn base64url() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
}

fn checksum(bytes: &[u8]) -> [u8; CHECKSUM_LEN] {
    let mut sum = [0u8; CHECKSUM_LEN];
    sum.copy_from_slice(&sha2::Sha256::digest(bytes)[..CHECKSUM_LEN]);
    sum
}

impl JoinCode {
    /// The code's text, or `None` when a field has no encoding (a token
    /// that isn't 32 bytes, a malformed ID or address, no address at all).
    pub fn encode(&self) -> Option<String> {
        let token = base64url()
            .decode(&self.token)
            .ok()
            .filter(|token| token.len() == TOKEN_BYTES)?;
        if !is_id(&self.computer, "m-") || !self.addresses_ok() {
            return None;
        }
        let mut bytes = vec![VERSION];
        bytes.extend_from_slice(&self.root_sha256);
        bytes.extend_from_slice(&token);
        bytes.extend_from_slice(&u32::try_from(self.expires_at).ok()?.to_be_bytes());
        bytes.extend_from_slice(self.computer.as_bytes());
        bytes.extend_from_slice(self.endpoints.join(",").as_bytes());
        bytes.push(b';');
        bytes.extend_from_slice(self.hub.join(",").as_bytes());
        let sum = checksum(&bytes);
        bytes.extend_from_slice(&sum);
        Some(format!("{PREFIX}{}", base64url().encode(bytes)))
    }

    /// Read a pasted code at `now`. A code broken over lines, or pasted with
    /// its whole `pu mesh join` command, reads the same.
    pub fn parse(text: &str, now: i64) -> Result<Self, CodeRefusal> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let words = words
            .strip_prefix(&["pu", "mesh", "join"])
            .unwrap_or(&words);
        let joined = words.concat();
        let body = joined.strip_prefix(PREFIX).ok_or(CodeRefusal::NotACode)?;
        // Text cut anywhere still starts like a code, so it is incomplete,
        // whichever check finds it.
        let bytes = base64url()
            .decode(body)
            .map_err(|_| CodeRefusal::Incomplete)?;
        let (payload, sum) = bytes
            .split_last_chunk::<CHECKSUM_LEN>()
            .ok_or(CodeRefusal::Incomplete)?;
        if checksum(payload) != *sum {
            return Err(CodeRefusal::Incomplete);
        }
        if payload.first() != Some(&VERSION) {
            return Err(CodeRefusal::Version);
        }
        let code = Self::read(payload).ok_or(CodeRefusal::NotACode)?;
        if now >= code.expires_at {
            return Err(CodeRefusal::Expired);
        }
        if code.expires_at - now > TTL_SECONDS + super::join::SKEW_SECONDS {
            return Err(CodeRefusal::Clock);
        }
        Ok(code)
    }

    fn read(payload: &[u8]) -> Option<Self> {
        let (fixed, rest) = payload.split_at_checked(FIXED_LEN)?;
        let (root, fixed) = fixed[1..].split_first_chunk::<32>()?;
        let (token, fixed) = fixed.split_at_checked(TOKEN_BYTES)?;
        let (expires_at, computer) = fixed.split_first_chunk::<4>()?;
        let (endpoints, hub) = std::str::from_utf8(rest).ok()?.split_once(';')?;
        let list = |text: &str| -> Vec<String> {
            text.split(',')
                .filter(|address| !address.is_empty())
                .map(str::to_string)
                .collect()
        };
        let code = Self {
            root_sha256: *root,
            token: base64url().encode(token),
            expires_at: i64::from(u32::from_be_bytes(*expires_at)),
            computer: std::str::from_utf8(computer).ok()?.to_string(),
            endpoints: list(endpoints),
            hub: list(hub),
        };
        (is_id(&code.computer, "m-") && code.addresses_ok()).then_some(code)
    }

    /// Somewhere to dial, every address well-formed, and none that could
    /// make this machine dial a public host as if it were the machine's own.
    fn addresses_ok(&self) -> bool {
        let plain = |address: &String| is_host_port(address) && !address.contains([',', ';']);
        (!self.endpoints.is_empty() || !self.hub.is_empty())
            && self.endpoints.len() <= MAX_ADDRESSES
            && self.hub.len() <= MAX_ADDRESSES
            && self.hub.iter().all(plain)
            && self
                .endpoints
                .iter()
                .all(|e| plain(e) && super::store::peer_address(e).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn code() -> JoinCode {
        JoinCode {
            root_sha256: [7; 32],
            token: super::super::invite::new_token(),
            expires_at: NOW + TTL_SECONDS,
            computer: "m-abcdefghijklmnop".into(),
            endpoints: vec![
                "192.168.1.20:47950".into(),
                "[fd7a:115c:a1e0::1]:47950".into(),
            ],
            hub: vec!["hub.example.com:47950".into()],
        }
    }

    #[test]
    fn given_a_code_should_read_back_what_was_written() {
        let code = code();
        let text = code.encode().unwrap();
        assert!(text.len() < 300, "{} characters", text.len());
        assert_eq!(JoinCode::parse(&text, NOW), Ok(code));
    }

    #[test]
    fn given_a_code_broken_over_lines_or_with_its_command_should_read_it() {
        let code = code();
        let text = code.encode().unwrap();
        let (one, two) = text.split_at(80);
        assert_eq!(
            JoinCode::parse(&format!("  {one}\n  {two}\n"), NOW),
            Ok(code.clone())
        );
        assert_eq!(
            JoinCode::parse(&format!("pu mesh join {text}"), NOW),
            Ok(code)
        );
    }

    #[test]
    fn given_a_cut_or_changed_code_should_say_it_is_incomplete() {
        let text = code().encode().unwrap();
        for cut in [PREFIX.len(), 4, 20, text.len() / 2, text.len() - 1] {
            assert_eq!(
                JoinCode::parse(&text[..cut], NOW),
                Err(CodeRefusal::Incomplete),
                "cut at {cut}"
            );
        }
        let swapped = if text.as_bytes()[40] == b'A' {
            "B"
        } else {
            "A"
        };
        let mut changed = text;
        changed.replace_range(40..41, swapped);
        assert_eq!(JoinCode::parse(&changed, NOW), Err(CodeRefusal::Incomplete));
    }

    #[test]
    fn given_other_text_should_say_it_is_not_a_code() {
        for text in ["", "hello", "{\"type\":\"pu-mesh-invite\"}", "pu mesh join"] {
            assert_eq!(
                JoinCode::parse(text, NOW),
                Err(CodeRefusal::NotACode),
                "{text:?}"
            );
        }
    }

    #[test]
    fn given_a_clock_outside_its_life_should_refuse_the_code() {
        let code = code();
        let text = code.encode().unwrap();
        assert!(JoinCode::parse(&text, code.expires_at - 1).is_ok());
        assert_eq!(
            JoinCode::parse(&text, code.expires_at),
            Err(CodeRefusal::Expired)
        );
        assert_eq!(JoinCode::parse(&text, NOW - 3600), Err(CodeRefusal::Clock));
    }

    #[test]
    fn given_another_version_should_ask_for_an_update() {
        let text = code().encode().unwrap();
        let mut bytes = base64url().decode(&text[PREFIX.len()..]).unwrap();
        bytes.truncate(bytes.len() - CHECKSUM_LEN);
        bytes[0] = 2;
        bytes.extend(checksum(&bytes));
        let text = format!("{PREFIX}{}", base64url().encode(bytes));
        assert_eq!(JoinCode::parse(&text, NOW), Err(CodeRefusal::Version));
    }

    #[test]
    fn given_a_public_own_address_or_none_should_not_encode() {
        let public = JoinCode {
            endpoints: vec!["8.8.8.8:47950".into()],
            ..code()
        };
        assert_eq!(public.encode(), None);
        let nowhere = JoinCode {
            endpoints: Vec::new(),
            hub: Vec::new(),
            ..code()
        };
        assert_eq!(nowhere.encode(), None);
    }
}
