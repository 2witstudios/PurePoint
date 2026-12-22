//! Where a reply that may be large goes, batch by batch (protocol 25).
//!
//! The engine asks for [`Parts::room`], builds a batch, and
//! [`sends`](Parts::send) it, which returns once the client took it. So a
//! reply holds one batch at a time, however large it is, and a slow client
//! only slows itself. What a mesh peer's batches hold is charged to its
//! budget (contract V7).
//!
//! Every such reply is made one way. A caller in this process gets it put
//! together again ([`Parts::collect`]); a connection writes each batch as it
//! comes ([`Parts::wire`]).

use std::any::Any;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pu_core::protocol::{BATCH_BYTES, Batches, InventoryReport, Response, json_len};
use pu_transport::budget::{Charge, Making, Opening};
use pu_transport::mux::ChannelAccount;
use serde::Serialize;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

/// The client went away: nothing more of the reply is wanted.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Gone;

/// A reply takes more than its member can have set aside at once.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TooLarge {
    pub(crate) bytes: usize,
    pub(crate) most: usize,
}

impl TooLarge {
    /// The error that says that `what` is too large, and to do `instead`.
    pub(crate) fn tell(self, what: &str, instead: &str) -> Response {
        let mib = |bytes: usize| bytes.div_ceil(1024 * 1024);
        Response::error(
            "REPLY_TOO_LARGE",
            format!(
                "{what} takes {} MiB of memory, and this machine gives one reply {} MiB at most; {instead}",
                mib(self.bytes),
                mib(self.most),
            ),
        )
    }
}

impl From<TooLarge> for Response {
    fn from(too_large: TooLarge) -> Self {
        too_large.tell("the reply", "ask for less at once")
    }
}

/// One batch on its way to a connection. Dropping it unanswered ends the
/// reply.
pub(crate) struct Part {
    /// Boxed: a channel sets aside room for 32 parts as soon as it exists.
    pub(crate) response: Box<Response>,
    pub(crate) written: oneshot::Sender<()>,
}

pub(crate) struct Parts {
    to: To,
    /// What a peer's reply is charged to.
    account: Option<ChannelAccount>,
    /// Room for the reply being made.
    making: Mutex<Option<Room>>,
    /// Kept until the closing reply is written.
    held: Mutex<Vec<Box<dyn Any + Send>>>,
    /// The place it was made in, where there was no other room.
    opening: Mutex<Option<Arc<Opening>>>,
    /// See [`Self::catching_up`].
    catches_up: bool,
    waits: Mutex<Waits>,
}

enum To {
    Caller(Box<Mutex<Batches>>),
    Wire(mpsc::Sender<Part>),
}

/// How long the reply has waited on its client.
#[derive(Default)]
struct Waits {
    now: usize,
    since: Option<Instant>,
    total: Duration,
}

/// Room for a batch, given back when its last clone is dropped.
#[derive(Clone)]
pub(crate) struct Room(Option<Arc<Mutex<Charge>>>);

impl Room {
    fn of(charge: Charge) -> Self {
        Self(Some(Arc::new(Mutex::new(charge))))
    }

    /// None yet: [`Self::fit`] takes what is needed.
    fn empty(account: Option<&ChannelAccount>) -> Self {
        account
            .and_then(|account| account.member().try_charge(0, false))
            .map_or(Self(None), Self::of)
    }

    /// Room for `bytes`, if there is any now. A little needs none.
    pub(crate) fn now(account: Option<&ChannelAccount>, bytes: usize) -> Option<Self> {
        let Some(account) = account.filter(|_| bytes > SMALL_REPLY) else {
            return Some(Self::empty(account));
        };
        let fits = bytes <= account.largest();
        let charge = fits.then(|| account.member().try_reply(bytes))?;
        charge.map(Self::of)
    }

    /// Give back what is over `bytes`, or take what is missing. Returns
    /// whether it covers them.
    fn fit(&self, bytes: usize) -> bool {
        let Some(charge) = &self.0 else {
            return true;
        };
        let mut charge = charge.lock().unwrap_or_else(|e| e.into_inner());
        match bytes.checked_sub(charge.bytes()) {
            Some(missing) => charge.grow(missing),
            None => {
                let over = charge.bytes() - bytes;
                charge.shrink(over);
                true
            }
        }
    }
}

/// What is set aside for one of `account`'s replies before it is made, when
/// only making it tells its size. It fits in the member's own share, so others
/// who use up all the rest can't hold it up.
fn unmade(account: &ChannelAccount) -> usize {
    account.member().share() / 4
}

/// The newest of something that goes on changing, with room for the bytes
/// `newest` says it takes. While there is none, nothing is held: a client
/// that reads nothing keeps no old one alive, and gets the newest once it
/// reads again. `None` when there is none yet.
pub(crate) async fn newest<T>(
    account: Option<ChannelAccount>,
    mut newest: impl FnMut() -> Option<(T, usize)>,
) -> Result<Option<(T, Room)>, TooLarge> {
    let mut room = Room::empty(account.as_ref());
    loop {
        let Some((it, bytes)) = newest() else {
            return Ok(None);
        };
        let Some(account) = account.as_ref().filter(|_| bytes > SMALL_REPLY) else {
            return Ok(Some((it, room)));
        };
        let most = account.largest();
        if bytes > most {
            return Err(TooLarge { bytes, most });
        }
        if room.fit(bytes) {
            return Ok(Some((it, room)));
        }
        drop((it, room));
        room = Room::of(account.reserve(bytes).await);
    }
}

impl Parts {
    /// Keep the batches; [`Self::whole`] puts the reply together.
    pub(crate) fn collect() -> Self {
        Self::new(To::Caller(Box::default()), None)
    }

    /// Hand each batch to a connection, charged to `account`.
    pub(crate) fn wire(account: Option<ChannelAccount>) -> (Self, mpsc::Receiver<Part>) {
        let (tx, rx) = mpsc::channel(1);
        (Self::new(To::Wire(tx), account), rx)
    }

    /// The same for what follows on something opened before: it goes through
    /// the places for openings one at a time ([`ChannelAccount::catch_up`]).
    pub(crate) fn catching_up(account: Option<ChannelAccount>) -> (Self, mpsc::Receiver<Part>) {
        let (mut parts, rx) = Self::wire(account);
        parts.catches_up = true;
        (parts, rx)
    }

    fn new(to: To, account: Option<ChannelAccount>) -> Self {
        Self {
            to,
            account,
            making: Mutex::default(),
            held: Mutex::default(),
            opening: Mutex::default(),
            catches_up: false,
            waits: Mutex::default(),
        }
    }

    /// The whole reply that `closing` ends.
    pub(crate) fn whole(self, closing: Response) -> Response {
        match self.to {
            To::Caller(batches) => batches
                .into_inner()
                .unwrap_or_else(|e| e.into_inner())
                .take(closing)
                .expect("a closing reply is no batch"),
            To::Wire(_) => closing,
        }
    }

    /// Wait for room for a batch of `bytes`: twice that, for the batch and
    /// its line.
    pub(crate) async fn room(&self, bytes: usize) -> Room {
        let Some(account) = &self.account else {
            return Room(None);
        };
        let _waiting = self.waiting();
        Room::of(account.reserve(bytes.saturating_mul(2)).await)
    }

    /// Room for a batch of a conversation somebody opens, and how many bytes of
    /// the `bytes` asked for it holds. While other replies take all there is it
    /// goes through a place kept for openings, a batch at a time, and keeps that
    /// until its closing reply is written:
    /// a client shows nothing before.
    pub(crate) async fn open(&self, bytes: usize) -> (Room, usize) {
        let Some(account) = &self.account else {
            return (Room(None), bytes);
        };
        let place = self.most_opened();
        if place.is_none() {
            let needs = bytes.saturating_mul(2).min(account.largest());
            if let Some(charge) = account.member().try_charge(needs, false) {
                return (Room::of(charge), bytes);
            }
            let _waiting = self.waiting();
            let opening = Arc::new(if self.catches_up {
                account.catch_up().await
            } else {
                account.open().await
            });
            let most = opening.bytes() / 2;
            *self.opening.lock().unwrap_or_else(|e| e.into_inner()) = Some(opening);
            return (Room(None), bytes.min(most));
        }
        if place.is_some_and(|most| bytes <= most) {
            return (Room(None), bytes);
        }
        // Not even cut short does it fit in there.
        (self.room(bytes).await, bytes)
    }

    /// The longest batch its place for an opening holds, if it has one.
    pub(crate) fn most_opened(&self) -> Option<usize> {
        self.opening().map(|opening| opening.bytes() / 2)
    }

    pub(crate) fn opening(&self) -> Option<Arc<Opening>> {
        let opening = self.opening.lock().unwrap_or_else(|e| e.into_inner());
        opening.clone()
    }

    /// Make a `read` or an `inventory` (`making`), which is sent in batches but
    /// made whole. Its size isn't known before, so some room is set aside first,
    /// and more taken, or what is left given back, once it is made.
    pub(crate) async fn build<T: Serialize, F: Future<Output = T>>(
        &self,
        making: Making,
        make: impl Fn() -> F,
    ) -> Result<T, TooLarge> {
        let takes = |bytes: usize| bytes + 2 * BATCH_BYTES;
        self.make(Some(making), None, make, takes).await
    }

    /// [`Self::build`] for a `diff`, which goes in one line.
    pub(crate) async fn diff<T: Serialize, F: Future<Output = T>>(
        &self,
        make: impl Fn() -> F,
    ) -> Result<T, TooLarge> {
        let takes = |bytes: usize| 2 * bytes;
        self.make(Some(Making::Diff), None, make, takes).await
    }

    /// [`Self::build`] for a page's outline, which goes in one line. It waits
    /// for a browser that may hang, so a member waits for two of them at a time.
    pub(crate) async fn page<T: Serialize, F: Future<Output = T>>(
        &self,
        make: impl Fn() -> F,
    ) -> Result<T, TooLarge> {
        let _turn = match &self.account {
            Some(account) => {
                let _waiting = self.waiting();
                Some(account.member().page().await)
            }
            None => None,
        };
        self.make(Some(Making::Page), None, make, |bytes: usize| 2 * bytes)
            .await
    }

    /// [`Self::build`] for a folder listing, which goes in one line. A member
    /// has four of them at a time, until they are written.
    pub(crate) async fn listing<T: Serialize, F: Future<Output = T>>(
        &self,
        make: impl Fn() -> F,
    ) -> Result<T, TooLarge> {
        if let Some(account) = &self.account {
            let turn = {
                let _waiting = self.waiting();
                account.member().listing().await
            };
            self.hold(turn);
        }
        let takes = |bytes: usize| 2 * bytes;
        self.make(Some(Making::Listing), None, make, takes).await
    }

    /// Make a reply that goes in one line and is likely to take `first` bytes,
    /// what it is made from included.
    pub(crate) async fn sized<T: Serialize, F: Future<Output = T>>(
        &self,
        first: usize,
        make: impl Fn() -> F,
    ) -> Result<T, TooLarge> {
        self.make(None, Some(first), make, |bytes: usize| 2 * bytes)
            .await
    }

    /// Make a reply that only reads, so it can be made again, from `source`
    /// bytes of files (0 if that isn't known). It takes no turn, so one that
    /// is slow to make holds up nobody: what it is likely to take is set aside
    /// first.
    pub(crate) async fn again<T: Serialize, F: Future<Output = T>>(
        &self,
        source: usize,
        make: impl Fn() -> F,
    ) -> Result<T, TooLarge> {
        let least = self.account.as_ref().map_or(0, unmade);
        self.sized(least.max(source.saturating_mul(4)), make).await
    }

    /// Make a reply that may be long and can't be made again, with some room
    /// set aside first. What it takes beyond that must be free by then.
    pub(crate) async fn once(&self, make: impl Future<Output = Response>) -> Response {
        let Some(account) = &self.account else {
            return make.await;
        };
        let room = self.room(unmade(account) / 2).await;
        let response = short_error(make.await);
        let bytes = json_len(&response);
        if bytes <= SMALL_REPLY {
            return response;
        }
        if self.fits(2 * bytes).is_err() {
            return dropped(TOO_LONG);
        }
        if !room.fit(2 * bytes) {
            return dropped(NO_ROOM);
        }
        self.hold(room);
        response
    }

    /// `response`, made without room for it: a long one gets it now or is
    /// dropped, so none waits uncharged for a client that reads nothing.
    pub(crate) fn cover(&self, response: Response) -> Response {
        if self.account.is_none() || self.holds_room() {
            return response;
        }
        let response = short_error(response);
        let bytes = json_len(&response);
        if bytes <= SMALL_REPLY {
            return response;
        }
        if self.fits(2 * bytes).is_err() {
            return dropped(TOO_LONG);
        }
        match Room::now(self.account.as_ref(), 2 * bytes) {
            Some(room) => {
                self.hold(room);
                response
            }
            None => dropped(NO_ROOM),
        }
    }

    /// Whether what the reply takes is charged to a member.
    pub(crate) fn charged(&self) -> bool {
        self.account.is_some()
    }

    /// Make a reply of which `takes` of its bytes are held until it is
    /// written. A turn lasts only while it is made, never while its client is
    /// waited for: one there turns out to be no room for is dropped, and made
    /// again once there is. One that would take more than the member can set
    /// aside at once is refused: nothing waits to be sent uncharged.
    async fn make<T: Serialize, F: Future<Output = T>>(
        &self,
        making: Option<Making>,
        first: Option<usize>,
        make: impl Fn() -> F,
        takes: impl Fn(usize) -> usize,
    ) -> Result<T, TooLarge> {
        let Some(account) = &self.account else {
            return Ok(make().await);
        };
        let mut wanted = first.unwrap_or_else(|| unmade(account));
        loop {
            let room = self.room(wanted.div_ceil(2)).await;
            let turn = match making {
                Some(making) => {
                    let _waiting = self.waiting();
                    Some(account.member().build(making).await)
                }
                None => None,
            };
            self.set_making(Some(room.clone()));
            let made = make().await;
            self.set_making(None);
            let bytes = json_len(&made);
            if bytes <= SMALL_REPLY {
                return Ok(made);
            }
            wanted = takes(bytes);
            self.fits(wanted)?;
            if room.fit(wanted) {
                self.hold(room);
                return Ok(made);
            }
            drop((made, room, turn));
        }
    }

    fn set_making(&self, room: Option<Room>) {
        *self.making.lock().unwrap_or_else(|e| e.into_inner()) = room;
    }

    /// The room of the reply being made, for work that can't be stopped: it
    /// keeps this to its end, so it stays charged when its client has left.
    pub(crate) fn room_in_use(&self) -> Option<Room> {
        let making = self.making.lock().unwrap_or_else(|e| e.into_inner());
        making.clone()
    }

    /// Whether a reply that takes `bytes` can be set aside for at all.
    pub(crate) fn fits(&self, bytes: usize) -> Result<(), TooLarge> {
        let most = self.account.as_ref().map_or(usize::MAX, |a| a.largest());
        if bytes > most {
            return Err(TooLarge { bytes, most });
        }
        Ok(())
    }

    /// The longest JSON a reply in one line may be.
    pub(crate) fn most_line(&self) -> usize {
        let account = self.account.as_ref();
        account.map_or(usize::MAX, |a| {
            a.largest() / 2 - BATCH_BYTES.min(a.largest() / 8)
        })
    }

    /// The longest JSON one item of a conversation, or one record of a
    /// transcript, may be: a longer one is cut. Two of them and their lines
    /// always fit in one reply.
    pub(crate) fn most_item(&self) -> usize {
        let account = self.account.as_ref();
        account.map_or(usize::MAX, |a| a.largest() / 5)
    }

    /// Cut the records of a `read` that are too long to send even alone.
    pub(crate) fn shorten_records(&self, reply: &mut Response) {
        let most = self.most_item();
        let Response::ReadResult(report) = reply else {
            return;
        };
        for record in &mut report.page.records {
            if record.text.len() > most / 2 && json_len(&record.text) > most {
                let note = crate::shorten::note("this record", record.text.len());
                crate::shorten::cut_text(&mut record.text, most / 2, &note);
            }
        }
    }

    /// Keep `held` until the closing reply is written.
    pub(crate) fn hold(&self, held: impl Any + Send) {
        self.held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Box::new(held));
    }

    /// Whether the closing reply's memory is set aside already.
    pub(crate) fn holds_room(&self) -> bool {
        let held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        held.iter().any(|held| held.is::<Room>())
    }

    /// Send one batch; returns once the client took it.
    pub(crate) async fn send(&self, response: Response) -> Result<(), Gone> {
        match &self.to {
            To::Caller(batches) => {
                let whole = batches
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take(response);
                debug_assert!(whole.is_none(), "only batches are sent before the end");
                Ok(())
            }
            To::Wire(tx) => {
                let _waiting = self.waiting();
                let (written, done) = oneshot::channel();
                let part = Part {
                    response: Box::new(response),
                    written,
                };
                tx.send(part).await.map_err(|_| Gone)?;
                done.await.map_err(|_| Gone)
            }
        }
    }

    /// How long the reply has waited on its client so far, which is no
    /// fault of what makes it.
    pub(crate) fn waited(&self) -> Duration {
        let waits = self.waits.lock().unwrap_or_else(|e| e.into_inner());
        waits.total + waits.since.map_or(Duration::ZERO, |since| since.elapsed())
    }

    fn waiting(&self) -> Waiting<'_> {
        let mut waits = self.waits.lock().unwrap_or_else(|e| e.into_inner());
        waits.now += 1;
        waits.since.get_or_insert_with(Instant::now);
        Waiting(self)
    }
}

struct Waiting<'a>(&'a Parts);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let mut waits = self.0.waits.lock().unwrap_or_else(|e| e.into_inner());
        waits.now -= 1;
        if waits.now == 0
            && let Some(since) = waits.since.take()
        {
            waits.total += since.elapsed();
        }
    }
}

/// `rows` cut into runs of about `BATCH_BYTES` of JSON, but for the last run,
/// which goes in the closing reply. Each `batch` is sent as it is cut.
pub(crate) async fn send_rows<T: Serialize>(
    parts: &Parts,
    rows: Vec<T>,
    batch: impl Fn(Vec<T>) -> Response,
) -> Result<Vec<T>, Gone> {
    let mut run = Vec::new();
    let mut bytes = 0;
    for row in rows {
        let len = json_len(&row);
        if bytes + len > BATCH_BYTES && !run.is_empty() {
            parts.send(batch(std::mem::take(&mut run))).await?;
            bytes = 0;
        }
        bytes += len;
        run.push(row);
    }
    Ok(run)
}

/// A reply this long is written without setting memory aside.
const SMALL_REPLY: usize = 8 * 1024;

/// The end of an `inventory`, its rows but for the last run sent in batches.
pub(crate) async fn send_inventory(mut report: InventoryReport, parts: &Parts) -> Response {
    if json_len(&report) <= BATCH_BYTES {
        return Response::Inventory(report);
    }
    let rows = |projects, agents, worktrees| Response::InventoryRows {
        projects,
        agents,
        worktrees,
    };
    let send = async {
        report.projects = send_rows(parts, report.projects, |run| {
            rows(run, Vec::new(), Vec::new())
        })
        .await?;
        report.agents = send_rows(parts, report.agents, |run| {
            rows(Vec::new(), run, Vec::new())
        })
        .await?;
        report.worktrees = send_rows(parts, report.worktrees, |run| {
            rows(Vec::new(), Vec::new(), run)
        })
        .await?;
        Ok::<_, Gone>(Response::Inventory(report))
    };
    send.await.unwrap_or_else(|Gone| gone())
}

/// `reply` to a `read`, its records but for the last run sent in batches.
pub(crate) async fn send_records(reply: Response, parts: &Parts) -> Response {
    let Response::ReadResult(mut report) = reply else {
        return reply;
    };
    if json_len(&report) > BATCH_BYTES {
        let batch = |records| Response::ReadRecords { records };
        match send_rows(parts, report.page.records, batch).await {
            Ok(last) => report.page.records = last,
            Err(Gone) => return gone(),
        }
    }
    Response::ReadResult(report)
}

const NO_ROOM: &str =
    "there is no memory left for it until this device reads what it asked for before";
const TOO_LONG: &str = "it is longer than this machine sends to one device at once";

/// The reply in place of one that says what was done, but can't be kept.
fn dropped(why: &str) -> Response {
    Response::error(
        "REPLY_DROPPED",
        format!(
            "this went through; only its reply is missing: {why}. Don't send the request again: \
             look at what it did"
        ),
    )
}

/// What a client is told whose opening lost its place to another.
pub(crate) fn opening_ended() -> Response {
    Response::error(
        "OPENING_ENDED",
        "this device took nothing of it while it was opening something else, which needed the \
         memory: open it again",
    )
}

/// `response`, if it is an error with a message cut to what needs no room: why
/// a request failed is never dropped.
fn short_error(mut response: Response) -> Response {
    if json_len(&response) > SMALL_REPLY
        && let Response::Error {
            message, detail, ..
        } = &mut response
    {
        // Escaped, a byte takes six at most.
        crate::shorten::cut_text(message, SMALL_REPLY / 8, "… [cut]");
        if json_len(detail) > SMALL_REPLY / 8 {
            *detail = None;
        }
    }
    response
}

/// The reply to a client that has gone; nobody reads it.
pub(crate) fn gone() -> Response {
    Response::error("CANCELLED", "the client went away")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use pu_transport::budget::{Budget, Limits, Member};

    use super::*;
    use crate::heap_count::Heap;
    use crate::ipc_server::conn::channel_for;

    const MIB: usize = 1024 * 1024;

    /// Ask for a reply of `bytes` on each of `accounts` and read none of them.
    /// Returns what is held, over `before`, once each was made and what there
    /// is no room for is gone; after a minute, whatever is held then.
    fn unread(
        runtime: &tokio::runtime::Runtime,
        heap: &Heap,
        accounts: Vec<ChannelAccount>,
        bytes: usize,
        settled: usize,
    ) -> usize {
        let before = heap.live();
        let asked = accounts.len();
        let made = Arc::new(AtomicUsize::new(0));
        for account in accounts {
            let made = made.clone();
            runtime.spawn(async move {
                let (parts, _rx) = Parts::wire(Some(account));
                let make = || async {
                    made.fetch_add(1, Ordering::SeqCst);
                    "a".repeat(bytes)
                };
                let _reply = parts.build(Making::Read, make).await.unwrap();
                std::future::pending::<()>().await;
            });
        }
        let held = || heap.live().saturating_sub(before);
        for _ in 0..600 {
            if made.load(Ordering::SeqCst) >= asked && held() <= settled {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(made.load(Ordering::SeqCst) >= asked, "each is made once");
        held()
    }

    /// A reply there is no room for is dropped, and made again once there is:
    /// it holds no memory and no turn while it waits.
    #[test]
    fn given_no_room_for_a_made_reply_should_wait_without_it_and_without_a_turn() {
        let (runtime, heap) = Heap::runtime(2);
        let member = Member::standalone(64 * MIB);
        let (stream, _end) = runtime.block_on(channel_for(member.clone()));
        let account = stream.reader.account();
        account.prove();
        let taken = member.try_charge(58 * MIB, false).unwrap();
        let before = heap.live();
        let made = Arc::new(AtomicUsize::new(0));
        let reply = runtime.spawn({
            let (account, made) = (account.clone(), made.clone());
            async move {
                let (parts, _rx) = Parts::wire(Some(account));
                let make = || async {
                    made.fetch_add(1, Ordering::SeqCst);
                    "a".repeat(12 * MIB)
                };
                let reply = parts.build(Making::Read, make).await.unwrap();
                (parts, reply.len())
            }
        });

        let (turns, held) = runtime.block_on(async {
            while made.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            // The turn comes back though the reply still waits for room.
            let wait = Duration::from_secs(30);
            let turns = tokio::time::timeout(wait, async {
                (
                    member.build(Making::Read).await,
                    member.build(Making::Read).await,
                )
            });
            let turns = turns.await.is_ok();
            (turns, heap.live().saturating_sub(before))
        });
        assert!(turns, "it keeps its turn");
        assert!(!reply.is_finished());
        assert!(held < MIB, "{held} bytes held while it waits");

        drop(taken);
        let base = member.used();
        let (parts, len) = runtime.block_on(reply).unwrap();
        assert_eq!((len, made.load(Ordering::SeqCst)), (12 * MIB, 2));
        assert!(member.used() >= 12 * MIB, "charged: {}", member.used());
        drop(parts);
        assert!(member.used() <= base);
    }

    /// Long replies nobody reads: what is really held is the member's budget,
    /// and what two in the making turn out to be over what was set aside.
    #[test]
    fn given_long_replies_nobody_reads_should_hold_the_budget_at_most() {
        const LIMIT: usize = 64 * MIB;
        const REPLY: usize = 12 * MIB;
        let (runtime, heap) = Heap::runtime(4);
        let member = Member::standalone(LIMIT);
        let (stream, _end) = runtime.block_on(channel_for(member.clone()));
        let account = stream.reader.account();
        account.prove();
        let before = heap.live();
        heap.peak();
        let live = unread(&runtime, heap, vec![account; 12], REPLY, LIMIT);

        let peak = heap.peak().saturating_sub(before);
        assert!(live >= 2 * REPLY, "nothing is made: {live}");
        assert!(live <= LIMIT, "{} MiB held", live / MIB);
        let making = 2 * REPLY;
        assert!(peak <= LIMIT + making + MIB, "{} MiB held", peak / MIB);
    }

    /// Members that read nothing use up all that is common: the share of
    /// another still carries its requests and their replies.
    #[tokio::test]
    async fn given_members_that_read_nothing_should_still_answer_another() {
        let budget = Budget::new(Limits::for_memory(2 * 1024 * MIB as u64));
        let stalled: Vec<Member> = (0..3).map(|n| budget.member(&format!("m-{n}"))).collect();
        let held: Vec<Charge> = stalled
            .iter()
            .flat_map(|member| std::iter::from_fn(|| member.try_charge(BATCH_BYTES, false)))
            .collect();
        let all: usize = held.iter().map(Charge::bytes).sum();
        assert!(all >= budget.limits().total / 2, "all that is common");
        let (stream, _end) = channel_for(budget.member("m-late")).await;
        let account = stream.reader.account();
        account.prove();

        let answered = tokio::time::timeout(Duration::from_secs(10), async {
            // A line of 1 MiB, held while its request is answered.
            let _line = account.clone().reserve_line(MIB).await;
            let row = || async { "a".repeat(100_000) };
            let wire = || Parts::wire(Some(account.clone())).0;
            wire().build(Making::Read, row).await.unwrap();
            wire().diff(row).await.unwrap();
            wire().listing(row).await.unwrap();
            wire().page(row).await.unwrap();
        });

        assert!(answered.await.is_ok(), "it waits for the others");
    }

    /// Diffs that take long hold up other diffs only.
    #[tokio::test]
    async fn given_every_turn_for_diffs_taken_should_still_make_an_inventory() {
        let budget = Budget::new(Limits::for_memory(16 << 30));
        let busy = [budget.member("m-a"), budget.member("m-b")];
        let mut turns = Vec::new();
        for member in busy.iter().chain(&busy) {
            turns.push(member.build(Making::Diff).await);
        }
        let (stream, _end) = channel_for(budget.member("m-c")).await;
        let parts = || Parts::wire(Some(stream.reader.account())).0;
        let wait = Duration::from_millis(200);

        let diff = parts();
        let diff = tokio::time::timeout(wait, diff.diff(|| async { 1 })).await;
        let rows = parts();
        let rows =
            tokio::time::timeout(10 * wait, rows.build(Making::Inventory, || async { 1 })).await;

        assert!(diff.is_err(), "a fifth diff");
        assert!(rows.is_ok());
    }

    /// Snapshots of a page that hangs hold what two of them set aside.
    #[tokio::test]
    async fn given_snapshots_of_a_hung_page_should_set_two_replies_aside_at_most() {
        let member = Budget::new(Limits::for_memory(0)).member("m-a");
        let (stream, _end) = channel_for(member.clone()).await;
        let account = stream.reader.account();
        account.prove();
        let base = member.used();
        let hung: Vec<_> = (0..8)
            .map(|_| {
                let account = account.clone();
                tokio::spawn(async move {
                    let (parts, _rx) = Parts::wire(Some(account));
                    let _ = parts.page(std::future::pending::<u8>).await;
                })
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(200)).await;

        assert_eq!(member.used() - base, 2 * unmade(&account));
        for hung in hung {
            hung.abort();
        }
    }

    /// A reply that could never be charged whole isn't sent uncharged.
    #[tokio::test]
    async fn given_a_reply_over_the_most_one_can_take_should_refuse_it_and_hold_nothing() {
        let member = Budget::new(Limits::for_memory(0)).member("m-a");
        let (stream, _end) = channel_for(member.clone()).await;
        let account = stream.reader.account();
        account.prove();
        let base = member.used();
        let (parts, _rx) = Parts::wire(Some(account.clone()));

        let largest = account.largest();
        let make = || async { "a".repeat(largest) };
        let over = parts.build(Making::Read, make).await.unwrap_err();
        assert!(over.bytes > over.most, "{over:?}");
        let Response::Error { code, message, .. } = over.tell("the log", "ask for less") else {
            panic!("an error");
        };
        assert_eq!(code, "REPLY_TOO_LARGE");
        assert_eq!(
            message,
            "the log takes 17 MiB of memory, and this machine gives one reply 16 MiB at most; \
             ask for less"
        );
        assert_eq!(member.used(), base);
        // The daemon's own caller has no budget.
        let own = Parts::collect();
        assert!(own.build(Making::Read, make).await.is_ok());
    }

    /// Many devices that ask for long replies and read none: what is really
    /// held is the budget and what is in the making, however many ask, and
    /// another device still gets its inventory.
    #[test]
    fn given_many_members_that_read_nothing_should_hold_one_ceiling_for_all() {
        const MEMBERS: usize = 16;
        const REPLY: usize = 12 * MIB;
        // What the turns of a kind allow to be made at once.
        const MAKING: usize = 4;
        let (runtime, heap) = Heap::runtime(4);
        let budget = Budget::new(Limits {
            builds: MAKING,
            ..Limits::for_memory(0)
        });
        let mut ends = Vec::new();
        let mut accounts = Vec::new();
        for n in 0..=MEMBERS {
            let member = budget.member(&format!("m-{n}"));
            let (stream, end) = runtime.block_on(channel_for(member));
            accounts.push(stream.reader.account());
            accounts[n].prove();
            ends.push((stream, end));
        }
        let other = accounts.pop().unwrap();
        let before = heap.live();
        heap.peak();
        let total = budget.limits().total;
        let each: Vec<_> = accounts
            .iter()
            .flat_map(|account| vec![account.clone(); 3])
            .collect();
        let live = unread(&runtime, heap, each, REPLY, total);

        let peak = heap.peak().saturating_sub(before);
        eprintln!("{} MiB held, peak {} MiB", live / MIB, peak / MIB);
        assert!(live >= total / 4, "nothing is made: {live}");
        assert!(live <= total, "{} MiB held", live / MIB);
        let most = total + MAKING * REPLY + MIB;
        assert!(peak <= most, "{} MiB held", peak / MIB);
        let answered = runtime.block_on(async {
            let (parts, _rx) = Parts::wire(Some(other));
            let row = || async { "a".repeat(100_000) };
            let wait = Duration::from_secs(30);
            tokio::time::timeout(wait, parts.build(Making::Inventory, row))
                .await
                .is_ok()
        });
        assert!(answered, "another member waits for them");
    }

    fn logs(bytes: usize) -> Response {
        Response::LogsResult {
            agent_id: "ag-1".into(),
            data: "a".repeat(bytes),
        }
    }

    fn code(response: &Response) -> &str {
        match response {
            Response::Error { code, .. } => code,
            _ => "",
        }
    }

    /// A status there is no room for isn't kept while its client reads
    /// nothing: the newest one is what it gets.
    #[tokio::test]
    async fn given_no_room_for_the_newest_should_keep_no_old_one_and_give_the_last() {
        let member = Member::standalone(16 * MIB);
        let (stream, _end) = channel_for(member.clone()).await;
        let account = stream.reader.account();
        account.prove();
        let free = member.free();
        let taken = member.charge(free - MIB / 2, false).await;
        let (tx, mut rx) = tokio::sync::watch::channel(Arc::new(vec![0u8; MIB]));
        let first = Arc::downgrade(&tx.borrow().clone());
        let waiting = tokio::spawn(async move {
            let latest = || {
                let it = rx.borrow_and_update().clone();
                let bytes = it.len();
                Some((it, bytes))
            };
            newest(Some(account), latest).await
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        tx.send(Arc::new(vec![1u8; MIB])).unwrap();

        assert!(first.upgrade().is_none(), "the old one is kept");
        assert!(!waiting.is_finished());
        drop(taken);
        let (it, room) = waiting.await.unwrap().unwrap().unwrap();
        assert_eq!(it[0], 1);
        assert!(member.used() >= MIB);
        drop(room);
        assert!(member.used() < MIB);
    }

    /// What can't be made again doesn't wait uncharged for a client that
    /// reads nothing.
    #[tokio::test]
    async fn given_no_room_for_a_reply_already_made_should_drop_a_long_one_and_say_so() {
        let member = Member::standalone(16 * MIB);
        let (stream, _end) = channel_for(member.clone()).await;
        let account = stream.reader.account();
        account.prove();
        let wire = || Parts::wire(Some(account.clone())).0;

        let (covered, over) = (wire(), wire());
        assert_eq!(code(&covered.cover(logs(MIB))), "");
        assert!(member.used() >= 2 * MIB, "charged: {}", member.used());
        let most = account.largest();
        assert_eq!(code(&over.cover(logs(most))), "REPLY_DROPPED");
        assert_eq!(
            code(&over.once(async { logs(most) }).await),
            "REPLY_DROPPED"
        );
        drop(covered);
        let once = wire();
        assert_eq!(code(&once.once(async { logs(MIB) }).await), "");
        assert!(member.used() >= 2 * MIB, "charged: {}", member.used());
        drop(once);

        let free = member.free();
        let _taken = member.charge(free - MIB / 2, false).await;
        assert_eq!(code(&wire().cover(logs(MIB))), "REPLY_DROPPED");
        assert_eq!(code(&wire().cover(logs(100))), "");
        // Why a request failed is told, however long the reason is.
        let failed = || Response::error("GIT_FAILED", "\u{1}".repeat(MIB));
        for told in [wire().cover(failed()), short_error(failed())] {
            assert_eq!(code(&told), "GIT_FAILED");
            assert!(json_len(&told) <= SMALL_REPLY, "{}", json_len(&told));
        }
    }

    /// A project of `agents` agents, each with a long prompt.
    fn project(agents: usize) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let root = pu_core::canon::CanonicalPath::canonical(dir.path()).unwrap();
        let root = root.display().to_string();
        std::fs::create_dir_all(pu_core::paths::pu_dir(dir.path())).unwrap();
        let mut manifest = pu_core::types::Manifest::new(root.clone());
        for n in 0..agents {
            let id = format!("ag-{n}");
            let agent = serde_json::from_value(serde_json::json!({
                "id": id,
                "name": id,
                "agentType": "claude",
                "status": "broken",
                "prompt": "a word ".repeat(300),
                "startedAt": "2026-01-01T00:00:00Z",
            }));
            manifest.agents.insert(id, agent.unwrap());
        }
        pu_core::manifest::write_manifest(dir.path(), &manifest).unwrap();
        (dir, root)
    }

    /// Many devices that ask for a long status over and over and read none:
    /// what is really held is the budget, and another still gets an answer.
    #[test]
    fn given_many_members_that_read_no_status_should_hold_the_budget_at_most() {
        use crate::engine::Engine;
        use crate::principal::Principal;
        use pu_core::protocol::Request;
        const MEMBERS: usize = 16;
        const EACH: usize = 16;
        let (runtime, heap) = Heap::runtime(4);
        let (_dir, root) = project(1000);
        let engine = runtime.block_on(async { Arc::new(Engine::new()) });
        let status = || Request::Status {
            project_root: root.clone(),
            agent_id: None,
        };
        let whole = runtime.block_on(engine.handle_request(status()));
        let size = json_len(&whole);
        assert!(size > 2 * MIB, "{size}");
        drop(whole);
        let budget = Budget::new(Limits::for_memory(0));
        let total = budget.limits().total;
        assert!(MEMBERS * EACH * size > 2 * total, "it asks for too little");
        let mut sessions = Vec::new();
        for n in 0..=MEMBERS {
            let member = budget.member(&format!("m-{n}"));
            let session = runtime.block_on(channel_for(member));
            session.0.reader.account().prove();
            sessions.push(session);
        }
        let ask = |n: usize, request: Request| {
            let engine = engine.clone();
            let account = sessions[n].0.reader.account();
            async move {
                let (parts, _rx) = Parts::wire(Some(account));
                let reply = engine
                    .answer_in_parts(&Principal::Local, request, &parts)
                    .await;
                (parts, reply)
            }
        };
        let before = heap.live();
        heap.peak();

        let made = Arc::new(AtomicUsize::new(0));
        for n in 0..MEMBERS * EACH {
            let (reply, made) = (ask(n % MEMBERS, status()), made.clone());
            runtime.spawn(async move {
                let (_parts, reply) = reply.await;
                assert_eq!(code(&reply), "");
                made.fetch_add(1, Ordering::SeqCst);
                std::future::pending::<()>().await;
            });
        }
        // Until no more of them is made.
        let (mut last, mut still) = (0, 0);
        for _ in 0..600 {
            std::thread::sleep(Duration::from_millis(100));
            let now = made.load(Ordering::SeqCst);
            still = if now == last && now > 0 { still + 1 } else { 0 };
            last = now;
            if still == 30 {
                break;
            }
        }

        let live = heap.live().saturating_sub(before);
        let peak = heap.peak().saturating_sub(before);
        eprintln!(
            "{last} of {} statuses of {} KiB made: {} MiB held, peak {} MiB",
            MEMBERS * EACH,
            size / 1024,
            live / MIB,
            peak / MIB
        );
        assert!(last >= MEMBERS, "{last} made");
        assert!(live <= total, "{} MiB held", live / MIB);
        // Reading the manifest takes about what is set aside for it.
        assert!(peak <= total + total / 2, "{} MiB held", peak / MIB);
        let list = Request::ListTemplates {
            project_root: root.clone(),
        };
        let other = ask(MEMBERS, list);
        let answered = runtime.block_on(async {
            let wait = Duration::from_secs(30);
            tokio::time::timeout(wait, other).await
        });
        let (_parts, reply) = answered.expect("another member waits for them");
        assert_eq!(code(&reply), "");
    }

    /// Past its most, an inventory is refused before any of it is read.
    #[tokio::test]
    async fn given_manifests_over_the_most_an_inventory_takes_should_refuse_a_peer_only() {
        use crate::engine::Engine;
        use crate::principal::Principal;
        use pu_core::protocol::{InventoryKind, Request};
        let (dir, root) = project(1);
        let manifest = pu_core::paths::manifest_path(dir.path());
        let file = std::fs::OpenOptions::new().write(true).open(manifest);
        file.unwrap().set_len(17 * MIB as u64).unwrap();
        let engine = Engine::new();
        let (stream, _end) = channel_for(Budget::new(Limits::for_memory(0)).member("m-a")).await;
        let account = stream.reader.account();
        account.prove();
        let ask = Request::Inventory {
            project_root: Some(root),
            kind: InventoryKind::Projects,
            state: None,
        };

        let (peer, _rx) = Parts::wire(Some(account));
        let peer = engine
            .answer_in_parts(&Principal::Local, ask.clone(), &peer)
            .await;
        let local = engine.handle_request(ask).await;

        assert_eq!(code(&peer), "REPLY_TOO_LARGE");
        assert_eq!(code(&local), "");
    }

    /// The answer to a change on a full device: a small one uses what is kept
    /// for small replies, and only a longer one is dropped.
    #[tokio::test]
    async fn given_a_full_device_should_keep_the_small_answer_to_a_change() {
        let member = Budget::new(Limits::for_memory(0)).member("m-phone");
        let (stream, _end) = channel_for(member.clone()).await;
        let account = stream.reader.account();
        account.prove();
        let _held = member.try_charge(member.free(), false).unwrap();
        let answer = |bytes: usize| {
            let (parts, _rx) = Parts::wire(Some(account.clone()));
            let made = Response::LogsResult {
                agent_id: "ag-1".into(),
                data: "a".repeat(bytes),
            };
            (
                matches!(parts.cover(made), Response::LogsResult { .. }),
                parts,
            )
        };
        let full = member.used();

        let (small, parts) = answer(10_000);
        assert!(small && member.used() > full);
        assert!(!answer(20_000).0, "a longer one is dropped");
        drop(parts);
        assert_eq!(member.used(), full);
    }
}
