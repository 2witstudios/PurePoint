//! This computer's mesh state, `~/.pu/mesh/` (0700): the pinned root
//! (`root.pem`), its member certificate (`member.pem`), the applied policy
//! (`policy.json`, which also names the mesh), local restrictions
//! (`local.json`) and, on an admin, the root key (`root.key`: 0600 PKCS#8,
//! machine-scoped DPAPI in an owner-only file on Windows), which only
//! issues member certificates.
//! Policies are signed with this computer's machine key, given to the store
//! with [`MeshStore::with_key`], under the admin set in the current policy
//! (MESH-ISSUE.23). `policy.json` also carries what is in force beside the
//! policy until the next signature lists it ([`super::admins`]). Every write is atomic. Audit lines go to `audit.log` and
//! never carry a key or a recovery key.
//!
//! Every read-modify-write holds [`MeshStore::lock`] (`mesh.lock`, a file
//! lock, also held while the daemon reads the policy or root for the CLI),
//! so two edits never sign the same version and neither drops the other's
//! change. A new membership is written to
//! `staging/` and moved into place with `root.pem`, the membership marker,
//! last: a crash part-way leaves no membership, and the command can run again.

use std::collections::BTreeSet;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::admins::{self, Entries, Founders, lists_revocation, names_an_admin};
use super::join::{JoinBundle, SignedJoinRequest};
use super::policy::{
    AdminKey, AdminSet, Envelope, Grant, LocalRestrictions, MAX_VERSION_STEP, Policy, Rank,
    Revoked, RosterEntry, SignedAdminSet,
};
use super::root::{
    MemberCert, MemberKind, MeshError, MeshRoot, RootKey, fingerprint, from_pem, mesh_id_of_root,
    pem, verify_member,
};
use crate::identity::{MachineIdentity, read_private};
use crate::private_fs::{
    create_private_dir, open_private_file, replace_file, sync_dir, write_private_file,
};

#[path = "store_joining.rs"]
mod joining;
pub use joining::{JoinEnded, Joining};
#[path = "store_pending.rs"]
mod pending;
pub use pending::{
    PENDING_MAX, PENDING_TTL, PendingJoin, PendingOutcome, PendingRefusal, is_member_id,
};

/// Addresses kept for one member (`peers.json`, C23): where to dial it.
/// Unsigned and local, a hint never a trust anchor: the TLS identity check
/// decides who answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PeerHint {
    pub member_id: String,
    /// `host:port`, in the order they were added.
    pub addresses: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PeersFile {
    #[serde(default)]
    peers: Vec<PeerHint>,
}

/// The mesh port a peer address without one uses (C21).
pub const DEFAULT_MESH_PORT: u16 = 47950;

/// `host` or `host:port` (IPv6 in brackets) as `host:port`, refused unless
/// the host passes the LANP address rule (C23, A1).
pub fn peer_address(text: &str) -> Result<String, MeshError> {
    let text = text.trim();
    let bad = |why: &str| MeshError::Peer(format!("{text:?}: {why}"));
    let (host, port) = if let Some(rest) = text.strip_prefix('[') {
        let (host, after) = rest
            .split_once(']')
            .ok_or_else(|| bad("an IPv6 address needs its closing bracket"))?;
        match after.strip_prefix(':') {
            Some(port) => (host, Some(port)),
            None if after.is_empty() => (host, None),
            None => return Err(bad("expected host or host:port")),
        }
    } else if text.matches(':').count() > 1 {
        // A bare IPv6 address, without a port.
        (text, None)
    } else {
        match text.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (text, None),
        }
    };
    let port = match port {
        Some(port) => port
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| bad("the port must be 1 to 65535"))?,
        None => DEFAULT_MESH_PORT,
    };
    if super::address::host_class(host).is_none() {
        return Err(bad(
            "outside the LANP address rule (loopback, RFC 1918, fc00::/7, the tailnet or a .local name)",
        ));
    }
    Ok(if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    })
}

/// `audit.log` rotates once it reaches this size (10 MiB, A3).
pub const AUDIT_ROTATE_BYTES: u64 = 10 * 1024 * 1024;
/// How many rotated audit files are kept (`audit.log.1` to `.3`, A3).
pub const AUDIT_KEEP: usize = 3;

pub fn mesh_dir(pu_dir: &Path) -> PathBuf {
    pu_dir.join("mesh")
}

/// What `pu status --json` shows of the mesh.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MeshSummary {
    pub mesh_id: String,
    pub name: String,
    pub member_id: String,
    pub admin: bool,
    pub policy_version: u64,
    /// Unix seconds.
    pub cert_expires_at: i64,
    pub root_fingerprint: String,
    /// It is an admin the recovery key made, so it can make others.
    #[serde(default)]
    pub founding: bool,
    /// It holds the root key, so it can approve joins. An admin another one
    /// made waits for the key until it reaches one that has it.
    #[serde(default)]
    pub root_key: bool,
    /// The policy names an admin another one made, or one whose role ended:
    /// a machine too old to read that misses the mesh's changes.
    #[serde(default)]
    pub added_admins: bool,
}

/// An admin in force (`MeshStatus`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MeshAdmin {
    pub member_id: String,
    /// The recovery key made it one, and only that ends its role.
    pub founding: bool,
    /// The founding admin that added it, when it isn't one itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub added_by: Option<String>,
    /// It is an admin only in the other policy of a conflict the recovery
    /// key settles, and this is its name there. It may not be in this
    /// machine's roster.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub rival_name: Option<String>,
    /// The other side of that conflict removed it from the mesh: unless the
    /// person keeps it, it leaves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub removed_there: Option<bool>,
}

/// An admin of a rival admin set of this epoch, as its newest policy noted
/// here has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RivalAdmin {
    /// The policy it is from: its signed admin set's signature, and version.
    set: String,
    version: u64,
    key: AdminKey,
    founding: bool,
    added_by: Option<String>,
    entry: RosterEntry,
}

impl RivalAdmin {
    /// The admins of `policy`, in force with `envelope`.
    fn all(envelope: &Envelope, policy: &Policy) -> Result<Vec<Self>, MeshError> {
        let set = envelope.admins.unverified()?.admins;
        let added = policy.admins_added.iter().map(|a| &a.admin);
        let keys: Vec<AdminKey> = set.iter().chain(added).cloned().collect();
        let all = MeshAdmin::all(policy).into_iter().filter_map(|admin| {
            Some(Self {
                set: envelope.admins.sig.clone(),
                version: policy.version,
                key: keys.iter().find(|key| key.id == admin.member_id)?.clone(),
                founding: admin.founding,
                added_by: admin.added_by,
                entry: policy.member(&admin.member_id)?.clone(),
            })
        });
        Ok(all.take(MAX_RIVALS * 2).collect())
    }

    fn shown(&self) -> MeshAdmin {
        MeshAdmin {
            member_id: self.key.id.clone(),
            founding: self.founding,
            added_by: self.added_by.clone(),
            rival_name: Some(self.entry.name.clone()),
            removed_there: None,
        }
    }
}

/// What the recovery key asks about before it settles who is an admin (plan
/// A26).
#[derive(Default)]
struct Settling {
    /// Every admin but this computer: those here, then the `rivals`. This
    /// computer too, admin or not, when another side removed it.
    asked: Vec<MeshAdmin>,
    /// The admins only another side of a conflict has.
    rivals: Vec<RivalAdmin>,
    /// Those of the `asked` another side removed, and how it did.
    removed: Vec<(RosterEntry, Revoked)>,
}

/// What the conflict's message says of each of
/// [`MeshStore::removed_elsewhere`]. The CLI says it again once the recovery
/// key settled the conflict, for those it finds in that message.
pub fn stays_here(name: &str) -> String {
    let name = printable(name);
    format!(
        "{name} was removed on the other side but stays here. Remove it again if it shouldn't be in the mesh."
    )
}

/// `text`, which may hold another machine's words, with nothing in it that a
/// terminal would obey or that changes the direction it reads in.
pub fn printable(text: &str) -> String {
    let turns = |c: char| matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    text.chars()
        .filter(|c| !c.is_control() && !turns(*c))
        .collect()
}

/// Whether `revoked` is of this machine or its certificate.
fn revokes(revoked: &Revoked, entry: &RosterEntry) -> bool {
    revoked.id.as_ref() == Some(&entry.id)
        || revoked.cert_serial.as_ref() == Some(&entry.cert_serial)
}

/// The entry of `list` that revokes the machine.
fn removal<'a>(list: &'a [Revoked], entry: &RosterEntry) -> Option<&'a Revoked> {
    list.iter().find(|revoked| revokes(revoked, entry))
}

/// `entry` out of the mesh: off the roster, with its access and its hub role.
fn take_out(policy: &mut Policy, entry: &RosterEntry, revoked: Revoked) {
    policy.members.retain(|m| m.id != entry.id);
    policy
        .grants
        .retain(|g| g.from != entry.id && g.to != entry.id);
    if policy.hub.as_ref() == Some(&entry.id) {
        policy.hub = None;
    }
    if !lists_revocation(&policy.revoked, &revoked) {
        policy.revoked.push(revoked);
    }
}

/// The paper recovery key as a person uses it: with it goes, for every other
/// admin, whether it stays one (plan A26), by member ID.
pub struct WithRecoveryKey<'a> {
    pub paper_key: &'a str,
    pub keep: &'a [String],
    /// These stay in the mesh, with their access, except one the other side
    /// of a conflict removed: it leaves.
    pub drop: &'a [String],
}

impl MeshAdmin {
    /// The admins of a policy in force, in roster order.
    pub fn all(policy: &Policy) -> Vec<Self> {
        let admins = policy.members.iter().filter(|member| member.admin);
        admins.map(|member| Self::of(policy, &member.id)).collect()
    }

    /// What the member is in `policy`.
    fn of(policy: &Policy, id: &str) -> Self {
        let founding = policy.is_founding(id);
        let mut added = policy.admins_added.iter();
        let addition = added.find(|a| !founding && a.admin.id == id);
        Self {
            member_id: id.to_string(),
            founding,
            added_by: addition.map(|a| a.by.clone()),
            rival_name: None,
            removed_there: None,
        }
    }
}

/// What applying a policy changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub version: u64,
    /// Revocations this computer had not applied before.
    pub newly_revoked: Vec<Revoked>,
}

/// The mesh state of the computer whose `.pu` directory is `pu_dir`.
#[derive(Debug, Clone)]
pub struct MeshStore {
    dir: PathBuf,
    /// This computer's machine key: it signs policies on an admin.
    /// Shared by every copy of the store: a removed machine that joins again
    /// has a new one (V8).
    key: std::sync::Arc<std::sync::RwLock<Option<std::sync::Arc<dyn MachineIdentity>>>>,
    /// What was last read and verified, keyed by the files' stat stamps
    /// (Rev 2.5 A4, MESH-ISSUE.29): a peer request stats the files and
    /// reads, parses or verifies one only when it changed. Only successes
    /// are kept, so an unreadable or unverifiable file still refuses (fail
    /// closed). Every write here clears it too.
    verified: std::sync::Arc<std::sync::Mutex<Verified>>,
    /// Files read from disk (tests).
    #[cfg(test)]
    reads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// The file whose writes fail (tests).
    #[cfg(test)]
    pub(crate) unwritable: std::sync::Arc<std::sync::Mutex<Option<&'static str>>>,
}

/// What the policy in force is read from: the pin, the signed policy and
/// the revocations carried over from earlier admin sets.
type PolicyStamps = (Stamp, Stamp, Option<Stamp>);

#[derive(Debug, Default)]
struct Verified {
    policy: Option<(PolicyStamps, Policy)>,
    member: Option<([Stamp; 2], MemberCert)>,
    local: Option<(Option<Stamp>, LocalRestrictions)>,
}

/// What a file's metadata says of its contents: an atomic replace (a new
/// inode), a write (size, modification time) or a permission change
/// (change time) all give a new stamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    id: (u64, u64, i64, i64),
    #[cfg(not(unix))]
    created: Option<std::time::SystemTime>,
}

impl Stamp {
    fn of(meta: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            id: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
            #[cfg(not(unix))]
            created: meta.created().ok(),
        }
    }
}

/// `address` for `member_id`, after any it already has.
fn keep_address(file: &mut PeersFile, member_id: &str, address: String) {
    match file
        .peers
        .iter_mut()
        .find(|peer| peer.member_id == member_id)
    {
        Some(peer) if peer.addresses.contains(&address) => {}
        Some(peer) => peer.addresses.push(address),
        None => file.peers.push(PeerHint {
            member_id: member_id.to_string(),
            addresses: vec![address],
        }),
    }
}

fn io_error(error: io::Error) -> MeshError {
    MeshError::Key(format!("mesh state: {error}"))
}

/// The membership files; `root.pem`, the marker, is moved into place last.
const MEMBERSHIP: [&str; 6] = [
    "root.key",
    "member.pem",
    "policy.json",
    CARRIED,
    CONFLICT,
    "root.pem",
];

/// Revocations in force here that the signed policy doesn't list and nothing
/// proves to another machine: what a newer admin set's policy dropped (delta
/// review N1), and what a policy in conflict with this one revoked in a mesh
/// without added admins (V9). In force with the signed policy, until one
/// lists them. One that names its maker is kept with the policy instead
/// ([`Envelope::beside`]).
const CARRIED: &str = "revoked.json";

/// The policy that conflicts with the one in force ([`Conflict`]).
const CONFLICT: &str = "conflict.json";

/// Policies admins signed that neither replace the one in force nor are
/// replaced by it (V9): two or more admins signed from the same version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    /// The admin that signed the one of the highest rank.
    pub signer: String,
    /// The highest rank among them: what settles the conflict is past it.
    pub rank: Rank,
    /// The ones an admin here signed, the last [`MAX_RIVALS`].
    pub digests: Vec<String>,
    /// The ones signed by an admin of a rival set that is none here, the
    /// last [`MAX_RIVALS`]: apart, so they can't push out the others.
    pub untrusted: Vec<String>,
    /// Their revocations, in force here too.
    pub revoked: Vec<Revoked>,
    /// One was signed under a different admin set of this epoch: only the
    /// recovery key settles that.
    pub recovery: bool,
    /// The admins of those sets, for the person who settles it to see. A
    /// conflict noted before v0.19 has none until it is noted again
    /// ([`MeshStore::hear_rivals_again`]).
    #[serde(default)]
    pub admins: Vec<RivalAdmin>,
    /// What those sets' policies removed of the machines in the roster here
    /// or of `admins`, whoever signed them. Not in force for that: the person
    /// who settles it is told.
    #[serde(default)]
    pub removed: Vec<Revoked>,
}

impl Conflict {
    /// Whether the policy with `digest` is listed.
    pub fn lists(&self, digest: &str) -> bool {
        let mut listed = self.digests.iter().chain(&self.untrusted);
        listed.any(|noted| noted == digest)
    }
}

/// The most policies each list of a conflict holds, so an admin that keeps
/// signing rivals can't grow the file without end. It limits the lists only:
/// a full one drops its oldest, and revocations are enforced all the same.
const MAX_RIVALS: usize = 64;

/// The mesh state lock, held until dropped.
#[derive(Debug)]
pub struct MeshLock(File);

impl Drop for MeshLock {
    fn drop(&mut self) {
        // Explicitly: a forked child that inherited the descriptor would
        // otherwise keep the lock after this process let go.
        let _ = fs4::FileExt::unlock(&self.0);
    }
}

impl MeshStore {
    pub fn new(pu_dir: &Path) -> Self {
        Self {
            dir: mesh_dir(pu_dir),
            key: Default::default(),
            verified: Default::default(),
            #[cfg(test)]
            reads: Default::default(),
            #[cfg(test)]
            unwritable: Default::default(),
        }
    }

    /// This store, signing with `key` (this computer's machine key).
    pub fn with_key(self, key: std::sync::Arc<dyn MachineIdentity>) -> Self {
        self.set_key(key);
        self
    }

    /// Sign with `key` from now on: this computer has a new machine key.
    pub fn set_key(&self, key: std::sync::Arc<dyn MachineIdentity>) {
        *self
            .key
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(key);
    }

    fn key(&self) -> Result<std::sync::Arc<dyn MachineIdentity>, MeshError> {
        self.key
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .ok_or_else(|| MeshError::Key("this machine has no machine key".into()))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn read(&self, name: &str) -> Result<Option<Vec<u8>>, MeshError> {
        #[cfg(test)]
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        read_private(&self.path(name)).map_err(io_error)
    }

    /// `name`'s stamp, `None` when it does not exist.
    fn stamp(&self, name: &str) -> Result<Option<Stamp>, MeshError> {
        match std::fs::metadata(self.path(name)) {
            Ok(meta) => Ok(Some(Stamp::of(&meta))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io_error(error)),
        }
    }

    /// How many files were read from disk so far (tests).
    #[cfg(test)]
    pub(crate) fn reads(&self) -> usize {
        self.reads.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Forget everything cached (a write here).
    fn forget(&self) {
        *self.cache() = Verified::default();
    }

    fn write(&self, name: &str, bytes: &[u8]) -> Result<(), MeshError> {
        self.forget();
        #[cfg(test)]
        if *self.unwritable.lock().unwrap() == Some(name) {
            return Err(io_error(io::Error::other("unwritable")));
        }
        create_private_dir(&self.dir).map_err(io_error)?;
        write_private_file(&self.path(name), bytes).map_err(io_error)
    }

    /// Wait for and take the mesh state lock. Every mutating operation takes
    /// it, and so does the daemon when it hands the policy or root to the CLI.
    pub fn lock(&self) -> Result<MeshLock, MeshError> {
        create_private_dir(&self.dir).map_err(io_error)?;
        let file = open_private_file(&self.path("mesh.lock")).map_err(io_error)?;
        fs4::FileExt::lock(&file).map_err(io_error)?;
        Ok(MeshLock(file))
    }

    /// Write a new membership: every file to `staging/`, then each moved
    /// into place, `root.pem` last; a membership file not in `files` is
    /// removed before the marker lands.
    fn commit(&self, files: &[(&str, Vec<u8>)]) -> Result<(), MeshError> {
        self.forget();
        let staging = self.path("staging");
        match std::fs::remove_dir_all(&staging) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(io_error(error)),
            _ => {}
        }
        create_private_dir(&staging).map_err(io_error)?;
        for (name, bytes) in files {
            write_private_file(&staging.join(name), bytes).map_err(io_error)?;
        }
        for name in MEMBERSHIP {
            if files.iter().any(|(staged, _)| *staged == name) {
                replace_file(&staging.join(name), &self.path(name)).map_err(io_error)?;
            } else {
                self.remove(name)?;
            }
        }
        sync_dir(&self.dir).map_err(io_error)?;
        let _ = std::fs::remove_dir_all(&staging);
        Ok(())
    }

    fn remove(&self, name: &str) -> Result<(), MeshError> {
        self.forget();
        match std::fs::remove_file(self.path(name)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(io_error(error)),
            _ => Ok(()),
        }
    }

    /// One audit line (never a key, an invitation or a recovery key).
    ///
    /// `audit.log` is 0600 and rotates at [`AUDIT_ROTATE_BYTES`], keeping
    /// [`AUDIT_KEEP`] older files (`audit.log.1` newest). A failed write is
    /// logged and dropped: the audit never fails or blocks a request (C26
    /// Rev 2.5 A3).
    pub fn audit(&self, now: i64, line: &str) {
        self.audit_lines(&[(now, line.to_string())]);
    }

    /// Several audit lines, `(time, line)` in order, with one open of the
    /// log: on Windows each open sets the directory's and the file's DACL,
    /// so a line at a time cannot keep up with a busy peer (MESH-ISSUE.46).
    pub fn audit_lines(&self, lines: &[(i64, String)]) {
        if lines.is_empty() {
            return;
        }
        if let Err(error) = self.append_audit(lines) {
            tracing::warn!(%error, lines = lines.len(), "could not write the mesh audit log");
        }
    }

    fn append_audit(&self, lines: &[(i64, String)]) -> io::Result<()> {
        use std::fmt::Write as _;
        use std::io::{Seek, SeekFrom, Write};
        // One writer at a time in this process, so a rotation never races
        // an append.
        static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _writing = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        // The directory is made private once, when it is missing: never per
        // line. On Windows that sets a protected DACL, which Windows carries
        // down the whole mesh tree on every call, and every peer request
        // writes a line (MESH-ISSUE.46).
        if !self.dir.is_dir() {
            create_private_dir(&self.dir)?;
        }
        let path = self.path("audit.log");
        if std::fs::metadata(&path).is_ok_and(|meta| meta.len() >= AUDIT_ROTATE_BYTES) {
            for n in (1..AUDIT_KEEP).rev() {
                let from = self.path(&format!("audit.log.{n}"));
                if from.exists() {
                    std::fs::rename(&from, self.path(&format!("audit.log.{}", n + 1)))?;
                }
            }
            std::fs::rename(&path, self.path("audit.log.1"))?;
        }
        let mut file = open_private_file(&path)?;
        // A log an older version left readable is made private too (A3).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            if file.metadata()?.permissions().mode() & 0o777 != 0o600 {
                file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            }
        }
        let mut text = String::new();
        for (now, line) in lines {
            let _ = writeln!(text, "{now} {line}");
        }
        file.seek(SeekFrom::End(0))?;
        file.write_all(text.as_bytes())
    }

    /// The pinned root certificate (DER), if this computer is in a mesh.
    pub fn pinned_root(&self) -> Result<Option<Vec<u8>>, MeshError> {
        self.read("root.pem")?
            .map(|text| from_pem("CERTIFICATE", &String::from_utf8_lossy(&text)))
            .transpose()
    }

    pub fn member_cert(&self) -> Result<Option<Vec<u8>>, MeshError> {
        self.read("member.pem")?
            .map(|text| from_pem("CERTIFICATE", &String::from_utf8_lossy(&text)))
            .transpose()
    }

    pub fn envelope(&self) -> Result<Option<Envelope>, MeshError> {
        self.read("policy.json")?
            .map(|bytes| {
                serde_json::from_slice(&bytes).map_err(|e| MeshError::Policy(e.to_string()))
            })
            .transpose()
    }

    /// The policy in force: the applied policy, verified against the pin,
    /// with what is held beside it (its admins as they follow), and with the
    /// revocations carried over from earlier admin sets (delta review N1)
    /// added to its `revoked`, so enforcement sees them and this computer's
    /// next signed policy lists them. Verified again only when
    /// one of the files changed.
    pub fn policy(&self) -> Result<Option<Policy>, MeshError> {
        // Stamped before reading: a change after this is seen next time.
        let (Some(root_stamp), Some(policy_stamp)) =
            (self.stamp("root.pem")?, self.stamp("policy.json")?)
        else {
            return Ok(None);
        };
        let key = (root_stamp, policy_stamp, self.stamp(CARRIED)?);
        if let Some((cached, policy)) = &self.cache().policy
            && *cached == key
        {
            return Ok(Some(policy.clone()));
        }
        let Some((envelope, mut policy)) = self.signed()? else {
            return Ok(None);
        };
        let founders = Founders::of(&envelope.admins)?;
        founders.in_force(&mut policy, &envelope.beside);
        for entry in self.carried()? {
            if !lists_revocation(&policy.revoked, &entry) {
                policy.revoked.push(entry);
            }
        }
        founders.end_revoked(&mut policy);
        self.cache().policy = Some((key, policy.clone()));
        Ok(Some(policy))
    }

    /// The applied envelope, and its policy as signed, verified against the
    /// pin.
    fn signed(&self) -> Result<Option<(Envelope, Policy)>, MeshError> {
        let (Some(root), Some(bytes)) = (self.pinned_root()?, self.read("policy.json")?) else {
            return Ok(None);
        };
        let envelope: Envelope =
            serde_json::from_slice(&bytes).map_err(|e| MeshError::Policy(e.to_string()))?;
        let policy = envelope.verify(&root, &mesh_id_of_root(&root)?)?;
        Ok(Some((envelope, policy)))
    }

    /// The revocations carried over from earlier admin sets.
    fn carried(&self) -> Result<Vec<Revoked>, MeshError> {
        self.read(CARRIED)?
            .map(|bytes| {
                serde_json::from_slice(&bytes)
                    .map_err(|e| MeshError::Policy(format!("{CARRIED}: {e}")))
            })
            .transpose()
            .map(Option::unwrap_or_default)
    }

    fn write_carried(&self, carried: &[Revoked]) -> Result<(), MeshError> {
        if carried.is_empty() {
            self.forget();
            return self.remove(CARRIED);
        }
        let bytes = serde_json::to_vec_pretty(carried)
            .map_err(|e| MeshError::Policy(format!("{CARRIED}: {e}")))?;
        self.write(CARRIED, &bytes)
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, Verified> {
        self.verified.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn local(&self) -> Result<LocalRestrictions, MeshError> {
        let stamp = self.stamp("local.json")?;
        if let Some((cached, local)) = &self.cache().local
            && *cached == stamp
        {
            return Ok(local.clone());
        }
        let local = match stamp {
            Some(_) => match self.read("local.json")? {
                Some(bytes) => serde_json::from_slice(&bytes)
                    .map_err(|e| MeshError::Policy(format!("local.json: {e}")))?,
                None => LocalRestrictions::default(),
            },
            None => LocalRestrictions::default(),
        };
        self.cache().local = Some((stamp, local.clone()));
        Ok(local)
    }

    /// The mesh directory (`~/.pu/mesh`).
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Check and repair the mesh directory's privacy (on Windows its
    /// protected DACL), when there is one: once at daemon start. A line of
    /// the audit never does it (MESH-ISSUE.46), and every mutation does it
    /// under [`Self::lock`] (create and join among them), so a directory an
    /// older build, a restore or tampering left loose is private again from
    /// the next start. Nothing is created when this computer holds no mesh.
    pub fn secure_dir(&self) -> io::Result<()> {
        if !self.dir.is_dir() {
            return Ok(());
        }
        create_private_dir(&self.dir)
    }

    /// Whether this computer keeps the root key (an admin), without
    /// reading or unsealing it.
    pub fn holds_root(&self) -> bool {
        self.path("root.key").exists()
    }

    /// The root, if this computer is an admin.
    pub fn root(&self) -> Result<Option<MeshRoot>, MeshError> {
        let Some(cert) = self.pinned_root()? else {
            return Ok(None);
        };
        let Some(sealed) = self.read("root.key")? else {
            return Ok(None);
        };
        let pkcs8 = unseal(&sealed)?;
        let root = MeshRoot::load(&pkcs8, &cert)?;
        if !machine_sealed(&sealed) {
            // Delta review N2: a key sealed for the user before the machine
            // seal is sealed again the first time it opens, so a headless
            // hub's S4U task can open it after the next reboot. A failure
            // leaves it as it was, to try again next time.
            if let Err(error) = seal(&pkcs8).and_then(|sealed| self.write("root.key", &sealed)) {
                tracing::warn!(%error, "couldn't seal the mesh root for the machine");
            }
        }
        Ok(Some(root))
    }

    fn require_root(&self) -> Result<MeshRoot, MeshError> {
        if let Some(root) = self.root()? {
            return Ok(root);
        }
        Err(if self.is_admin()? {
            MeshError::NoRootKey(
                "this machine is an admin, but still waits for the key that signs machines in: it gets it from another admin as soon as one is in reach".into(),
            )
        } else {
            MeshError::Key(
                "this machine holds no mesh root key: `pu mesh recover` on it makes it an admin"
                    .into(),
            )
        })
    }

    /// Whether this computer can approve a join, or why not.
    pub fn check_may_approve(&self) -> Result<(), MeshError> {
        self.require_root().map(drop)
    }

    /// The root key an admin gives another one that has none (plan A7).
    pub fn root_key(&self) -> Result<RootKey, MeshError> {
        Ok(RootKey::of(self.require_root()?.pkcs8()))
    }

    /// Keep the root key another admin gave this one: the pinned root's, and
    /// only while this computer is an admin.
    pub fn keep_root_key(&self, key: &RootKey, now: i64) -> Result<(), MeshError> {
        let _lock = self.lock()?;
        let pinned = self
            .pinned_root()?
            .ok_or_else(|| MeshError::Key("this machine is not in a mesh".into()))?;
        let root = MeshRoot::load(&key.pkcs8()?, &pinned)?;
        if !self.is_admin()? {
            return Err(MeshError::Policy("this machine is not an admin".into()));
        }
        if !self.holds_root() {
            self.write("root.key", &seal(root.pkcs8())?)?;
            self.audit(now, "keep root key from another admin");
        }
        Ok(())
    }

    /// Delete the root key when the policy in force says this computer is no
    /// admin (any more). Returns whether it did.
    pub fn drop_root_key(&self, now: i64) -> Result<bool, MeshError> {
        let _lock = self.lock()?;
        if !self.holds_root() || self.policy()?.is_none() || self.is_admin()? {
            return Ok(false);
        }
        self.remove("root.key")?;
        self.audit(now, "drop root key: no admin any more");
        Ok(true)
    }

    /// Whether the policy in force makes this computer an admin.
    fn is_admin(&self) -> Result<bool, MeshError> {
        let (Some(me), Some(policy)) = (self.own_member_id(), self.policy()?) else {
            return Ok(false);
        };
        Ok(policy.member(&me).is_some_and(|entry| entry.admin))
    }

    /// The admin set in force, for signing the next policy.
    fn admins(&self) -> Result<SignedAdminSet, MeshError> {
        self.envelope()?
            .map(|envelope| envelope.admins)
            .ok_or_else(|| MeshError::Policy("this machine has no mesh policy".into()))
    }

    pub fn summary(&self, member_spki: &[u8]) -> Result<Option<MeshSummary>, MeshError> {
        let (Some(root), Some(cert)) = (self.pinned_root()?, self.member_cert()?) else {
            return Ok(None);
        };
        let mesh_id = mesh_id_of_root(&root)?;
        let policy = self.policy()?;
        let member_id = super::root::member_id_from_spki(MemberKind::Computer, member_spki);
        let expires_at = x509_parser::parse_x509_certificate(&cert)
            .map(|(_, c)| c.validity().not_after.timestamp())
            .map_err(|e| MeshError::Certificate(e.to_string()))?;
        Ok(Some(MeshSummary {
            name: policy.as_ref().map(|p| p.name.clone()).unwrap_or_default(),
            admin: policy
                .as_ref()
                .and_then(|p| p.member(&member_id))
                .is_some_and(|entry| entry.admin),
            founding: policy.as_ref().is_some_and(|p| p.is_founding(&member_id)),
            root_key: self.holds_root(),
            added_admins: policy.as_ref().is_some_and(Policy::names_added_admins),
            policy_version: policy.map(|p| p.version).unwrap_or_default(),
            cert_expires_at: expires_at,
            root_fingerprint: fingerprint(&root),
            mesh_id,
            member_id,
        }))
    }

    fn refuse_if_member(&self) -> Result<(), MeshError> {
        if let Some(root) = self.pinned_root()? {
            return Err(MeshError::Key(format!(
                "this machine is already in mesh {}: run `pu mesh leave` first",
                mesh_id_of_root(&root)?
            )));
        }
        Ok(())
    }

    /// `pu mesh create`: a new root and recovery key, this computer's
    /// certificate as its first admin, the admin set naming it, and the
    /// initial policy, named `mesh_name` or else after this computer.
    /// Returns the summary and the paper recovery key, which is never stored.
    /// A create run again on the mesh it made (still at its first policy,
    /// with this computer its only member) makes it again, with a new key.
    pub fn create(
        &self,
        member_name: &str,
        mesh_name: Option<&str>,
        now: i64,
    ) -> Result<(MeshSummary, String), MeshError> {
        let _lock = self.lock()?;
        let key = self.key()?;
        let member_spki = key.public_key_spki().to_vec();
        let mesh_name = mesh_name.unwrap_or(member_name);
        crate::mesh::join::check_member_name(member_name)?;
        if self.untouched_create(&member_spki)? {
            for name in MEMBERSHIP {
                self.remove(name)?;
            }
        }
        self.refuse_if_member()?;
        let root = MeshRoot::generate()?;
        let paper = root.paper_key()?;
        let recovery = root
            .recovery()
            .ok_or_else(|| MeshError::Key("the new root has no recovery key".into()))?;
        let cert = root.issue(MemberKind::Computer, &member_spki)?;
        let member = verify_member(root.cert_der(), &cert, root.mesh_id(), now)?;
        let admins = AdminSet {
            mesh_id: root.mesh_id().to_string(),
            epoch: 1,
            admins: vec![AdminKey::of(&member_spki)],
        }
        .sign(recovery)?;
        let policy = Policy::initial(
            root.mesh_id(),
            mesh_name,
            RosterEntry {
                id: member.member_id.clone(),
                kind: MemberKind::Computer,
                name: member_name.to_string(),
                cert_serial: member.serial.clone(),
                admin: true,
                cert_not_after: Some(member.expires_at),
            },
            now,
        );
        let envelope = policy.sign(key.as_ref(), &admins)?;
        self.commit(&[
            ("root.key", seal(root.pkcs8())?),
            ("member.pem", pem("CERTIFICATE", &cert).into_bytes()),
            ("policy.json", envelope_bytes(&envelope)?),
            ("root.pem", root.cert_pem().into_bytes()),
        ])?;
        self.remove(joining::JOINING)?;
        self.audit(
            now,
            &format!("create mesh={} admin={}", root.mesh_id(), member.member_id),
        );
        let summary = self
            .summary(&member_spki)?
            .ok_or_else(|| MeshError::Key("the new mesh was not stored".into()))?;
        Ok((summary, paper))
    }

    /// Whether this computer holds a mesh a create made and nothing since.
    fn untouched_create(&self, member_spki: &[u8]) -> Result<bool, MeshError> {
        let (true, Some(policy)) = (self.holds_root(), self.policy()?) else {
            return Ok(false);
        };
        let me = super::root::member_id_from_spki(MemberKind::Computer, member_spki);
        Ok(policy.version == 1
            && policy.admin_epoch == 1
            && policy.members.len() == 1
            && policy.members[0].id == me)
    }

    fn write_envelope(&self, envelope: &Envelope) -> Result<(), MeshError> {
        // A machine never holds a policy it would refuse from another.
        let root = self
            .pinned_root()?
            .ok_or_else(|| MeshError::Policy("this machine is not in a mesh".into()))?;
        envelope.verify(&root, &mesh_id_of_root(&root)?)?;
        // Applied or revoked here: `write` forgets what was verified (A4).
        self.write("policy.json", &envelope_bytes(envelope)?)
    }

    /// C46 and V8 on an admin: sign a joining member's certificate and add it
    /// to the roster with `grants` (each `from` the member; none leaves a
    /// machine with the mesh's machine default), in one policy version. The
    /// request's proof is checked here, whoever held it.
    pub fn approve_member(
        &self,
        request: &SignedJoinRequest,
        grants: Vec<Grant>,
        now: i64,
    ) -> Result<(JoinBundle, RosterEntry), MeshError> {
        for grant in &grants {
            if grant.from != request.request.member_id {
                return Err(MeshError::Request(
                    "a joining member's grants are from that member".into(),
                ));
            }
            super::policy::check_grant(grant)?;
        }
        // Its clock was checked when it arrived; it may wait a day (C46).
        let (request, spki) = request.verify_held(now, PENDING_TTL)?;
        let _lock = self.lock()?;
        let root = self.require_root()?;
        let mut policy = self.current_policy()?.next(now);
        // Names pick a member for `pu mesh revoke <name>`, so one name is
        // one member.
        if let Some(holder) = name_holder(&policy, &request.name, &request.member_id) {
            return Err(MeshError::Request(format!(
                "the name {:?} is taken by {}: join with another name",
                request.name, holder.id
            )));
        }
        if policy
            .revoked
            .iter()
            .any(|r| r.id.as_deref() == Some(request.member_id.as_str()))
        {
            return Err(MeshError::Request(format!(
                "{} is revoked; it must join with a new key",
                request.member_id
            )));
        }
        // B2 (ruling 34): the Secure Enclave key rides in the certificate,
        // and the member ID is its.
        let cert = match request.se_spki()? {
            Some(se_spki) => root.issue_device(&spki, &se_spki)?,
            None => root.issue(request.kind, &spki)?,
        };
        let member = verify_member(root.cert_der(), &cert, root.mesh_id(), now)?;
        if member.member_id != request.member_id {
            return Err(MeshError::Request(
                "the member ID is not derived from its key".into(),
            ));
        }
        let admin = policy
            .member(&member.member_id)
            .is_some_and(|entry| entry.admin);
        let entry = RosterEntry {
            id: member.member_id.clone(),
            kind: request.kind,
            name: request.name.clone(),
            cert_serial: member.serial.clone(),
            admin,
            cert_not_after: Some(member.expires_at),
        };
        policy.members.retain(|existing| existing.id != entry.id);
        policy.members.push(entry.clone());
        // An approval signed again (a retry) adds no copy of its grants.
        for grant in grants {
            if !policy.grants.contains(&grant) {
                policy.grants.push(grant);
            }
        }
        let envelope = self.publish(policy, now)?;
        self.audit(
            now,
            &format!(
                "sign member={} kind={} name={:?}",
                entry.id,
                entry.kind.as_str(),
                entry.name
            ),
        );
        Ok((
            JoinBundle {
                member_cert_pem: pem("CERTIFICATE", &cert),
                root_cert_pem: root.cert_pem(),
                policy_envelope: envelope,
            },
            entry,
        ))
    }

    /// The policy in force, to sign the next one from.
    ///
    /// It leaves out every member revoked beside it. With a conflicting
    /// policy known (V9) it starts from the highest version among them, so
    /// what is signed next replaces them all.
    fn current_policy(&self) -> Result<Policy, MeshError> {
        let mut policy = self
            .policy()?
            .ok_or_else(|| MeshError::Policy("this machine has no mesh policy".into()))?;
        // A rival admin set isn't settled by a version, so it must not raise
        // ours: one removed admin could push it past what others accept.
        if let Some(conflict) = self.conflict()?
            && !conflict.recovery
        {
            policy.version = policy.version.max(conflict.rank.version);
        }
        let gone: Vec<String> = policy
            .members
            .iter()
            .filter(|m| !m.admin && policy.is_revoked(&m.id, &m.cert_serial))
            .map(|m| m.id.clone())
            .collect();
        policy.members.retain(|m| !gone.contains(&m.id));
        policy
            .grants
            .retain(|g| !gone.contains(&g.from) && !gone.contains(&g.to));
        if policy.hub.as_ref().is_some_and(|hub| gone.contains(hub)) {
            policy.hub = None;
        }
        Ok(policy)
    }

    /// The policy in conflict with the one in force, until a policy that
    /// replaces both is signed: a newer one with its revocations, or a
    /// newer admin set.
    pub fn conflict(&self) -> Result<Option<Conflict>, MeshError> {
        let Some(bytes) = self.read(CONFLICT)? else {
            return Ok(None);
        };
        let conflict: Conflict = serde_json::from_slice(&bytes)
            .map_err(|e| MeshError::Policy(format!("{CONFLICT}: {e}")))?;
        let Some((_, signed)) = self.signed()? else {
            return Ok(None);
        };
        let settled = signed.admin_epoch > conflict.rank.admin_epoch
            || (!conflict.recovery
                && signed.version > conflict.rank.version
                && conflict
                    .revoked
                    .iter()
                    .all(|r| lists_revocation(&signed.revoked, r)));
        Ok((!settled).then_some(conflict))
    }

    /// What another side of a conflict the recovery key settles says of the
    /// admins (plan A24): those only it has, and those here it removed.
    pub fn rival_admins(&self) -> Result<Vec<MeshAdmin>, MeshError> {
        let Some(policy) = self.policy()? else {
            return Ok(Vec::new());
        };
        let me = self.own_member_id().unwrap_or_default();
        let mut admins = self.settling(&policy, &me)?.asked;
        admins.retain(|a| a.rival_name.is_some() || a.removed_there.is_some());
        Ok(admins)
    }

    /// The names of the ordinary members another side of such a conflict
    /// removed and that are still in the mesh here: whoever signed that is no
    /// admin here (V9), and the recovery key doesn't ask about them. Not this
    /// machine, which it does ask about.
    pub fn removed_elsewhere(&self) -> Result<Vec<String>, MeshError> {
        let (Some(policy), Some(conflict)) = (self.policy()?, self.conflict()?) else {
            return Ok(Vec::new());
        };
        let me = self.own_member_id().unwrap_or_default();
        let still_here = policy.members.iter().filter(|member| {
            conflict.recovery
                && !member.admin
                && member.id != me
                && !policy.is_revoked(&member.id, &member.cert_serial)
                && removal(&conflict.removed, member).is_some()
        });
        Ok(still_here.map(|member| member.name.clone()).collect())
    }

    /// Whom the recovery key asks about on `me`, with `policy` in force. An
    /// admin only another side has is left out when this side removed it.
    fn settling(&self, policy: &Policy, me: &str) -> Result<Settling, MeshError> {
        let mut asked = MeshAdmin::all(policy);
        asked.retain(|admin| admin.member_id != me);
        let Some(conflict) = self.conflict()?.filter(|conflict| conflict.recovery) else {
            return Ok(Settling {
                asked,
                ..Settling::default()
            });
        };
        let ours = self
            .signed()?
            .map(|(envelope, signed)| admins::held(&signed, &envelope.beside).revoked)
            .unwrap_or_default();
        let here = asked.iter().map(|admin| &admin.member_id);
        let mut seen: BTreeSet<String> = here.cloned().chain([me.to_string()]).collect();
        let mut rivals = conflict.admins;
        rivals.retain(|rival| {
            let entry = &rival.entry;
            let gone = policy.is_revoked(&entry.id, &entry.cert_serial)
                && (removal(&ours, entry).is_some() || removal(&conflict.removed, entry).is_none());
            !gone && seen.insert(entry.id.clone())
        });
        let own = policy.member(me).filter(|entry| {
            !policy.is_revoked(&entry.id, &entry.cert_serial)
                && removal(&conflict.removed, entry).is_some()
        });
        asked.extend(own.map(|entry| MeshAdmin::of(policy, &entry.id)));
        let mut entries: Vec<RosterEntry> = asked
            .iter()
            .filter_map(|admin| policy.member(&admin.member_id).cloned())
            .collect();
        entries.extend(rivals.iter().map(|rival| rival.entry.clone()));
        let removed: Vec<(RosterEntry, Revoked)> = entries
            .into_iter()
            .filter_map(|entry| {
                let revoked = removal(&conflict.removed, &entry)?.clone();
                Some((entry, revoked))
            })
            .collect();
        asked.extend(rivals.iter().map(RivalAdmin::shown));
        for admin in &mut asked {
            let there = removed.iter().any(|(entry, _)| entry.id == admin.member_id);
            admin.removed_there = there.then_some(true);
        }
        Ok(Settling {
            asked,
            rivals,
            removed,
        })
    }

    /// Once per start: a conflict of admin sets noted before v0.19 doesn't
    /// say who the other side's admins are. Forget which policies it was, so
    /// they are asked for and noted again.
    pub fn hear_rivals_again(&self) -> Result<(), MeshError> {
        let _lock = self.lock()?;
        let Some(mut conflict) = self.conflict()? else {
            return Ok(());
        };
        if !conflict.recovery || !conflict.admins.is_empty() {
            return Ok(());
        }
        conflict.digests.clear();
        conflict.untrusted.clear();
        self.write_conflict(&conflict)
    }

    fn write_conflict(&self, conflict: &Conflict) -> Result<(), MeshError> {
        let bytes = serde_json::to_vec_pretty(conflict)
            .map_err(|e| MeshError::Policy(format!("{CONFLICT}: {e}")))?;
        self.write(CONFLICT, &bytes)
    }

    /// Take note of `envelope`, which [`Self::apply`] refused, of this epoch.
    ///
    /// Every entry in it that proves itself is in force here at once, beside
    /// the policy held (A4). It is also noted as a conflict when neither
    /// policy replaces the other. In a mesh without added admins entries
    /// don't prove themselves, so its revocations take effect only when its
    /// signer is an admin here, and never one naming a founding admin (that
    /// takes the recovery key), nor any admin when the admin sets differ: a
    /// rival set of this epoch may still list one that was removed. Notes add up until a signature settles them.
    ///
    /// Returns the revocations new here, or `None` when it is no conflict and
    /// says nothing new, is already noted, or adds nothing to a full list
    /// (one dropped from it would otherwise be news again each time it came).
    pub fn note_conflict(&self, envelope: &Envelope) -> Result<Option<Vec<Revoked>>, MeshError> {
        let _lock = self.lock()?;
        let (Some(root), Some((own, signed)), Some(in_force)) =
            (self.pinned_root()?, self.signed()?, self.policy()?)
        else {
            return Ok(None);
        };
        let theirs = envelope.verify(&root, &mesh_id_of_root(&root)?)?;
        if theirs.admin_epoch != signed.admin_epoch {
            return Ok(None);
        }
        let recovery = !Founders::of(&own.admins)?.same(&Founders::of(&envelope.admins)?);
        let mut trusted = in_force
            .member(&envelope.signer)
            .is_some_and(|m| m.admin && !in_force.is_revoked(&m.id, &m.cert_serial));
        let mut learned = false;
        if !recovery {
            let (heard, signer_is_admin) =
                admins::hear(&own, &self.carried()?, &signed, envelope, &theirs)?;
            trusted = signer_is_admin;
            learned = heard.digest()? != own.digest()?;
            if learned {
                self.write_envelope(&heard)?;
            }
        }
        // What this machine enforces that it didn't before.
        let news = |store: &Self| -> Result<Vec<Revoked>, MeshError> {
            let now = store.policy()?.map(|p| p.revoked).unwrap_or_default();
            Ok(now
                .into_iter()
                .filter(|entry| !lists_revocation(&in_force.revoked, entry))
                .collect())
        };
        let nothing = |store: &Self| Ok(if learned { Some(news(store)?) } else { None });
        let digest = envelope.digest()?;
        let added = signed.names_added_admins() || theirs.names_added_admins();
        if envelope.policy == own.policy
            // At the full step, the version past both would be refused as
            // a jump by every machine still at the lower one, unless a
            // founding admin signs it in a mesh with added ones.
            || (!added && theirs.version.abs_diff(signed.version) >= MAX_VERSION_STEP)
        {
            return nothing(self);
        }
        let known = self.conflict()?;
        if known.as_ref().is_some_and(|known| known.lists(&digest)) {
            return nothing(self);
        }
        // Those with no maker's name.
        let revoked: Vec<Revoked> = theirs
            .revoked
            .iter()
            .filter(|entry| trusted && !names_an_admin(&in_force, entry, !recovery))
            .filter(|entry| recovery || entry.by.is_none())
            .map(Revoked::unsigned)
            .collect();
        let lost = match theirs.version.cmp(&signed.version) {
            std::cmp::Ordering::Equal => true,
            std::cmp::Ordering::Less => revoked
                .iter()
                .any(|r| !lists_revocation(&signed.revoked, r)),
            // It was refused: for a revocation it drops, its signer or its
            // version. Noted, it isn't asked for again, and its holder is
            // sent ours.
            std::cmp::Ordering::Greater => {
                added
                    || signed
                        .revoked
                        .iter()
                        .any(|r| !lists_revocation(&theirs.revoked, r))
            }
        };
        if !lost && !recovery {
            return nothing(self);
        }
        let new: Vec<Revoked> = revoked
            .iter()
            .filter(|entry| !lists_revocation(&in_force.revoked, entry))
            .cloned()
            .collect();
        let mut carried = self.carried()?;
        carried.extend(new.iter().cloned());
        // The revocations first: a stop between the two loses only the note,
        // which the next exchange makes again.
        self.write_carried(&carried)?;
        // What a machine that is no admin here signed raises no version.
        let counts = trusted || recovery;
        let mut conflict = known.unwrap_or_else(|| Conflict {
            signer: envelope.signer.clone(),
            rank: if counts { theirs.rank() } else { signed.rank() },
            digests: Vec::new(),
            untrusted: Vec::new(),
            revoked: Vec::new(),
            recovery: false,
            admins: Vec::new(),
            removed: Vec::new(),
        });
        let higher = counts && theirs.rank() > conflict.rank;
        if higher {
            conflict.signer = envelope.signer.clone();
            conflict.rank = theirs.rank();
        }
        let list = if trusted {
            &mut conflict.digests
        } else {
            &mut conflict.untrusted
        };
        let full = list.len() >= MAX_RIVALS;
        if full {
            list.remove(0);
        }
        list.push(digest);
        for entry in revoked {
            if !lists_revocation(&conflict.revoked, &entry) {
                conflict.revoked.push(entry);
            }
        }
        conflict.recovery |= recovery;
        if recovery {
            let mut there = theirs.clone();
            Founders::of(&envelope.admins)?.in_force(&mut there, &envelope.beside);
            let set = &envelope.admins.sig;
            let newer = |a: &RivalAdmin| a.set == *set && a.version > theirs.version;
            if !conflict.admins.iter().any(newer) {
                conflict.admins.retain(|admin| admin.set != *set);
                conflict.admins.extend(RivalAdmin::all(envelope, &there)?);
            }
            let rivals = conflict.admins.iter().map(|admin| &admin.entry);
            let known: Vec<&RosterEntry> = signed.members.iter().chain(rivals).collect();
            for entry in &there.revoked {
                if known.iter().any(|member| revokes(entry, member))
                    && !lists_revocation(&conflict.removed, entry)
                {
                    conflict.removed.push(entry.unsigned());
                }
            }
        }
        self.write_conflict(&conflict)?;
        let worth_saying = learned || !full || !new.is_empty() || (trusted && higher);
        let new = news(self)?;
        Ok(worth_saying.then_some(new))
    }

    /// `policy` signed with this computer's machine key under the admin set
    /// in force, applied nowhere (an admin handing a policy on by hand, and
    /// tests).
    pub fn sign(&self, policy: &Policy) -> Result<Envelope, MeshError> {
        policy.sign(self.key()?.as_ref(), &self.admins()?)
    }

    /// Sign `policy` with this computer's machine key under the admin set
    /// in force, and apply it here.
    fn publish(&self, policy: Policy, now: i64) -> Result<Envelope, MeshError> {
        self.publish_under(policy, &self.admins()?, false, now)
    }

    /// Every policy this computer signs over another is signed here. The
    /// past releases' preset grants it carries over become today's presets
    /// ([`super::policy::upgrade_preset_grants`]), audited by grant, so an
    /// admin whose other machines are gone needs no signature of its own
    /// for them. A grant new in `policy` is signed as it was asked for.
    ///
    /// When the policy would be too large and the change is a `removal`, that
    /// is kept beside the one in force, which stays: no limit on a policy
    /// blocks a removal.
    fn publish_under(
        &self,
        mut policy: Policy,
        admins: &SignedAdminSet,
        removal: bool,
        now: i64,
    ) -> Result<Envelope, MeshError> {
        let held = self.current_policy()?.grants;
        let mut upgraded = Vec::new();
        for grant in policy.grants.iter_mut().filter(|g| held.contains(g)) {
            let today = super::policy::upgrade_preset_grants(std::slice::from_ref(grant));
            if let Some(today) = today.and_then(|grants| grants.into_iter().next()) {
                upgraded.push(format!("{}->{}", today.from, today.to));
                *grant = today;
            }
        }
        if !upgraded.is_empty() {
            self.audit(
                now,
                &format!("upgrade past releases' preset grants {upgraded:?}"),
            );
        }
        let key = self.key()?;
        let founders = Founders::of(admins)?;
        let known = self
            .signed()?
            .map(|(held, cached)| admins::held(&cached, &held.beside))
            .unwrap_or_default();
        let left = founders.settle(&mut policy, &known, key.as_ref())?;
        let mut envelope = policy.sign(key.as_ref(), admins)?;
        match founders.fits(&policy, &envelope.policy, &envelope.signer) {
            Ok(()) => envelope.beside = founders.left_out(&policy, left),
            // The removal is in force on its own word, and travels.
            Err(refused) if removal => {
                let held = self.signed()?;
                let Some((mut held, cached)) = held.filter(|(held, _)| held.admins == *admins)
                else {
                    return Err(refused);
                };
                held.beside = founders
                    .hold(&cached, &held.beside, &policy, &envelope.signer)
                    .ok_or(refused)?;
                envelope = held;
            }
            Err(refused) => return Err(refused),
        }
        self.write_envelope(&envelope)?;
        Ok(envelope)
    }

    /// An approved join: pin the bundle's root and store this
    /// computer's certificate and the policy, all checked first.
    ///
    /// `inviter` is the member that made the code and the addresses this
    /// machine reached it at, kept as `pu mesh peer add` would keep them
    /// when the policy lists that member: with no hub and no discovery,
    /// nothing else says where any member is. They are written before the
    /// membership, so a machine that is a member always has them.
    pub fn join(
        &self,
        bundle: &JoinBundle,
        member_spki: &[u8],
        inviter: Option<(&str, &[String])>,
        now: i64,
    ) -> Result<MeshSummary, MeshError> {
        let _lock = self.lock()?;
        self.refuse_if_member()?;
        let root = from_pem("CERTIFICATE", &bundle.root_cert_pem)?;
        let cert = from_pem("CERTIFICATE", &bundle.member_cert_pem)?;
        let mesh_id = mesh_id_of_root(&root)?;
        let member = verify_member(&root, &cert, &mesh_id, now)?;
        if member.spki != member_spki {
            return Err(MeshError::Certificate(
                "the certificate is for another key".into(),
            ));
        }
        let policy = bundle.policy_envelope.verify(&root, &mesh_id)?;
        // The policy a machine signs as it stops being an admin is good for
        // the others, but it lets nobody in.
        let signer = policy.member(&bundle.policy_envelope.signer);
        if !signer.is_some_and(|member| member.admin) {
            return Err(MeshError::Policy(format!(
                "{} is not an admin",
                bundle.policy_envelope.signer
            )));
        }
        let envelope = Envelope {
            beside: Entries::default(),
            ..bundle.policy_envelope.clone()
        };
        let peers_before = self.read("peers.json")?;
        if let Some((via, addresses)) = inviter
            && policy.member(via).is_some()
        {
            let mut file = self.peers_file()?;
            for address in addresses {
                match peer_address(address) {
                    Ok(address) => keep_address(&mut file, via, address),
                    Err(error) => {
                        tracing::warn!(%error, "an address of the machine that made the code was not kept")
                    }
                }
            }
            self.write_peers(&file)?;
        }
        if let Err(error) = self.commit(&[
            ("member.pem", pem("CERTIFICATE", &cert).into_bytes()),
            ("policy.json", envelope_bytes(&envelope)?),
            ("root.pem", pem("CERTIFICATE", &root).into_bytes()),
        ]) {
            match peers_before {
                Some(bytes) => self.write("peers.json", &bytes)?,
                None => self.remove("peers.json")?,
            }
            return Err(error);
        }
        self.remove(joining::JOINING)?;
        self.audit(
            now,
            &format!("join mesh={mesh_id} member={}", member.member_id),
        );
        self.summary(member_spki)?
            .ok_or_else(|| MeshError::Key("the membership was not stored".into()))
    }

    /// `pu mesh leave`: forget the certificate, pin, policy and local
    /// restrictions; the machine key stays. A computer holding the root must
    /// say so with `forget_root`, since the mesh may have no other admin.
    pub fn leave(&self, forget_root: bool, now: i64) -> Result<(), MeshError> {
        let _lock = self.lock()?;
        if self.read("root.key")?.is_some() && !forget_root {
            return Err(MeshError::Key(
                "this machine holds the mesh root: keep the recovery key or add another admin, then leave with --forget-root".into(),
            ));
        }
        for name in [
            "root.key",
            "member.pem",
            "policy.json",
            CARRIED,
            CONFLICT,
            "local.json",
            "peers.json",
            "root.pem",
            joining::JOINING,
        ] {
            self.remove(name)?;
        }
        self.pending_clear_locked()?;
        self.audit(now, "leave");
        Ok(())
    }

    /// Apply a policy from an admin: verified against the pin and newer
    /// than the applied one (a rollback is refused). Within an admin set
    /// nothing in force is lost: what it doesn't list stays beside it, or it
    /// is refused ([`super::admins`]). A newer admin set, which the recovery
    /// key signed, is applied even when it misses some of the revocations
    /// in force here (delta review N1: refusing it let an admin being
    /// removed keep its removal out by racing in revocations, and left an
    /// offline recover's epoch accepted nowhere). Those are carried in
    /// `revoked.json` and stay in force, except one naming a member of the
    /// new admin set, which the recovery key outranks.
    pub fn apply(&self, envelope: &Envelope) -> Result<Applied, MeshError> {
        let _lock = self.lock()?;
        let root = self
            .pinned_root()?
            .ok_or_else(|| MeshError::Policy("this machine is not in a mesh".into()))?;
        let mesh_id = mesh_id_of_root(&root)?;
        let own = self
            .envelope()?
            .ok_or_else(|| MeshError::Policy("this machine has no mesh policy".into()))?;
        let in_force = self
            .policy()?
            .ok_or_else(|| MeshError::Policy("this machine has no mesh policy".into()))?;
        let (envelope, policy) = admins::take(&root, &mesh_id, &own, &self.carried()?, envelope)?;
        let carried = admins::carried_past(&in_force, &self.carried()?, &policy);
        // Carried first: a stop between the two leaves the old policy with
        // revocations that were in force with it anyway.
        self.write_carried(&carried)?;
        self.write_envelope(&envelope)?;
        let now = self.policy()?.map(|p| p.revoked).unwrap_or_default();
        Ok(Applied {
            version: policy.version,
            newly_revoked: now
                .into_iter()
                .filter(|entry| !lists_revocation(&in_force.revoked, entry))
                .collect(),
        })
    }

    /// `pu mesh hub set|on|off` on an admin (C33 Rev 2.7): the next policy
    /// naming `member` (an ID, or a name one computer alone has) the hub and
    /// `addresses` where members link to it, applied here. `None` turns hub
    /// mode off and clears the addresses.
    pub fn set_hub(
        &self,
        member: Option<&str>,
        addresses: Vec<String>,
        now: i64,
    ) -> Result<Envelope, MeshError> {
        let _lock = self.lock()?;
        let mut policy = self.current_policy()?.next(now);
        let hub = match member {
            None => None,
            Some(member) => {
                let matches: Vec<&RosterEntry> = policy
                    .members
                    .iter()
                    .filter(|entry| entry.id == member || entry.name == member)
                    .collect();
                let entry = match matches.as_slice() {
                    [entry] => *entry,
                    [] => {
                        return Err(MeshError::Policy(format!("no member is called {member:?}")));
                    }
                    _ => {
                        return Err(MeshError::Policy(format!(
                            "{member:?} names more than one member; use its ID"
                        )));
                    }
                };
                if entry.kind != MemberKind::Computer {
                    return Err(MeshError::Policy("only a machine can be the hub".into()));
                }
                if policy.is_revoked(&entry.id, &entry.cert_serial) {
                    return Err(MeshError::Policy(
                        "a revoked member cannot be the hub".into(),
                    ));
                }
                Some(entry.id.clone())
            }
        };
        let addresses = match &hub {
            None => Vec::new(),
            Some(_) => check_hub_addresses(addresses)?,
        };
        self.audit(
            now,
            &format!(
                "hub member={} addresses={addresses:?}",
                hub.as_deref().unwrap_or("-")
            ),
        );
        policy.hub = hub;
        policy.hub_addresses = addresses;
        self.publish(policy, now)
    }

    /// `pu mesh rename` on an admin (MESH-NAME.1): the next policy with
    /// `member`'s (an ID, or a name one member alone has) roster name set
    /// to `name`, applied here. The name follows the join rules and is one
    /// member's: no other entry may hold it, in any case. Nothing else in
    /// the policy changes; the same name answers the current policy, not
    /// re-signed, unless a policy conflict is waiting for a signature (V9).
    pub fn rename(&self, member: &str, name: &str, now: i64) -> Result<Envelope, MeshError> {
        let name = name.trim();
        super::join::check_member_name(name)?;
        let _lock = self.lock()?;
        let current = self.current_policy()?;
        let entry = current.resolve_member(member, "rename")?;
        let id = entry.id.clone();
        if entry.name == name && self.conflict()?.is_none() {
            return self
                .envelope()?
                .ok_or_else(|| MeshError::Policy("this machine has no mesh policy".into()));
        }
        if let Some(holder) = name_holder(&current, name, &id) {
            return Err(MeshError::Request(format!(
                "the name {name:?} is taken by {} ({})",
                holder.name, holder.id
            )));
        }
        let mut policy = current.next(now);
        for entry in &mut policy.members {
            if entry.id == id {
                entry.name = name.to_string();
            }
        }
        let envelope = self.publish(policy, now)?;
        self.audit(now, &format!("rename member={id} name={name}"));
        Ok(envelope)
    }

    /// `pu mesh grant` on an admin.
    pub fn grant(&self, grant: Grant, now: i64) -> Result<Envelope, MeshError> {
        super::policy::check_grant(&grant)?;
        let _lock = self.lock()?;
        let mut policy = self.current_policy()?.next(now);
        self.audit(
            now,
            &format!(
                "grant from={} to={} ops={:?}",
                grant.from, grant.to, grant.ops
            ),
        );
        policy.grants.push(grant);
        self.publish(policy, now)
    }

    /// This computer's member ID, from its machine key.
    pub fn own_member_id(&self) -> Option<String> {
        self.key().ok().map(|key| member_id_of(key.as_ref()))
    }

    /// On an admin holding the newest policy (the daemon decides when): the
    /// next policy with nothing changed but past releases' preset grants, signed
    /// as today's presets like in any policy signed here (`publish_under`).
    /// It spreads like any newer policy. `None` on a computer that isn't an
    /// admin, holds no mesh, or has no past release's preset grant: nothing is
    /// signed, so running it again changes nothing.
    ///
    /// Two admins may do this at the same time, so it depends on nothing but
    /// the policy it starts from: it keeps that policy's `issued_at`, and
    /// both sign the same policy, not two in conflict. While a conflict is
    /// noted here (V9) the two start from different ones, so this waits for
    /// the signature that settles it.
    pub fn upgrade_preset_grants(&self, now: i64) -> Result<Option<Envelope>, MeshError> {
        let Some(me) = self.own_member_id() else {
            return Ok(None);
        };
        let _lock = self.lock()?;
        let policy = self.policy()?;
        let entry = policy.as_ref().and_then(|policy| policy.member(&me));
        if !entry.is_some_and(|entry| entry.admin) {
            return Ok(None);
        }
        if self.conflict()?.is_some() {
            return Ok(None);
        }
        let current = self.current_policy()?;
        if super::policy::upgrade_preset_grants(&current.grants).is_none() {
            return Ok(None);
        }
        self.publish(current.next(current.issued_at), now).map(Some)
    }

    /// Take back an approval that never reached its holder (#578 code review
    /// 3): `member_id` goes back to what it was in `before`, the policy the
    /// approval was signed over (a machine that came back keeps its roster
    /// entry and grants; a new member goes). Only while the roster still has
    /// `serial`; `None` when it doesn't.
    pub fn withdraw_member(
        &self,
        member_id: &str,
        serial: &str,
        before: &Policy,
        now: i64,
    ) -> Result<Option<Envelope>, MeshError> {
        let _lock = self.lock()?;
        let current = self.current_policy()?;
        if current
            .member(member_id)
            .is_none_or(|entry| entry.cert_serial != serial)
        {
            return Ok(None);
        }
        let mut policy = current.next(now);
        policy.members.retain(|entry| entry.id != member_id);
        policy.members.extend(before.member(member_id).cloned());
        // The approval signed a past release's preset grant it had as today's.
        let today = super::policy::upgrade_preset_grants(&before.grants).unwrap_or_default();
        policy.grants.retain(|grant| {
            grant.from != member_id || before.grants.contains(grant) || today.contains(grant)
        });
        self.audit(now, &format!("withdraw member={member_id} serial={serial}"));
        self.publish(policy, now).map(Some)
    }

    /// `pu mesh ungrant` on an admin: the next policy without the matching
    /// grants (`policy::ungrant`), applied here. The roster and the
    /// revocation list are never touched. Nothing matching is a no-op: the
    /// current policy, not re-signed.
    pub fn ungrant(
        &self,
        from: &str,
        to: &str,
        ops: Option<&[String]>,
        projects: Option<&[String]>,
        now: i64,
    ) -> Result<Envelope, MeshError> {
        // `projects: []` means unscoped grants only (ruling 18); `ops: []`
        // names nothing.
        if ops.is_some_and(<[String]>::is_empty) {
            return Err(MeshError::Policy(
                "name at least one op, or leave the list out".into(),
            ));
        }
        let _lock = self.lock()?;
        let current = self.current_policy()?;
        let grants = super::policy::ungrant(&current.grants, from, to, ops, projects);
        if grants == current.grants {
            return self
                .envelope()?
                .ok_or_else(|| MeshError::Policy("this machine has no mesh policy".into()));
        }
        let mut policy = current.next(now);
        policy.grants = grants;
        self.audit(
            now,
            &format!("ungrant from={from} to={to} ops={ops:?} projects={projects:?}"),
        );
        self.publish(policy, now)
    }

    /// `MeshUngrant { exact }` on an admin (Rev 2.8.4 ruling 19): the next
    /// policy without the one grant equal to `exact` (`MeshGrant` appends,
    /// so grants between a pair can overlap), applied here. `None` when no
    /// grant is equal: nothing is signed.
    pub fn ungrant_exact(&self, exact: &Grant, now: i64) -> Result<Option<Envelope>, MeshError> {
        let _lock = self.lock()?;
        let current = self.current_policy()?;
        let Some(at) = current.grants.iter().position(|grant| grant == exact) else {
            return Ok(None);
        };
        let mut policy = current.next(now);
        policy.grants.remove(at);
        self.audit(
            now,
            &format!(
                "ungrant exact from={} to={} ops={:?} projects={:?} expires_at={:?}",
                exact.from, exact.to, exact.ops, exact.projects, exact.expires_at
            ),
        );
        self.publish(policy, now).map(Some)
    }

    /// `pu mesh revoke` on an admin: the next policy, with the member's
    /// certificate revoked and its role ended, applied here. The room a
    /// founding admin's word for others' revocations takes is never freed
    /// within an epoch (`admins::settle`). Returns the envelope to distribute
    /// and the revocation. `member` is an ID or a name only one member has.
    /// Revoking a founding admin takes the paper recovery key (`with_key`),
    /// which starts a new epoch whatever `member` is ([`Self::new_epoch`]).
    /// An added admin goes like any other member.
    pub fn revoke(
        &self,
        member: &str,
        reason: &str,
        with_key: Option<&WithRecoveryKey<'_>>,
        now: i64,
    ) -> Result<(Envelope, Revoked), MeshError> {
        let _lock = self.lock()?;
        let mut policy = self.current_policy()?.next(now);
        let entry = policy.resolve_member(member, "revoke")?.clone();
        let (admins, root) = match with_key {
            Some(with_key) => {
                let (admins, root) = self.new_epoch(&mut policy, with_key, Some(&entry.id))?;
                (admins, Some(root))
            }
            None if policy.is_founding(&entry.id) => {
                return Err(MeshError::RecoveryKeyNeeded(format!(
                    "{} made the mesh or became an admin with the recovery key. Removing it takes that key.",
                    entry.name
                )));
            }
            None => {
                // Its role ends with it, on a word of its own.
                let admins = self.admins()?;
                let key = self.key()?;
                Founders::of(&admins)?.withdraw(&mut policy, &entry.id, key.as_ref())?;
                (admins, None)
            }
        };
        let revoked = Revoked::new(
            Some(entry.id.clone()),
            Some(entry.cert_serial.clone()),
            now,
            reason,
        );
        take_out(&mut policy, &entry, revoked.clone());
        let envelope = match root {
            Some(root) => self.start_epoch(policy, &admins, &root, true, now)?,
            None => self.publish_under(policy, &admins, true, now)?,
        };
        self.audit(
            now,
            &format!("revoke member={} reason={reason:?}", entry.id),
        );
        Ok((envelope, revoked))
    }

    /// Whether this computer can make another one an admin now, or why not.
    pub fn check_may_add_admin(&self) -> Result<(), MeshError> {
        let policy = self.current_policy()?;
        Founders::of(&self.admins()?)?.may_add(&policy, &member_id_of(self.key()?.as_ref()))
    }

    /// On a founding admin: the next policy with the machine whose key is `spki` an
    /// admin too, on this one's word (A1), applied here. It must be in the
    /// roster. The current policy, not signed again, when it is one already.
    pub fn add_admin(&self, spki: &[u8], now: i64) -> Result<Envelope, MeshError> {
        let _lock = self.lock()?;
        let mut policy = self.current_policy()?.next(now);
        let id = AdminKey::of(spki).id;
        let entry = policy
            .member(&id)
            .ok_or_else(|| MeshError::Policy("that machine isn't in the mesh any more".into()))?;
        if entry.admin {
            return self
                .envelope()?
                .ok_or_else(|| MeshError::Policy("this machine has no mesh policy".into()));
        }
        let key = self.key()?;
        Founders::of(&self.admins()?)?.add(&mut policy, spki, key.as_ref())?;
        let envelope = self.publish(policy, now)?;
        self.audit(now, &format!("add admin={id}"));
        Ok(envelope)
    }

    /// On an admin: the next policy in which `member` (an ID or a name only
    /// one member has), an added admin, is none any more (A12), applied here.
    /// It stays in the mesh with its grants. A founding admin takes the
    /// recovery key. The current policy when it is no admin.
    pub fn stop_admin(&self, member: &str, now: i64) -> Result<Envelope, MeshError> {
        let _lock = self.lock()?;
        let mut policy = self.current_policy()?.next(now);
        let entry = policy.resolve_member(member, "name")?.clone();
        if !entry.admin {
            return self
                .envelope()?
                .ok_or_else(|| MeshError::Policy("this machine has no mesh policy".into()));
        }
        let founders = Founders::of(&self.admins()?)?;
        if founders.contains(&entry.id) {
            return Err(MeshError::RecoveryKeyNeeded(format!(
                "{} made the mesh or became an admin with the recovery key. Only that key ends its role.",
                entry.name
            )));
        }
        let key = self.key()?;
        founders.withdraw(&mut policy, &entry.id, key.as_ref())?;
        let envelope = self.publish_under(policy, &self.admins()?, true, now)?;
        self.audit(now, &format!("stop admin={}", entry.id));
        Ok(envelope)
    }

    /// `policy` in a new epoch, signed by the recovery key (plan A6): this
    /// computer is a founding admin, with those that were and are kept. It
    /// makes the kept added ones admins again, on its own word. `removing`
    /// is on its way out of the mesh. Nothing is written.
    ///
    /// Who stays an admin is the person's to say for each: the key isn't used
    /// for a list that isn't exactly the admins now.
    fn new_epoch(
        &self,
        policy: &mut Policy,
        with_key: &WithRecoveryKey<'_>,
        removing: Option<&str>,
    ) -> Result<(SignedAdminSet, MeshRoot), MeshError> {
        let pinned = self
            .pinned_root()?
            .ok_or_else(|| MeshError::Key("this machine is not in a mesh".into()))?;
        let root = MeshRoot::recover(with_key.paper_key, &pinned)?;
        let recovery = root
            .recovery()
            .ok_or_else(|| MeshError::Recovery("no recovery key".into()))?;
        let key = self.key()?;
        let me = AdminKey::of(key.public_key_spki());
        let Some(own_name) = policy.member(&me.id).map(|entry| entry.name.clone()) else {
            return Err(MeshError::Policy(
                "this machine isn't in the mesh any more".into(),
            ));
        };
        let Settling {
            asked: mut others,
            mut rivals,
            removed,
        } = self.settling(policy, &me.id)?;
        // Another side may have removed this machine: it stays only when that
        // is said, and another one has to let it go.
        let itself = others.iter().any(|admin| admin.member_id == me.id);
        if removing == Some(me.id.as_str()) || (itself && with_key.drop.contains(&me.id)) {
            let alone = others.iter().all(|admin| admin.member_id == me.id);
            return Err(MeshError::Policy(if alone {
                format!("{own_name} is the mesh's only admin: make another machine an admin first")
            } else {
                "a machine can't remove itself with the recovery key: use the key on one that stays"
                    .into()
            }));
        }
        others.retain(|admin| removing != Some(admin.member_id.as_str()));
        let mut said: Vec<&String> = with_key.keep.iter().chain(with_key.drop).collect();
        said.sort();
        let mut asked: Vec<&String> = others.iter().map(|admin| &admin.member_id).collect();
        asked.sort();
        if said != asked {
            let name = |admin: &MeshAdmin| match policy.member(&admin.member_id) {
                Some(member) => member.name.clone(),
                None => admin.rival_name.clone().unwrap_or_default(),
            };
            let names = others.iter().map(name).collect::<Vec<_>>().join(", ");
            // They can be the other side's.
            return Err(MeshError::ConfirmAdmins(others, printable(&names)));
        }

        let current = self.admins()?.unverified()?;
        let mut set = AdminSet {
            epoch: current.epoch + 1,
            ..current
        };
        set.admins
            .retain(|admin| admin.id != me.id && with_key.keep.contains(&admin.id));
        set.admins.push(me);
        // An admin only the other side had stays what it was there, in this
        // roster too.
        rivals.retain(|rival| with_key.keep.contains(&rival.key.id));
        for rival in &rivals {
            // Kept, though a third side removed it.
            policy.revoked.retain(|entry| !revokes(entry, &rival.entry));
            if rival.founding {
                set.admins.push(rival.key.clone());
            }
            if policy.member(&rival.key.id).is_none() {
                let mut entry = rival.entry.clone();
                if name_holder(policy, &entry.name, &entry.id).is_some() {
                    entry.name = entry.id.clone();
                }
                policy.members.push(entry);
            }
        }
        let added = rivals.iter().filter(|rival| !rival.founding);
        // One entry each, though two founding admins may have added it.
        let kept: BTreeSet<Vec<u8>> = policy
            .admins_added
            .iter()
            .filter(|a| with_key.keep.contains(&a.admin.id) && !set.contains(&a.admin.id))
            .map(|addition| &addition.admin)
            .chain(added.map(|rival| &rival.key))
            .filter_map(AdminKey::spki_der)
            .collect();
        let admins = set.sign(recovery)?;
        policy.set_admins(&set);
        // What the other side removed and nobody kept leaves the mesh,
        // whichever side settles it.
        for (entry, theirs) in &removed {
            if with_key.drop.contains(&entry.id) {
                let id = Some(entry.id.clone());
                let serial = Some(entry.cert_serial.clone());
                let revoked = Revoked::new(id, serial, policy.issued_at, &theirs.reason);
                take_out(policy, entry, revoked);
            }
        }
        let founders = Founders::of(&admins)?;
        for spki in kept {
            founders.add(policy, &spki, key.as_ref())?;
        }
        Ok((admins, root))
    }

    /// [`Self::publish_under`] of what [`Self::new_epoch`] made. The root key
    /// is kept first and put back as it was when that fails: an error changed
    /// nothing.
    fn start_epoch(
        &self,
        policy: Policy,
        admins: &SignedAdminSet,
        root: &MeshRoot,
        removal: bool,
        now: i64,
    ) -> Result<Envelope, MeshError> {
        let before = self.read("root.key")?;
        self.write("root.key", &seal(root.pkcs8())?)?;
        let published = self.publish_under(policy, admins, removal, now);
        if published.is_err() {
            match before {
                Some(bytes) => self.write("root.key", &bytes)?,
                None => self.remove("root.key")?,
            }
        }
        published
    }

    /// Whether `paper_key` is this mesh's recovery key: nothing is changed.
    pub fn check_recovery_key(&self, paper_key: &str) -> Result<(), MeshError> {
        let pinned = self
            .pinned_root()?
            .ok_or_else(|| MeshError::Key("this machine is not in a mesh".into()))?;
        MeshRoot::recover(paper_key, &pinned).map(drop)
    }

    /// `pu mesh recover`: this computer becomes a founding admin in a new
    /// epoch ([`Self::new_epoch`]) and keeps the root key, to issue
    /// certificates. The recovery key is used once and never stored.
    pub fn recover(&self, with_key: &WithRecoveryKey<'_>, now: i64) -> Result<Envelope, MeshError> {
        let _lock = self.lock()?;
        let mut policy = self.current_policy()?.next(now);
        let (admins, root) = self.new_epoch(&mut policy, with_key, None)?;
        let envelope = self.start_epoch(policy, &admins, &root, false, now)?;
        self.audit(
            now,
            &format!("recover admin={}", member_id_of(self.key()?.as_ref())),
        );
        Ok(envelope)
    }

    /// The addresses kept for members (`peers.json`).
    pub fn peers(&self) -> Result<Vec<PeerHint>, MeshError> {
        Ok(self.peers_file()?.peers)
    }

    fn peers_file(&self) -> Result<PeersFile, MeshError> {
        match self.read("peers.json")? {
            Some(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| MeshError::Peer(format!("peers.json: {e}"))),
            None => Ok(PeersFile::default()),
        }
    }

    /// Keep `address` for `member_id` (after any it already has).
    pub fn add_peer(&self, member_id: &str, address: &str) -> Result<Vec<PeerHint>, MeshError> {
        let address = peer_address(address)?;
        let _lock = self.lock()?;
        let mut file = self.peers_file()?;
        keep_address(&mut file, member_id, address);
        self.write_peers(&file)?;
        Ok(file.peers)
    }

    /// Forget every address kept for `member_id`.
    pub fn remove_peer(&self, member_id: &str) -> Result<Vec<PeerHint>, MeshError> {
        let _lock = self.lock()?;
        let mut file = self.peers_file()?;
        file.peers.retain(|peer| peer.member_id != member_id);
        self.write_peers(&file)?;
        Ok(file.peers)
    }

    fn write_peers(&self, file: &PeersFile) -> Result<(), MeshError> {
        let bytes = serde_json::to_vec_pretty(file).map_err(|e| MeshError::Peer(e.to_string()))?;
        self.write("peers.json", &bytes)
    }

    /// This computer's own certificate, checked against the pin.
    pub fn own_member(&self, now: i64) -> Result<Option<MemberCert>, MeshError> {
        let (Some(root_stamp), Some(member_stamp)) =
            (self.stamp("root.pem")?, self.stamp("member.pem")?)
        else {
            return Ok(None);
        };
        let key = [root_stamp, member_stamp];
        if let Some((cached, member)) = &self.cache().member
            && *cached == key
            && now < member.expires_at
        {
            return Ok(Some(member.clone()));
        }
        let (Some(root), Some(cert)) = (self.pinned_root()?, self.member_cert()?) else {
            return Ok(None);
        };
        let member = verify_member(&root, &cert, &mesh_id_of_root(&root)?, now)?;
        self.cache().member = Some((key, member.clone()));
        Ok(Some(member))
    }
}

fn envelope_bytes(envelope: &Envelope) -> Result<Vec<u8>, MeshError> {
    serde_json::to_vec_pretty(envelope).map_err(|e| MeshError::Policy(e.to_string()))
}

/// The SubjectPublicKeyInfo of a certificate.
pub fn spki_of(cert_der: &[u8]) -> Result<Vec<u8>, MeshError> {
    x509_parser::parse_x509_certificate(cert_der)
        .map(|(_, cert)| cert.public_key().raw.to_vec())
        .map_err(|e| MeshError::Certificate(e.to_string()))
}

/// The root key at rest: machine-scoped DPAPI in an owner-only (protected
/// DACL) file on Windows, the PKCS#8 bytes in a 0600 file elsewhere
/// (MESH-ISSUE.16 wraps it with the machine key).
///
/// Code review 6: the headless hub runs as an S4U boot task, which has no
/// password and so can't open the user's DPAPI master key: a CurrentUser
/// seal left the boot-started hub unable to approve joins. The machine
/// scope opens under S4U; the file's DACL (the user and SYSTEM only) is
/// what keeps other accounts out (the user and SYSTEM; Administrators may
/// read, as they could anyway), as the 0600 mode does elsewhere.
#[cfg(not(windows))]
fn seal(pkcs8: &[u8]) -> Result<Vec<u8>, MeshError> {
    Ok(pkcs8.to_vec())
}

#[cfg(not(windows))]
fn unseal(sealed: &[u8]) -> Result<Vec<u8>, MeshError> {
    Ok(sealed.to_vec())
}

#[cfg(not(windows))]
fn machine_sealed(_sealed: &[u8]) -> bool {
    true
}

/// Whether a DPAPI blob is machine-scoped: its `dwFlags` (after
/// `dwVersion`, `guidProvider`, `dwMasterKeyVersion` and `guidMasterKey`)
/// carry `CRYPTPROTECT_LOCAL_MACHINE`.
#[cfg(windows)]
fn machine_sealed(sealed: &[u8]) -> bool {
    sealed
        .get(40..44)
        .and_then(|flags| flags.try_into().ok())
        .is_some_and(|flags: [u8; 4]| {
            u32::from_le_bytes(flags)
                & windows_sys::Win32::Security::Cryptography::CRYPTPROTECT_LOCAL_MACHINE
                != 0
        })
}

#[cfg(windows)]
fn seal(pkcs8: &[u8]) -> Result<Vec<u8>, MeshError> {
    dpapi::protect(pkcs8).map_err(|e| MeshError::Key(format!("DPAPI: {e}")))
}

#[cfg(windows)]
fn unseal(sealed: &[u8]) -> Result<Vec<u8>, MeshError> {
    dpapi::unprotect(sealed).map_err(|e| MeshError::Key(format!("DPAPI: {e}")))
}

#[cfg(windows)]
mod dpapi {
    use std::io;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_LOCAL_MACHINE, CRYPTPROTECT_UI_FORBIDDEN,
        CryptProtectData, CryptUnprotectData,
    };

    fn run(
        input: &[u8],
        call: impl FnOnce(*const CRYPT_INTEGER_BLOB, *mut CRYPT_INTEGER_BLOB) -> i32,
    ) -> io::Result<Vec<u8>> {
        let blob = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(input.len()).map_err(io::Error::other)?,
            pbData: input.as_ptr().cast_mut(),
        };
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        if call(&blob, &mut out) == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: on success the system allocated `out` with LocalAlloc.
        let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
        unsafe { LocalFree(out.pbData.cast()) };
        Ok(bytes)
    }

    pub fn protect(data: &[u8]) -> io::Result<Vec<u8>> {
        protect_with(data, CRYPTPROTECT_LOCAL_MACHINE | CRYPTPROTECT_UI_FORBIDDEN)
    }

    /// A seal for the current user only, as before the machine seal (tests).
    #[cfg(test)]
    pub fn protect_for_user(data: &[u8]) -> io::Result<Vec<u8>> {
        protect_with(data, CRYPTPROTECT_UI_FORBIDDEN)
    }

    fn protect_with(data: &[u8], flags: u32) -> io::Result<Vec<u8>> {
        run(data, |input, output| unsafe {
            CryptProtectData(
                input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                flags,
                output,
            )
        })
    }

    pub fn unprotect(data: &[u8]) -> io::Result<Vec<u8>> {
        run(data, |input, output| unsafe {
            CryptUnprotectData(
                input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                output,
            )
        })
    }
}

/// The member other than `member_id` that already holds `name`, in any
/// case: one name is one member, for joins and renames alike (MESH-NAME).
pub fn name_holder<'a>(policy: &'a Policy, name: &str, member_id: &str) -> Option<&'a RosterEntry> {
    policy
        .members
        .iter()
        .find(|m| m.id != member_id && m.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;

/// At most this many hub addresses are signed (C33).
pub const MAX_HUB_ADDRESSES: usize = 8;

/// `host:port` each, with a port, no scheme and no space; at least one and
/// at most [`MAX_HUB_ADDRESSES`] (C33).
fn check_hub_addresses(addresses: Vec<String>) -> Result<Vec<String>, MeshError> {
    if addresses.is_empty() {
        return Err(MeshError::Policy(
            "the hub needs at least one address members can reach (`host:port`)".into(),
        ));
    }
    if addresses.len() > MAX_HUB_ADDRESSES {
        return Err(MeshError::Policy(format!(
            "at most {MAX_HUB_ADDRESSES} hub addresses"
        )));
    }
    for address in &addresses {
        let valid = address.rsplit_once(':').is_some_and(|(host, port)| {
            !host.is_empty()
                && port.parse::<u16>().is_ok_and(|port| port != 0)
                && !host.contains("://")
                && !host.chars().any(|c| c.is_whitespace() || c.is_control())
        });
        if !valid {
            return Err(MeshError::Policy(format!(
                "{address:?} is not a hub address: use host:port"
            )));
        }
    }
    Ok(addresses)
}

/// The member ID a machine key gives a computer.
fn member_id_of(key: &dyn MachineIdentity) -> String {
    super::root::member_id_from_spki(MemberKind::Computer, key.public_key_spki())
}
