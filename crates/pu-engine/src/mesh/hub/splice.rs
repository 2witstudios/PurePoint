//! Splicing a session by server name (C34, C37, Rev 2.7 rulings 3, 7, 9).
//!
//! - The hub read the client's ClientHello at the front door. If it names
//!   a linked computer of this mesh, the hub asks that computer, over its
//!   link, to connect back (`dial_back`), waits at most [`DIAL_BACK_WAIT`]
//!   for it, hands it the bytes it read, and copies bytes both ways.
//! - A dial-back starts with one plain line, `PUSPLICE 1 <splice> <member>
//!   <hmac>`. The HMAC-SHA-256 is keyed by the target's link (its TLS
//!   exporter, ruling 3) over the splice ID, the member ID and the mesh ID,
//!   and compared in constant time. A splice ID is single use and bound to
//!   its member and link; anything wrong closes with nothing sent.
//! - Nothing here holds a TLS configuration or answers on TLS (ruling 9):
//!   the session is end to end between client and target, and the splice
//!   only copies bytes, or closes both sides together.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ring::hmac;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::oneshot;

use crate::engine::Engine;
use crate::mesh::link::{Control, SpliceKey};

/// The start of a dial-back connection.
pub const PREAMBLE: &[u8] = b"PUSPLICE 1 ";
/// The longest preamble line read.
const PREAMBLE_LIMIT: u64 = 256;
/// How long a client waits for its target's dial-back (C34).
pub const DIAL_BACK_WAIT: Duration = Duration::from_secs(10);
/// A splice with no bytes either way this long is closed (C37).
pub const IDLE: Duration = Duration::from_secs(10 * 60);

/// The hub's splice limits (C37 starting values).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpliceLimits {
    pub splices: usize,
    pub per_target: usize,
    pub per_source: usize,
    pub pending: usize,
    /// Bytes a second per splice, both ways together, and its burst.
    pub splice_rate: u64,
    pub splice_burst: u64,
    /// Bytes a second across all splices to one member.
    pub member_rate: u64,
}

const MIB: u64 = 1024 * 1024;

impl Default for SpliceLimits {
    fn default() -> Self {
        Self {
            splices: 64,
            per_target: 8,
            per_source: 8,
            pending: 32,
            splice_rate: 16 * MIB,
            splice_burst: 4 * MIB,
            member_rate: 32 * MIB,
        }
    }
}

impl SpliceLimits {
    /// The daemon config's `meshHubLimits`; unset or zero keeps a default.
    pub fn from_settings(settings: &pu_core::config::MeshHubLimits) -> Self {
        let d = Self::default();
        let count =
            |v: Option<u32>, default: usize| v.filter(|&v| v > 0).map_or(default, |v| v as usize);
        let rate = |v: Option<u32>, default: u64| {
            v.filter(|&v| v > 0).map_or(default, |v| u64::from(v) * MIB)
        };
        Self {
            splices: count(settings.splices, d.splices),
            per_target: count(settings.member_splices, d.per_target),
            per_source: count(settings.source_splices, d.per_source),
            pending: count(settings.pending, d.pending),
            splice_rate: rate(settings.splice_mib_per_second, d.splice_rate),
            splice_burst: d.splice_burst,
            member_rate: rate(settings.member_mib_per_second, d.member_rate),
        }
    }
}

/// A token bucket: `take` waits until the bytes fit, so an over-rate side
/// is read more slowly (backpressure), never dropped (C37).
pub struct Bucket {
    rate: f64,
    burst: f64,
    state: Mutex<(f64, tokio::time::Instant)>,
}

impl Bucket {
    pub fn new(rate: u64, burst: u64) -> Self {
        Self {
            rate: rate.max(1) as f64,
            burst: burst.max(1) as f64,
            state: Mutex::new((burst.max(1) as f64, tokio::time::Instant::now())),
        }
    }

    /// Spend `n` bytes, waiting while the bucket is short.
    pub async fn take(&self, n: usize) {
        let n = n as f64;
        loop {
            let wait = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let now = tokio::time::Instant::now();
                let (tokens, last) = *state;
                let tokens =
                    (tokens + now.duration_since(last).as_secs_f64() * self.rate).min(self.burst);
                // A chunk larger than the burst goes once the bucket is full.
                if tokens >= n.min(self.burst) {
                    *state = (tokens - n, now);
                    return;
                }
                *state = (tokens, now);
                Duration::from_secs_f64((n.min(self.burst) - tokens) / self.rate)
            };
            tokio::time::sleep(wait).await;
        }
    }
}

struct Pending {
    slot: u64,
    member: String,
    generation: u64,
    deliver: oneshot::Sender<TcpStream>,
}

/// One splice's place, held from the moment it is admitted until it ends
/// (P4 gate, ruling e): the caps count it pending or live, and revocation
/// finds it at either stage.
struct Slot {
    member: String,
    /// The client's source key: its IP, or its IPv6 /64 on the hub's
    /// public face (MESH-ISSUE.40), as the front door's rate counts it.
    source: String,
    live: bool,
    task: Option<tokio::task::AbortHandle>,
}

#[derive(Default)]
struct State {
    /// Waiting for a dial-back, by splice ID.
    pending: HashMap<String, Pending>,
    slots: HashMap<u64, Slot>,
    /// Each member's share of bandwidth, across its splices.
    member_buckets: HashMap<String, Arc<Bucket>>,
    next: u64,
}

/// The splices waiting for a dial-back, and the live ones (C34, C37).
#[derive(Default)]
pub struct Splices {
    state: Mutex<State>,
    limits: Mutex<SpliceLimits>,
}

impl Splices {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn limits(&self) -> SpliceLimits {
        *self.limits.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Set the limits (daemon config, tests).
    pub fn set_limits(&self, limits: SpliceLimits) {
        *self.limits.lock().unwrap_or_else(|e| e.into_inner()) = limits;
    }

    /// End every splice to `member_id`, pending or live (revocation, C36).
    /// Splices *from* a revoked member are closed by their target, whose
    /// policy refuses it (C36 Rev 2.7 gate ruling).
    pub fn close_member(&self, member_id: &str) {
        self.close_where(|slot| slot.member == member_id);
    }

    /// End every splice (leave, or this computer stops being the hub).
    pub fn close_all(&self) {
        self.close_where(|_| true);
    }

    fn close_where(&self, close: impl Fn(&Slot) -> bool) {
        let mut state = self.lock();
        let closing: Vec<u64> = state
            .slots
            .iter()
            .filter(|(_, slot)| close(slot))
            .map(|(id, _)| *id)
            .collect();
        for id in &closing {
            if let Some(slot) = state.slots.remove(id)
                && let Some(task) = slot.task
            {
                task.abort();
            }
        }
        // A pending splice's sender is dropped: its client is closed.
        state
            .pending
            .retain(|_, pending| !closing.contains(&pending.slot));
    }

    /// A target refused its dial-back (ruling 7): the client is closed
    /// with nothing sent.
    pub fn refused(&self, splice: &str) {
        let mut state = self.lock();
        if let Some(pending) = state.pending.remove(splice) {
            state.slots.remove(&pending.slot);
        }
    }

    /// How many splices are live now.
    pub fn live(&self) -> usize {
        self.lock().slots.values().filter(|slot| slot.live).count()
    }

    /// Admit a splice from `source` to `member` and hold its place, if the
    /// caps allow (C37), checked and taken under one lock (ruling e).
    fn reserve(&self, member: &str, source: &str) -> Option<u64> {
        let limits = self.limits();
        let mut state = self.lock();
        let slots = state.slots.values();
        let (mut all, mut pending, mut target, mut from) = (0, 0, 0, 0);
        for slot in slots {
            all += 1;
            pending += usize::from(!slot.live);
            target += usize::from(slot.member == member);
            from += usize::from(slot.source == source);
        }
        if all >= limits.splices
            || pending >= limits.pending
            || target >= limits.per_target
            || from >= limits.per_source
        {
            return None;
        }
        state.next += 1;
        let id = state.next;
        state.slots.insert(
            id,
            Slot {
                member: member.to_string(),
                source: source.to_string(),
                live: false,
                task: None,
            },
        );
        Some(id)
    }

    fn release(&self, slot: u64) {
        self.lock().slots.remove(&slot);
    }
}

/// The dial-back line's MAC: splice, member and mesh (ruling 3).
fn mac(key: &SpliceKey, splice: &str, member: &str, mesh_id: &str) -> hmac::Tag {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::sign(&key, format!("{splice} {member} {mesh_id}").as_bytes())
}

/// The dial-back preamble line a target sends.
pub fn preamble(key: &SpliceKey, splice: &str, member: &str, mesh_id: &str) -> String {
    let tag = mac(key, splice, member, mesh_id);
    let hex: String = tag.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    format!("PUSPLICE 1 {splice} {member} {hex}\n")
}

/// Check a preamble line, in constant time over the MAC.
fn verify_line(line: &str, key: &SpliceKey, splice: &str, member: &str, mesh_id: &str) -> bool {
    let Some(rest) = line.strip_suffix('\n') else {
        return false;
    };
    let parts: Vec<&str> = rest.split(' ').collect();
    let [_, "1", got_splice, got_member, hex] = parts.as_slice() else {
        return false;
    };
    if *got_splice != splice || *got_member != member || hex.len() != 64 {
        return false;
    }
    // Bytes, not a str slice: a multi-byte character can't split it (P4
    // gate).
    let digit = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let hex = hex.as_bytes();
    let Some(tag) = (0..32)
        .map(|i| Some(digit(hex[2 * i])? << 4 | digit(hex[2 * i + 1])?))
        .collect::<Option<Vec<u8>>>()
    else {
        return false;
    };
    let key = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::verify(
        &key,
        format!("{splice} {member} {mesh_id}").as_bytes(),
        &tag,
    )
    .is_ok()
}

/// The member a server name routes to: `<member-id>.mesh.pu`.
fn member_of(name: &str) -> Option<&str> {
    let member = name.strip_suffix(".mesh.pu")?;
    (member.starts_with("m-") && !member.contains('.')).then_some(member)
}

/// A random splice ID: 128 bits, hex.
fn splice_id() -> String {
    let bytes: [u8; 16] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Splice a client whose ClientHello named `name` (C34). Every failure
/// closes the client with nothing sent; the router then sees
/// `PEER_UNREACHABLE`.
pub async fn splice_client(
    engine: Arc<Engine>,
    client: TcpStream,
    read: Vec<u8>,
    source: SocketAddr,
    source_key: &str,
    name: &str,
) {
    let Some(member) = member_of(name) else {
        return;
    };
    // A linked computer of this mesh, not revoked (C34).
    let admitted = engine.mesh_policy().is_some_and(|policy| {
        policy.member(member).is_some_and(|entry| {
            entry.kind == pu_core::mesh::root::MemberKind::Computer
                && !policy.is_revoked(&entry.id, &entry.cert_serial)
        })
    });
    let Some((link, generation)) = engine.mesh_hub_links().dial_back_to(member) else {
        return;
    };
    let splices = engine.mesh_splices();
    let Some(slot) = admitted
        .then(|| splices.reserve(member, source_key))
        .flatten()
    else {
        audit(&engine, member, source, "error:PEER_BUSY");
        return;
    };
    let splice = splice_id();
    let (deliver, delivered) = oneshot::channel();
    splices.lock().pending.insert(
        splice.clone(),
        Pending {
            slot,
            member: member.to_string(),
            generation,
            deliver,
        },
    );
    let asked = link.try_send(Control::DialBack {
        splice: splice.clone(),
        source: source.to_string(),
    });
    let target = match asked {
        Ok(()) => tokio::time::timeout(DIAL_BACK_WAIT, delivered).await,
        Err(_) => {
            splices.lock().pending.remove(&splice);
            splices.release(slot);
            return;
        }
    };
    splices.lock().pending.remove(&splice);
    let Ok(Ok(mut target)) = target else {
        splices.release(slot);
        audit(&engine, member, source, "error:no_dial_back");
        return;
    };
    let limits = splices.limits();
    let buckets = [
        Arc::new(Bucket::new(limits.splice_rate, limits.splice_burst)),
        splices
            .lock()
            .member_buckets
            .entry(member.to_string())
            .or_insert_with(|| Arc::new(Bucket::new(limits.member_rate, limits.splice_burst)))
            .clone(),
    ];
    let (go, ready) = oneshot::channel::<()>();
    let copy = tokio::spawn(async move {
        // Nothing is forwarded until the slot is live (cancellable
        // hand-off, P4 gate).
        if ready.await.is_err() {
            return;
        }
        // The client's first bytes, then bytes both ways and nothing else.
        if target.write_all(&read).await.is_err() {
            return;
        }
        copy_both(client, target, buckets).await;
    });
    // Live only if revocation hasn't taken the slot meanwhile.
    let promoted = {
        let mut state = splices.lock();
        match state.slots.get_mut(&slot) {
            Some(entry) => {
                entry.live = true;
                entry.task = Some(copy.abort_handle());
                true
            }
            None => false,
        }
    };
    if !promoted {
        copy.abort();
        return;
    }
    let _ = go.send(());
    audit(&engine, member, source, "ok");
    let _ = copy.await;
    splices.release(slot);
}

/// Copy bytes both ways until either side closes, or neither sends for
/// [`IDLE`]; then close both together.
async fn copy_both(mut client: TcpStream, mut target: TcpStream, buckets: [Arc<Bucket>; 2]) {
    let _ = client.set_nodelay(true);
    let _ = target.set_nodelay(true);
    let (mut client_read, mut client_write) = client.split();
    let (mut target_read, mut target_write) = target.split();
    let last = std::sync::Arc::new(std::sync::Mutex::new(tokio::time::Instant::now()));
    let up = pump(&mut client_read, &mut target_write, last.clone(), &buckets);
    let down = pump(&mut target_read, &mut client_write, last.clone(), &buckets);
    let idle = async {
        loop {
            let since = *last.lock().unwrap_or_else(|e| e.into_inner());
            if since.elapsed() >= IDLE {
                return;
            }
            tokio::time::sleep_until(since + IDLE).await;
        }
    };
    tokio::select! {
        () = up => {}
        () = down => {}
        () = idle => {}
    }
}

/// Copy `from` to `to`, noting the time of every chunk.
async fn pump<R, W>(
    from: &mut R,
    to: &mut W,
    last: Arc<std::sync::Mutex<tokio::time::Instant>>,
    buckets: &[Arc<Bucket>; 2],
) where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let n = match from.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        *last.lock().unwrap_or_else(|e| e.into_inner()) = tokio::time::Instant::now();
        for bucket in buckets {
            bucket.take(n).await;
        }
        if to.write_all(&buf[..n]).await.is_err() {
            return;
        }
    }
}

/// A dial-back connection at the hub's front door (C34): match its
/// preamble to a pending splice, or close it with nothing sent.
pub async fn accept_dial_back(
    engine: Arc<Engine>,
    tcp: TcpStream,
    address: SocketAddr,
    front_door: tokio::sync::OwnedSemaphorePermit,
) {
    // The front-door slot is released only once the preamble is matched.
    let _front_door = front_door;
    let mut reader = BufReader::new(tcp);
    let mut line = String::new();
    let read = tokio::time::timeout(
        crate::mesh::edge::FRONT_DOOR_DEADLINE,
        (&mut reader).take(PREAMBLE_LIMIT).read_line(&mut line),
    )
    .await;
    if !matches!(read, Ok(Ok(n)) if n > 0) {
        return;
    }
    let Some(splice) = line
        .strip_prefix(std::str::from_utf8(PREAMBLE).unwrap_or_default())
        .and_then(|rest| rest.split(' ').next())
        .map(str::to_string)
    else {
        return;
    };
    // Single use: taken whether or not it matches.
    let Some(pending) = engine.mesh_splices().lock().pending.remove(&splice) else {
        return;
    };
    let Some(mesh_id) = engine.mesh_policy().map(|policy| policy.mesh_id.clone()) else {
        return;
    };
    // The key of the link the splice was asked on, if that link is still up.
    let Some(key) = engine
        .mesh_hub_links()
        .key_of(&pending.member, pending.generation)
    else {
        return;
    };
    if !verify_line(&line, &key, &splice, &pending.member, &mesh_id) {
        tracing::debug!(%address, "a dial-back preamble did not verify");
        return;
    }
    // Nothing was read past the line: a target sends nothing more until it
    // has the client's hello.
    if !reader.buffer().is_empty() {
        return;
    }
    let _ = pending.deliver.send(reader.into_inner());
}

fn audit(engine: &Engine, member: &str, source: SocketAddr, outcome: &str) {
    engine.mesh_audit(format!(
        "session=- event=splice peer={} address={} alpn=- outcome={}",
        crate::mesh::ingress::field(member),
        crate::mesh::ingress::field(&source.to_string()),
        crate::mesh::ingress::field(outcome),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_preamble_should_verify_only_its_own_splice_member_mesh_and_key() {
        let key = [7u8; 32];
        let line = preamble(&key, "s1", "m-a", "x-mesh");
        assert!(line.starts_with("PUSPLICE 1 s1 m-a "));
        assert!(verify_line(&line, &key, "s1", "m-a", "x-mesh"));
        assert!(
            !verify_line(&line, &[8u8; 32], "s1", "m-a", "x-mesh"),
            "another link's key"
        );
        assert!(
            !verify_line(&line, &key, "s2", "m-a", "x-mesh"),
            "another splice"
        );
        assert!(
            !verify_line(&line, &key, "s1", "m-b", "x-mesh"),
            "another member"
        );
        assert!(
            !verify_line(&line, &key, "s1", "m-a", "x-other"),
            "another mesh"
        );
        let mut flipped = line.clone().into_bytes();
        let at = flipped.len() - 3;
        flipped[at] = if flipped[at] == b'0' { b'1' } else { b'0' };
        assert!(!verify_line(
            std::str::from_utf8(&flipped).unwrap(),
            &key,
            "s1",
            "m-a",
            "x-mesh"
        ));
        assert!(
            !verify_line(line.trim_end(), &key, "s1", "m-a", "x-mesh"),
            "no newline"
        );
    }

    #[test]
    fn given_server_names_should_route_only_member_names() {
        assert_eq!(member_of("m-abc.mesh.pu"), Some("m-abc"));
        for name in [
            "m-abc.mesh.pu.evil",
            "d-phone.mesh.pu",
            "a.m-abc.mesh.pu",
            "mesh.pu",
            "x",
        ] {
            assert_eq!(member_of(name), None, "{name}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn given_a_bucket_should_hold_its_rate_after_the_burst() {
        let bucket = Bucket::new(1000, 500);
        let started = tokio::time::Instant::now();
        bucket.take(500).await; // the burst, at once
        assert!(started.elapsed() < Duration::from_millis(1));
        for _ in 0..10 {
            bucket.take(100).await;
        }
        // 1000 bytes past the burst at 1000/s: one second.
        let took = started.elapsed();
        assert!(
            took >= Duration::from_millis(990) && took <= Duration::from_millis(1100),
            "{took:?}"
        );
        // A chunk over the burst waits for a full bucket, then goes.
        bucket.take(5000).await;
    }

    #[test]
    fn given_splice_limits_should_count_live_and_pending_per_target_and_source() {
        let splices = Splices::default();
        splices.set_limits(SpliceLimits {
            splices: 3,
            per_target: 2,
            per_source: 2,
            pending: 2,
            ..SpliceLimits::default()
        });
        let (one, two) = ("10.0.0.1", "10.0.0.2");
        let a = splices.reserve("m-a", one).unwrap();
        splices.reserve("m-a", two).unwrap();
        assert!(splices.reserve("m-a", two).is_none(), "per target");
        assert!(
            splices.reserve("m-b", two).is_none(),
            "pending, counted per reserve"
        );
        // A live one frees a pending place, not the others.
        splices.lock().slots.get_mut(&a).unwrap().live = true;
        assert!(splices.reserve("m-b", one).is_some());
        assert!(
            splices.reserve("m-c", one).is_none(),
            "in all, and per source"
        );
        assert_eq!(splices.live(), 1);
        splices.close_member("m-a");
        assert_eq!(splices.live(), 0);
        splices.close_all();
        assert!(splices.lock().slots.is_empty());
    }

    /// MESH-ISSUE.40: on the hub face one IPv6 /64 is one source, so a host
    /// rotating addresses in its /64 meets the per-source cap.
    #[test]
    fn given_one_ipv6_64_on_the_hub_face_should_count_as_one_source() {
        let splices = Splices::default();
        splices.set_limits(SpliceLimits {
            per_source: 2,
            ..SpliceLimits::default()
        });
        let key = |ip: &str| crate::mesh::edge::rate_key(ip.parse().unwrap(), true);
        assert!(splices.reserve("m-a", &key("2001:db8:1:2::1")).is_some());
        assert!(splices.reserve("m-a", &key("2001:db8:1:2::ffff")).is_some());
        assert!(
            splices
                .reserve("m-a", &key("2001:db8:1:2:abcd::9"))
                .is_none(),
            "same /64"
        );
        assert!(
            splices.reserve("m-a", &key("2001:db8:1:3::1")).is_some(),
            "another /64"
        );
        // Off the hub face, each address is its own source.
        let lan = |ip: &str| crate::mesh::edge::rate_key(ip.parse().unwrap(), false);
        assert_ne!(lan("fd00::1"), lan("fd00::2"));
    }

    #[test]
    fn given_concurrent_reserves_should_never_pass_the_caps() {
        let splices = std::sync::Arc::new(Splices::default());
        splices.set_limits(SpliceLimits {
            splices: 64,
            per_target: 64,
            per_source: 64,
            pending: 5,
            ..SpliceLimits::default()
        });
        let threads: Vec<_> = (0..32)
            .map(|i| {
                let splices = splices.clone();
                std::thread::spawn(move || splices.reserve("m-a", &format!("10.0.0.{i}")).is_some())
            })
            .collect();
        let won = threads
            .into_iter()
            .map(|t| t.join().unwrap_or(false))
            .filter(|won| *won)
            .count();
        assert_eq!(won, 5);
    }

    #[test]
    fn given_a_multibyte_mac_field_should_refuse_without_panicking() {
        let line = format!("PUSPLICE 1 s1 m-a {}é\n", "0".repeat(62));
        assert_eq!(line.split(' ').nth(4).unwrap().trim_end().len(), 64);
        assert!(!verify_line(&line, &[7u8; 32], "s1", "m-a", "x"));
    }
}
