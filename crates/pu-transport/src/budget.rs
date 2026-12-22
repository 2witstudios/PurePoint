//! Memory budgets for multiplexed sessions (contract V7).
//!
//! Everything this process holds for the other side of a session is charged
//! here before it can exist: the credit granted on a channel, staged output,
//! a long request line, and a fixed cost per channel. A charge that doesn't
//! fit waits, or its caller makes do with less; nothing is refused for want
//! of memory.
//!
//! - One [`Budget`] for the process, sized from the machine's memory.
//! - One [`Member`] per device or machine, shared by all its sessions, may
//!   use up to a quarter of it.
//! - Half the budget is set aside as equal shares, one per member, so busy
//!   members can't starve the others; the rest is common.
//! - A member's channels without an authorized request yet (`unproven`) fit
//!   in [`Limits::unproven`] together, however many there are.
//! - A sixteenth of what a member may use is out of reach of anything but
//!   new channels and small requests and replies ([`SMALL`]), so one whose
//!   long replies wait unread can still open a terminal, or ask for little.
//!   They use it only when the rest is taken. Channels without an authorized
//!   request get half of it at most, and small replies a quarter.
//! - The last quarter of it is four places for what a person opens, a
//!   terminal's screen or a chat ([`Member::open`]).
//! - A quarter of a member's share is kept for the same two, half for each, so
//!   others who use up all that is common can't keep it from them.
//!
//! These are ceilings on what may be held, not reservations.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};
use tokio::time::Instant;

const MIB: usize = 1024 * 1024;

/// Channels one member may hold open at once, over all its sessions, and
/// one session on its own.
pub const MAX_CHANNELS: usize = 4096;
/// Folder listings one member may have running or waiting to be sent: each is
/// one long reply.
const LISTINGS: usize = 4;
/// Of the replies of one [`Making`] being made at once, one member's.
const MEMBER_BUILDS: usize = 2;
/// Folder listings being made at once: one is small where memory is short,
/// and may wait for a disk that hangs.
pub const LISTING_BUILDS: usize = 4;
/// Page snapshots one member may wait for at once.
const PAGES: usize = 2;
/// Members the shares are cut for. A share is 2 MiB at least, a quarter of it
/// kept ([`KEPT`]), so a member always has room for a line of 1 MiB beside its
/// channels.
const SHARES: usize = 64;
/// The most a small request or reply is charged; a new channel is less.
const SMALL: usize = 32 * 1024;
/// The part of a member's budget that is kept for them: one in this many.
const RESERVE: usize = 16;
/// The part of a member's share that is kept for small charges, and as much
/// again for openings: one in this many.
const KEPT: usize = 8;
/// Places of a member for what a person opens while the rest is taken.
const OPENINGS: usize = 4;
/// The most such a place holds.
const OPENING: usize = 256 * 1024;
/// How long an opening keeps its place while another waits for one, once its
/// client has all that was sent and doesn't read it.
const UNREAD: Duration = Duration::from_secs(2);
/// The same after something last moved, when that isn't known: the bytes may
/// still be on a slow link, or be made or fetched slowly.
const STALLED: Duration = Duration::from_secs(15);
/// How often an opening that waits looks for one like that.
const LOOK: Duration = Duration::from_millis(50);

/// What takes turns with its own kind only, so that one that is slow to make
/// never holds up another.
#[derive(Debug, Clone, Copy)]
pub enum Making {
    Read,
    Inventory,
    Diff,
    Listing,
    Page,
}

/// The turns of each [`Making`].
type Turns = [Arc<Semaphore>; 5];

fn turns(each: [usize; 5]) -> Turns {
    each.map(|turns| Arc::new(Semaphore::new(turns)))
}

/// How much a [`Budget`] allows, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Everything, for every member.
    pub total: usize,
    /// One member, over all its sessions.
    pub member: usize,
    /// One member's channels with no authorized request yet.
    pub unproven: usize,
    /// Replies of unknown size and one [`Making`] being made at once, for
    /// every member together: one may turn out larger than what was set aside
    /// for it.
    pub builds: usize,
}

impl Limits {
    /// For a machine with `memory` bytes: an eighth of it, from 256 MiB to
    /// 2 GiB, a quarter of that per member, 8 MiB of that unproven. It makes
    /// one large reply of a kind at a time under 4 GiB, two under 8 GiB, and
    /// four from there.
    pub fn for_memory(memory: u64) -> Self {
        let total = (memory / 8).clamp(256 * MIB as u64, 2048 * MIB as u64) as usize;
        Self {
            total,
            member: total / 4,
            unproven: 8 * MIB,
            builds: match memory >> 30 {
                0..4 => 1,
                4..8 => 2,
                _ => 4,
            },
        }
    }
}

impl Limits {
    /// What one place for an opening holds.
    fn opening(&self) -> usize {
        (self.member / RESERVE / (4 * OPENINGS)).min(OPENING)
    }
}

/// The process's budget. Cheap to clone; every clone is the same budget.
#[derive(Clone)]
pub struct Budget(Arc<Shared>);

struct Shared {
    limits: Limits,
    common: Arc<Semaphore>,
    builds: Turns,
    members: Mutex<HashMap<String, Weak<Account>>>,
}

/// One member's part of a [`Budget`]. Cheap to clone.
#[derive(Clone)]
pub struct Member(Arc<Account>);

struct Account {
    limits: Limits,
    /// What this member may use in all is `rest`, `reserve` and `openings`; the
    /// second is for what is [`SMALL`], once the first is taken, and the third
    /// for [`Member::open`].
    rest: Arc<Semaphore>,
    reserve: Arc<Semaphore>,
    openings: Arc<Semaphore>,
    /// Who has a place in `openings`.
    opened: Mutex<Vec<Weak<Turn>>>,
    /// Who may be the one of them that catches up ([`Member::catch_up`]).
    catching_up: Mutex<Queue>,
    /// What of `reserve` proven charges may take, and unproven ones.
    parts: [Arc<Semaphore>; 2],
    /// Its share, which nobody else can use.
    own: Arc<Semaphore>,
    own_size: usize,
    /// What of its share is kept, once `own` and `common` are taken: for small
    /// charges, and for openings.
    kept_small: Arc<Semaphore>,
    kept_openings: Arc<Semaphore>,
    kept_size: usize,
    /// What every member may use beyond its share.
    common: Arc<Semaphore>,
    unproven: Arc<Semaphore>,
    channels: Arc<Semaphore>,
    listings: Arc<Semaphore>,
    pages: Arc<Semaphore>,
    builds: Turns,
    /// Every member's.
    all_builds: Turns,
    /// What its long lines may take: a request holds its line while it
    /// waits for room for the reply, which must stay possible.
    lines: Arc<Semaphore>,
}

impl Budget {
    pub fn new(limits: Limits) -> Self {
        Self(Arc::new(Shared {
            limits,
            common: Arc::new(Semaphore::new(limits.total / 2)),
            builds: turns([
                limits.builds,
                limits.builds.min(2),
                limits.builds,
                LISTING_BUILDS,
                // They wait for browsers that may hang, so more of them may.
                4 * limits.builds,
            ]),
            members: Mutex::default(),
        }))
    }

    /// The budget for this machine's memory.
    pub fn for_machine() -> Self {
        Self::new(Limits::for_memory(physical_memory()))
    }

    pub fn limits(&self) -> Limits {
        self.0.limits
    }

    /// The account of the member `id`: the same one for as long as any of
    /// its sessions holds it.
    pub fn member(&self, id: &str) -> Member {
        let mut members = lock(&self.0.members);
        if let Some(account) = members.get(id).and_then(Weak::upgrade) {
            return Member(account);
        }
        members.retain(|_, account| account.strong_count() > 0);
        let limits = self.0.limits;
        let share = limits.total / 2 / SHARES;
        let kept_size = share / KEPT;
        let own_size = share - 2 * kept_size;
        let openings = OPENINGS * limits.opening();
        let half = limits.member / RESERVE / 2;
        let account = Arc::new(Account {
            limits,
            rest: Arc::new(Semaphore::new(limits.member - limits.member / RESERVE)),
            reserve: Arc::new(Semaphore::new(limits.member / RESERVE - openings)),
            openings: Arc::new(Semaphore::new(openings)),
            opened: Mutex::default(),
            catching_up: Mutex::new(Queue::new()),
            parts: [half - openings, half].map(|most| Arc::new(Semaphore::new(most))),
            own: Arc::new(Semaphore::new(own_size)),
            own_size,
            kept_small: Arc::new(Semaphore::new(kept_size)),
            kept_openings: Arc::new(Semaphore::new(kept_size)),
            kept_size,
            common: self.0.common.clone(),
            unproven: Arc::new(Semaphore::new(limits.unproven)),
            channels: Arc::new(Semaphore::new(MAX_CHANNELS)),
            listings: Arc::new(Semaphore::new(LISTINGS)),
            pages: Arc::new(Semaphore::new(PAGES)),
            builds: turns([MEMBER_BUILDS; 5]),
            all_builds: self.0.builds.clone(),
            lines: Arc::new(Semaphore::new(limits.member / 2)),
        });
        members.insert(id.to_string(), Arc::downgrade(&account));
        Member(account)
    }
}

impl std::fmt::Debug for Member {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Member")
            .field("used", &self.used())
            .field("limit", &self.limit())
            .finish()
    }
}

impl Member {
    /// An account of its own, for a process with one session (the CLI) or a
    /// session that carries only control lines.
    pub fn standalone(limit: usize) -> Self {
        Budget::new(Limits {
            total: limit * 2,
            member: limit,
            unproven: limit,
            builds: 4,
        })
        .member("")
    }

    /// Bytes charged now.
    pub fn used(&self) -> usize {
        let pools = [&self.0.rest, &self.0.reserve, &self.0.openings];
        self.limit()
            - pools
                .iter()
                .map(|pool| pool.available_permits())
                .sum::<usize>()
    }

    /// The most it may use.
    pub fn limit(&self) -> usize {
        self.0.limits.member
    }

    /// What a long reply could take of it now.
    pub fn free(&self) -> usize {
        self.0.rest.available_permits()
    }

    /// Everything that is left, what is kept too: for tests of a member that
    /// has nothing more.
    #[doc(hidden)]
    pub fn exhaust(&self) -> [Charge; 3] {
        [&self.0.rest, &self.0.reserve, &self.0.openings].map(|pool| {
            let bytes = pool.available_permits();
            let taken = try_take(pool, bytes);
            let shared = self.try_shared(bytes, None);
            let shared = shared.expect("nobody else takes any");
            self.charged(bytes, None, [None, taken, None], shared)
        })
    }

    /// What is always its own, whatever the others use and it uses it for.
    pub fn share(&self) -> usize {
        self.0.own_size
    }

    /// Whether memory is nearly out, for this member or for all of them:
    /// windows should shrink rather than grow.
    pub fn pressed(&self) -> bool {
        self.limit() - self.used() < self.limit() / 8
            || self.0.common.available_permits() < self.0.limits.total / 16
    }

    /// Whether `bytes` more fit now, charging them if so. However few, they
    /// don't come out of what is kept for small charges: whoever asks this way
    /// makes do without.
    pub fn try_charge(&self, bytes: usize, unproven: bool) -> Option<Charge> {
        let unproven = match unproven {
            true => Some(try_take(&self.0.unproven, bytes)?),
            false => None,
        };
        let rest = try_take(&self.0.rest, bytes)?;
        let shared = self.try_shared(bytes, None)?;
        Some(self.charged(bytes, unproven, [Some(rest), None, None], shared))
    }

    /// [`Self::try_charge`] for a reply that is lost without room: a small one
    /// may use what is kept.
    pub fn try_reply(&self, bytes: usize) -> Option<Charge> {
        let charge = self.try_charge(bytes, false);
        if charge.is_some() || bytes > SMALL {
            return charge;
        }
        let part = try_take(&self.0.parts[0], bytes)?;
        let reserve = try_take(&self.0.reserve, bytes)?;
        let shared = self.try_shared(bytes, Some(&self.0.kept_small))?;
        Some(self.charged(bytes, None, [None, Some(reserve), Some(part)], shared))
    }

    fn charged(
        &self,
        bytes: usize,
        unproven: Option<OwnedSemaphorePermit>,
        [rest, reserve, part]: [Option<OwnedSemaphorePermit>; 3],
        [own, common, kept]: Source,
    ) -> Charge {
        Charge {
            member: self.clone(),
            bytes,
            unproven,
            rest,
            reserve,
            part,
            own,
            common,
            kept,
            line: None,
        }
    }

    /// `bytes` of what all members share, if they are free: of the member's own
    /// share, of what is common, or of what is `kept`.
    fn try_shared(&self, bytes: usize, kept: Option<&Arc<Semaphore>>) -> Option<Source> {
        if let Some(own) = try_take(&self.0.own, bytes) {
            return Some([Some(own), None, None]);
        }
        if let Some(common) = try_take(&self.0.common, bytes) {
            return Some([None, Some(common), None]);
        }
        Some([None, None, Some(try_take(kept?, bytes)?)])
    }

    /// [`Self::try_shared`], waiting for the first there is.
    async fn shared(&self, bytes: usize, kept: Option<&Arc<Semaphore>>) -> Source {
        // What is larger than all of a pool would keep others from it.
        let of = async |pool: Option<&Arc<Semaphore>>, size: usize| match pool {
            Some(pool) if bytes <= size => take(pool, bytes).await,
            _ => std::future::pending().await,
        };
        tokio::select! {
            biased;
            own = of(Some(&self.0.own), self.0.own_size) => [Some(own), None, None],
            common = of(Some(&self.0.common), usize::MAX) => [None, Some(common), None],
            kept = of(kept, self.0.kept_size) => [None, None, Some(kept)],
        }
    }

    /// Charge `bytes`, waiting for room in turn. Cancelling gives up the turn.
    /// Long ones wait among themselves, for all but what is kept for small
    /// ones, so a small one never waits behind them.
    pub async fn charge(&self, bytes: usize, unproven: bool) -> Charge {
        let unproven = match unproven {
            true => Some(take(&self.0.unproven, bytes).await),
            false => None,
        };
        let rest = take(&self.0.rest, bytes);
        if bytes > SMALL {
            let taken = [Some(rest.await), None, None];
            let shared = self.shared(bytes, None).await;
            return self.charged(bytes, unproven, taken, shared);
        }
        let reserve = async {
            let part = take(&self.0.parts[usize::from(unproven.is_some())], bytes).await;
            (take(&self.0.reserve, bytes).await, part)
        };
        let taken = tokio::select! {
            biased;
            rest = rest => [Some(rest), None, None],
            (reserve, part) = reserve => [None, Some(reserve), Some(part)],
        };
        let shared = self.shared(bytes, Some(&self.0.kept_small)).await;
        self.charged(bytes, unproven, taken, shared)
    }

    /// Wait for one of the [`OPENINGS`] places kept for what a person opens.
    /// `progress` says how far its client is. While all places are taken, one
    /// that isn't read for [`UNREAD`], or doesn't move for [`STALLED`], loses its
    /// place ([`Opening::ended`]): openings that are read are waited for, however
    /// slow the link, and nobody can keep one shut by not reading.
    pub async fn open(&self, progress: impl Fn() -> Progress + Send + Sync + 'static) -> Opening {
        self.place(progress, None).await
    }

    /// Wait for such a place for something that was opened before and changed
    /// since. One at a time has one or waits for one, so what a person opens
    /// is behind one of them at most, however many go on changing. `history`
    /// says whose turn it is next ([`Queue`]).
    pub async fn catch_up(
        &self,
        progress: impl Fn() -> Progress + Send + Sync + 'static,
        history: impl Fn() -> History + Send + 'static,
    ) -> Opening {
        let mut turn = {
            let mut queue = lock(&self.0.catching_up);
            if queue.taken {
                let (tell, told) = oneshot::channel();
                queue.waiting.push((Box::new(history), tell));
                Err(told)
            } else {
                queue.taken = true;
                Ok(Only(self.0.clone()))
            }
        };
        let only = match &mut turn {
            Ok(_) => turn.ok(),
            Err(told) => tokio::select! {
                biased;
                only = told => only.ok(),
                never = self.end_unread(true) => match never {},
            },
        };
        self.place(progress, only).await
    }

    async fn place(
        &self,
        progress: impl Fn() -> Progress + Send + Sync + 'static,
        only: Option<Only>,
    ) -> Opening {
        let bytes = self.0.limits.opening();
        let place = async {
            let place = take(&self.0.openings, bytes).await;
            let shared = self.shared(bytes, Some(&self.0.kept_openings)).await;
            self.charged(bytes, None, [None, Some(place), None], shared)
        };
        let charge = tokio::select! {
            biased;
            charge = place => charge,
            never = self.end_unread(false) => match never {},
        };
        let turn = Arc::new(Turn {
            since: Instant::now(),
            progress: Box::new(progress),
            ended: watch::Sender::new(false),
            catches_up: only.is_some(),
        });
        lock(&self.0.opened).push(Arc::downgrade(&turn));
        Opening {
            charge,
            turn,
            _only: only,
        }
    }

    /// End openings that nobody reads, one at a time, for as long as this is
    /// waited for. `catching_up`: only the one that is.
    async fn end_unread(&self, catching_up: bool) -> Infallible {
        loop {
            {
                let mut opened = lock(&self.0.opened);
                opened.retain(|turn| turn.strong_count() > 0);
                let turns: Vec<_> = opened.iter().filter_map(Weak::upgrade).collect();
                // One that was ended is about to give its place back.
                if !turns.iter().any(|turn| *turn.ended.borrow())
                    && let Some((due, turn)) = turns
                        .iter()
                        .filter(|turn| turn.catches_up || !catching_up)
                        .map(|turn| (turn.due(), turn))
                        .min_by_key(|(due, _)| *due)
                    && due <= Instant::now()
                {
                    turn.ended.send_replace(true);
                    if turn.catches_up {
                        lock(&self.0.catching_up).round = Instant::now();
                    }
                }
            }
            tokio::time::sleep(LOOK).await;
        }
    }

    /// A turn to make a folder listing, held until it is written.
    pub async fn listing(&self) -> OwnedSemaphorePermit {
        let turn = self.0.listings.clone().acquire_owned().await;
        turn.expect("never closed")
    }

    /// A turn to make a reply whose size isn't known before. Hold it only
    /// while the reply is made: other members wait for it too.
    pub async fn build(&self, making: Making) -> [OwnedSemaphorePermit; 2] {
        let at = making as usize;
        let own = self.0.builds[at].clone().acquire_owned().await;
        let common = self.0.all_builds[at].clone().acquire_owned().await;
        [own, common].map(|turn| turn.expect("never closed"))
    }

    /// A place among the member's own page snapshots, taken before anything is
    /// set aside: a browser may hang.
    pub async fn page(&self) -> OwnedSemaphorePermit {
        let turn = self.0.pages.clone().acquire_owned().await;
        turn.expect("never closed")
    }

    /// [`Self::charge`] for a long line: together they take half of what the
    /// member may use at most.
    pub(crate) async fn charge_line(&self, bytes: usize, unproven: bool) -> Charge {
        let lines = self.0.lines.clone().acquire_many_owned(permits(bytes));
        let lines = lines.await.expect("never closed");
        let mut charge = self.charge(bytes, unproven).await;
        charge.line = Some(lines);
        charge
    }

    /// A place among the member's [`MAX_CHANNELS`].
    pub(crate) fn channel(&self) -> Option<OwnedSemaphorePermit> {
        self.0.channels.clone().try_acquire_owned().ok()
    }
}

/// What a charge holds of the member's own share, of what is common, and of
/// the kept part of the share.
type Source = [Option<OwnedSemaphorePermit>; 3];

/// A place for what a person opens, given back when dropped.
pub struct Opening {
    charge: Charge,
    turn: Arc<Turn>,
    _only: Option<Only>,
}

/// What a client that waits to catch up did before.
#[derive(Debug, Clone, Copy)]
pub struct History {
    /// When it last gave credit: it had read half a window by then.
    pub read: Instant,
    /// When it last had a turn.
    pub turn: Option<Instant>,
}

/// Who waits to catch up. The turn goes to the one that read most recently, so
/// one that is read doesn't wait behind all that aren't. For those that had
/// theirs it goes round, after the others, until one is ended for not reading:
/// then all begin again. So those that read go on after each one that doesn't,
/// and none of them is passed over for good.
struct Queue {
    taken: bool,
    round: Instant,
    #[allow(clippy::type_complexity)]
    waiting: Vec<(Box<dyn Fn() -> History + Send>, oneshot::Sender<Only>)>,
}

impl Queue {
    fn new() -> Self {
        Self {
            taken: false,
            round: Instant::now(),
            waiting: Vec::new(),
        }
    }

    /// Whose turn it is, which is taken from the queue.
    fn next(&mut self) -> Option<oneshot::Sender<Only>> {
        self.waiting.retain(|(_, tell)| !tell.is_closed());
        let round = self.round;
        let first = self.waiting.iter().enumerate().min_by_key(|(_, waiter)| {
            let History { read, turn } = waiter.0();
            let had = turn.filter(|turn| *turn >= round);
            (had, std::cmp::Reverse(read))
        });
        let at = first.map(|(at, _)| at);
        self.taken = at.is_some();
        at.map(|at| self.waiting.remove(at).1)
    }
}

/// The turn to catch up, which goes to the next when dropped.
struct Only(Arc<Account>);

impl Drop for Only {
    fn drop(&mut self) {
        let next = lock(&self.0.catching_up).next();
        if let Some(next) = next {
            // One that left meanwhile drops it, and it goes on from there.
            let _ = next.send(Only(self.0.clone()));
        }
    }
}

/// How far the client of an [`Opening`] is.
#[derive(Debug, Clone, Copy)]
pub enum Progress {
    /// It has all that was sent, and has read none of it since then.
    Unread(Instant),
    /// Something was last sent or read then.
    Moved(Instant),
}

struct Turn {
    since: Instant,
    progress: Box<dyn Fn() -> Progress + Send + Sync>,
    ended: watch::Sender<bool>,
    catches_up: bool,
}

impl Turn {
    /// When it may be ended if nothing moves until then.
    fn due(&self) -> Instant {
        let (at, wait) = match (self.progress)() {
            Progress::Unread(at) => (at, UNREAD),
            Progress::Moved(at) => (at, STALLED),
        };
        at.max(self.since) + wait
    }
}

impl Opening {
    /// What it may hold.
    pub fn bytes(&self) -> usize {
        self.charge.bytes()
    }

    /// Resolves once another opening needs the place and this one's client
    /// takes nothing: drop what it holds, then this.
    pub async fn ended(&self) {
        let mut ended = self.turn.ended.subscribe();
        let _ = ended.wait_for(|ended| *ended).await;
    }
}

/// Bytes charged to a [`Member`], given back when dropped.
pub struct Charge {
    member: Member,
    bytes: usize,
    unproven: Option<OwnedSemaphorePermit>,
    rest: Option<OwnedSemaphorePermit>,
    reserve: Option<OwnedSemaphorePermit>,
    /// Its place in one of [`Account::parts`], as large as `reserve` until it
    /// is proven.
    part: Option<OwnedSemaphorePermit>,
    own: Option<OwnedSemaphorePermit>,
    common: Option<OwnedSemaphorePermit>,
    kept: Option<OwnedSemaphorePermit>,
    line: Option<OwnedSemaphorePermit>,
}

impl Charge {
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Charge `bytes` more, if they fit now.
    pub fn grow(&mut self, bytes: usize) -> bool {
        let Some(mut more) = self.member.try_charge(bytes, self.unproven.is_some()) else {
            return false;
        };
        self.bytes += bytes;
        let Charge {
            unproven,
            rest,
            own,
            common,
            ..
        } = &mut more;
        merge(&mut self.unproven, unproven.take());
        merge(&mut self.rest, rest.take());
        merge(&mut self.own, own.take());
        merge(&mut self.common, common.take());
        true
    }

    /// Give `bytes` back, the kept and the common ones first.
    pub fn shrink(&mut self, bytes: usize) {
        let bytes = bytes.min(self.bytes);
        self.bytes -= bytes;
        let left = give_back(&mut self.reserve, bytes);
        give_back(&mut self.part, bytes - left);
        give_back(&mut self.rest, left);
        give_back(&mut self.unproven, bytes);
        give_back(&mut self.line, bytes);
        let left = give_back(&mut self.kept, bytes);
        let left = give_back(&mut self.common, left);
        give_back(&mut self.own, left);
    }

    /// It is an authorized channel's from now on: it no longer counts
    /// against [`Limits::unproven`], nor against the part of the reserve that
    /// is for channels like that.
    pub fn prove(&mut self) {
        if self.unproven.take().is_some() {
            self.part = None;
        }
    }
}

fn permits(bytes: usize) -> u32 {
    u32::try_from(bytes).unwrap_or(u32::MAX)
}

/// `bytes` of `pool`, once it has them.
async fn take(pool: &Arc<Semaphore>, bytes: usize) -> OwnedSemaphorePermit {
    let taken = pool.clone().acquire_many_owned(permits(bytes)).await;
    taken.expect("never closed")
}

/// `bytes` of `pool`, if it has them now.
fn try_take(pool: &Arc<Semaphore>, bytes: usize) -> Option<OwnedSemaphorePermit> {
    pool.clone().try_acquire_many_owned(permits(bytes)).ok()
}

fn merge(into: &mut Option<OwnedSemaphorePermit>, more: Option<OwnedSemaphorePermit>) {
    match (into.as_mut(), more) {
        (Some(into), Some(more)) => into.merge(more),
        (None, more) => *into = more,
        (Some(_), None) => {}
    }
}

/// Release up to `bytes` of `held`; returns how many it couldn't.
fn give_back(held: &mut Option<OwnedSemaphorePermit>, bytes: usize) -> usize {
    let Some(permit) = held else {
        return bytes;
    };
    let n = bytes.min(permit.num_permits());
    drop(permit.split(n));
    bytes - n
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// This machine's memory in bytes; 2 GiB when it can't be read.
#[cfg(unix)]
pub fn physical_memory() -> u64 {
    // SAFETY: sysconf reads two constants and has no preconditions.
    let (pages, size) = unsafe {
        (
            libc::sysconf(libc::_SC_PHYS_PAGES),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    match (u64::try_from(pages), u64::try_from(size)) {
        (Ok(pages @ 1..), Ok(size @ 1..)) => pages.saturating_mul(size),
        _ => 2048 * MIB as u64,
    }
}

/// This machine's memory in bytes; 2 GiB when it can't be read.
#[cfg(windows)]
pub fn physical_memory() -> u64 {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status` is a valid MEMORYSTATUSEX with its length set.
    match unsafe { GlobalMemoryStatusEx(&mut status) } {
        0 => 2048 * MIB as u64,
        _ => status.ullTotalPhys,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const LIMITS: Limits = Limits {
        total: 256_000,
        member: 64_000,
        unproven: 8_000,
        builds: 4,
    };

    #[test]
    fn given_a_machines_memory_should_size_the_budget_within_its_bounds() {
        let gib = 1024 * MIB as u64;
        let sizes = |memory| {
            let limits = Limits::for_memory(memory);
            (
                limits.total / MIB,
                limits.member / MIB,
                limits.unproven / MIB,
                limits.builds,
            )
        };

        assert_eq!(sizes(gib), (256, 64, 8, 1));
        assert_eq!(sizes(4 * gib - 1), (511, 127, 8, 1));
        assert_eq!(sizes(4 * gib), (512, 128, 8, 2));
        assert_eq!(sizes(8 * gib), (1024, 256, 8, 4));
        assert_eq!(sizes(32 * gib), (2048, 512, 8, 4));
        assert!(physical_memory() > 256 * MIB as u64);
    }

    #[test]
    fn given_charges_should_hold_the_members_limit_and_give_back_on_drop() {
        let budget = Budget::new(LIMITS);
        let member = budget.member("m-a");

        let mut held = member.try_charge(56_000, false).unwrap();
        assert!(member.try_charge(5_000, false).is_none());
        assert!(!held.grow(5_000));
        assert!(held.grow(4_000));
        assert!(member.pressed());
        held.shrink(59_000);
        assert_eq!((held.bytes(), member.used()), (1_000, 1_000));
        // Another session of the member shares the account.
        assert_eq!(budget.member("m-a").used(), 1_000);
        drop(held);

        assert_eq!(member.used(), 0);
        assert_eq!(budget.0.common.available_permits(), 128_000);
    }

    #[test]
    fn given_unproven_channels_should_fit_their_own_limit_until_proven() {
        let member = Budget::new(LIMITS).member("m-a");

        let mut first = member.try_charge(8_000, true).unwrap();
        assert!(member.try_charge(1, true).is_none());
        assert!(member.try_charge(1_000, false).is_some());
        first.prove();

        assert!(member.try_charge(8_000, true).is_some());
        assert_eq!(member.used(), 8_000);
    }

    #[test]
    fn given_members_taking_everything_common_should_leave_each_other_its_share() {
        let budget = Budget::new(LIMITS);
        let busy: Vec<Member> = (0..3).map(|n| budget.member(&format!("m-{n}"))).collect();
        let _held: Vec<Charge> = busy
            .iter()
            .flat_map(|member| std::iter::from_fn(|| member.try_charge(1_000, false)))
            .collect();
        let late = budget.member("m-late");

        assert_eq!(late.used(), 0);
        assert!(late.try_charge(late.share(), false).is_some(), "its share");
        let past = late.share() + 1;
        assert!(late.try_charge(past, false).is_none(), "past it");
    }

    #[tokio::test]
    async fn given_no_room_should_wait_in_turn_and_not_be_overtaken() {
        let member = Budget::new(LIMITS).member("m-a");
        let held = member.exhaust();
        let waiting = tokio::spawn({
            let member = member.clone();
            async move { member.charge(32_000, false).await.bytes() }
        });
        tokio::task::yield_now().await;

        assert!(!waiting.is_finished());
        drop(held);

        let got = tokio::time::timeout(Duration::from_secs(1), waiting).await;
        assert_eq!(got.unwrap().unwrap(), 32_000);
    }

    /// A request holds its line while it waits for room for its reply.
    #[tokio::test]
    async fn given_long_lines_should_take_half_at_most_and_leave_room_for_replies() {
        let member = Budget::new(LIMITS).member("m-a");
        let mut line = member.charge_line(20_000, false).await;
        let _second = member.charge_line(12_000, false).await;
        let wait = Duration::from_millis(50);

        let over = tokio::time::timeout(wait, member.charge_line(1_000, false)).await;
        let reply = tokio::time::timeout(wait, member.charge(28_000, false)).await;
        assert!(over.is_err(), "past half");
        assert!(reply.is_ok());
        drop(reply);
        // A line that turns out short makes room for the next.
        line.shrink(19_000);
        let next = tokio::time::timeout(wait, member.charge_line(19_000, false)).await;
        assert!(next.is_ok());
    }

    /// A phone with long replies it doesn't read can open a terminal, however
    /// many more of them wait; and those get no less for it once there is room.
    #[tokio::test]
    async fn given_long_replies_taking_all_they_may_should_keep_room_for_new_channels() {
        let limit = 64 * MIB;
        let member = Budget::new(Limits::for_memory(0)).member("m-phone");
        assert_eq!(member.limit(), limit);
        let channel = 24 * 1024;
        let wait = Duration::from_millis(50);
        let held = member.charge(limit - limit / RESERVE - MIB, false).await;
        let long = tokio::spawn({
            let member = member.clone();
            async move { member.charge(2 * MIB, false).await }
        });
        tokio::task::yield_now().await;

        let reserve = limit / RESERVE;
        let charge = async |bytes, unproven| {
            tokio::time::timeout(wait, member.charge(bytes, unproven))
                .await
                .ok()
        };

        // Channels that ask for nothing get half of it, however many come.
        let mut channels = Vec::new();
        while let Some(open) = charge(channel, true).await {
            channels.push(open);
        }
        let half = channels.len();
        assert_eq!(half, reserve / 2 / channel);
        // Many small replies get a quarter, not more.
        let mut replies = Vec::new();
        while let Some(reply) = charge(SMALL, false).await {
            replies.push(reply);
        }
        assert_eq!(replies.len() * SMALL, reserve / 4);
        assert!(member.try_reply(SMALL).is_none());
        replies.pop();
        assert!(member.try_reply(SMALL).is_some(), "it may use what is kept");
        assert!(
            member.try_reply(SMALL + 1).is_none(),
            "a longer one may not"
        );
        drop(replies);
        // Each that is authorized, or closed, makes place for another.
        channels[half - 1].prove();
        channels.push(charge(channel, true).await.expect("one was authorized"));
        channels.pop();
        channels.push(charge(channel, true).await.expect("one was closed"));
        // What nobody has to have doesn't take what is kept.
        let window = channels[0].grow(MIB);

        assert!(!window && !long.is_finished());
        assert!(member.used() <= limit);
        drop((held, channels));
        let long = tokio::time::timeout(wait, long).await.unwrap().unwrap();
        assert_eq!(long.bytes(), 2 * MIB);
        drop(long);
        assert_eq!((member.used(), member.free()), (0, limit - limit / RESERVE));
    }

    /// Three full members use up all that is common. A fourth, its own share
    /// taken too, still opens channels, and one thing at a time.
    #[tokio::test]
    async fn given_others_that_took_all_that_is_common_should_still_open_something() {
        let budget = Budget::new(Limits::for_memory(0));
        let others: Vec<Member> = (0..3).map(|n| budget.member(&format!("m-{n}"))).collect();
        let member = budget.member("m-phone");
        let everyone = others.iter().chain([&member]);
        let _held: Vec<Charge> = everyone
            .flat_map(|member| std::iter::from_fn(|| member.try_charge(4 * 1024, false)))
            .collect();
        assert_eq!(budget.0.common.available_permits(), 0);
        let wait = Duration::from_millis(50);

        let mut channels = Vec::new();
        while let Ok(open) = tokio::time::timeout(wait, member.charge(24 * 1024, true)).await {
            channels.push(open);
        }
        assert_eq!(channels.len(), 10);
        let began = Instant::now();
        let unread = move || Progress::Unread(began);
        let opening = tokio::time::timeout(wait, member.open(unread)).await;
        let second = tokio::time::timeout(wait, member.open(unread)).await;
        assert!(second.is_err(), "there is room for one");
        assert_eq!(opening.expect("one opens").bytes(), OPENING);
    }

    /// Openings take every place: the next takes over one that is known to be
    /// unread soon, one that doesn't move much later, and none that moves.
    #[tokio::test(start_paused = true)]
    async fn given_every_place_taken_should_end_only_openings_that_do_not_move() {
        let member = Budget::new(Limits::for_memory(0)).member("m-phone");
        let _held = member.try_charge(member.free(), false).unwrap();
        let full = member.used();
        let second = Duration::from_secs(1);
        let began = Instant::now();
        let reads = || Progress::Moved(Instant::now());
        let read = [member.open(reads).await, member.open(reads).await];
        let stalled = member.open(move || Progress::Moved(began)).await;
        let unread = member.open(move || Progress::Unread(began)).await;
        assert_eq!(member.used(), full + OPENINGS * OPENING);

        let mut next = std::pin::pin!(member.open(reads));
        let early = tokio::time::timeout(second, &mut next).await;
        assert!(early.is_err(), "each gets its time");
        tokio::select! {
            () = unread.ended() => {}
            _ = &mut next => panic!("before it has a place"),
        }
        assert!(began.elapsed() < 3 * second);
        let more = tokio::time::timeout(20 * second, &mut next).await;
        assert!(more.is_err(), "it takes no second one meanwhile");
        drop(unread);
        let next = next.await;

        let mut last = std::pin::pin!(member.open(reads));
        tokio::select! {
            () = stalled.ended() => {}
            _ = &mut last => panic!("before it has a place"),
        }
        assert!(began.elapsed() >= STALLED);
        drop(stalled);
        let last = last.await;

        for opening in read.iter().chain([&next, &last]) {
            let ended = tokio::time::timeout(second, opening.ended()).await;
            assert!(ended.is_err(), "one that moves was ended");
        }
        drop((read, next, last));
        assert_eq!(member.used(), full);
    }

    /// Any number that catch up and aren't read hold one place between them,
    /// each for a while, and what a person opens doesn't wait for the rest.
    #[tokio::test(start_paused = true)]
    async fn given_many_that_catch_up_should_leave_the_other_places_to_openings() {
        let member = Budget::new(Limits::for_memory(0)).member("m-phone");
        let _held = member.try_charge(member.free(), false).unwrap();
        let full = member.used();
        let mut late = tokio::task::JoinSet::new();
        for _ in 0..20 {
            let member = member.clone();
            late.spawn(async move {
                let began = Instant::now();
                let unread = move || Progress::Unread(began);
                let history = move || History {
                    read: began,
                    turn: None,
                };
                member.catch_up(unread, history).await.ended().await;
            });
        }
        let second = Duration::from_secs(1);
        tokio::time::sleep(second).await;
        assert_eq!(member.used(), full + OPENING, "one at a time");

        let mut openings = Vec::new();
        for _ in 0..OPENINGS {
            let reads = || Progress::Moved(Instant::now());
            let opening = tokio::time::timeout(3 * second, member.open(reads)).await;
            openings.push(opening.expect("it opens"));
        }
        // With no opening waiting for one, each still gives way to the next.
        drop(openings);
        let all = tokio::time::timeout(20 * 3 * second, async {
            while late.len() > 1 {
                late.join_next().await;
            }
        });
        all.await.expect("each has its turn");
    }

    /// Two that read all they get, over and over, and one that read last a
    /// while ago, beside many that don't read: each turn of those that read is
    /// one unread turn away at most, and the third isn't passed over.
    #[tokio::test(start_paused = true)]
    async fn given_some_that_read_should_not_wait_for_all_that_do_not() {
        const UNREADS: usize = 20;
        let member = Budget::new(Limits::for_memory(0)).member("m-phone");
        let _held = member.try_charge(member.free(), false).unwrap();
        let second = Duration::from_secs(1);
        let start = Instant::now();
        tokio::time::sleep(second).await;
        let long_ago = Instant::now();
        tokio::time::sleep(second).await;
        let mut unread = tokio::task::JoinSet::new();
        for _ in 0..UNREADS {
            let member = member.clone();
            unread.spawn(async move {
                let progress = move || Progress::Unread(start);
                let history = move || History {
                    read: start,
                    turn: None,
                };
                member.catch_up(progress, history).await.ended().await;
            });
        }
        tokio::time::sleep(second / 10).await;

        let mut reads = tokio::task::JoinSet::new();
        for (busy, turns) in [(true, 5), (true, 5), (false, 1)] {
            let member = member.clone();
            reads.spawn(async move {
                let mut turn = None;
                for _ in 0..turns {
                    let began = Instant::now();
                    let history = move || History {
                        read: if busy { Instant::now() } else { long_ago },
                        turn,
                    };
                    let reads = || Progress::Moved(Instant::now());
                    let place = member.catch_up(reads, history).await;
                    assert!(began.elapsed() < 3 * second, "{:?}", began.elapsed());
                    turn = Some(Instant::now());
                    tokio::time::sleep(second / 100).await;
                    drop(place);
                }
            });
        }
        reads.join_all().await;
        // The last keeps its place, as nobody waits for it.
        let all = tokio::time::timeout(UNREADS as u32 * 3 * second, async {
            while unread.len() > 1 {
                unread.join_next().await;
            }
        });
        all.await.expect("each has its turn");
    }
}
