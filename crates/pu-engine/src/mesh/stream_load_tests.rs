//! Contract V7's load: hundreds of streams at once over a device's TLS
//! session, against a daemon whose memory is counted ([`Heap`]). The daemon
//! has the budget of a 2 GiB machine: 256 MiB, 64 MiB for one device.
//!
//! They time things and fill a machine, so they run one at a time, apart from
//! the other tests: `cargo test -p pu-engine --lib stream_load -- --ignored
//! --nocapture --test-threads=1`.

use std::future::Future;
use std::time::Instant;

use pu_core::conversation::{Conversation, Event, Item, ItemBody, ItemStatus, Snapshot, Thread};
use pu_core::protocol::{Batches, PROTOCOL_VERSION, Request, Response};
use pu_transport::budget::{Budget, Limits as BudgetLimits};
use pu_transport::mux::frame::{self, Frame};
use pu_transport::mux::{ClientConfig, MuxClient, MuxReader, MuxWriter};
use tokio::io::{ReadHalf, WriteHalf};

use super::protocol::grant;
use super::*;
use crate::chat::ChatSession;
use crate::heap_count::Heap;

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;
/// The most one device may hold on the daemon under test.
const DEVICE: usize = 64 * MIB;

/// The daemon under test, on a runtime of its own.
struct Daemon {
    runtime: Option<tokio::runtime::Runtime>,
    heap: &'static Heap,
    computer: Arc<MeshComputer>,
    address: SocketAddr,
    /// A registered project, and its agents' IDs.
    root: String,
    _project: tempfile::TempDir,
    _listener: Arc<Listener>,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // Its tasks end with it; a test's runtime can't wait for them.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl Daemon {
    async fn start() -> Self {
        let (runtime, heap) = Heap::runtime(4);
        let started = runtime.spawn(async {
            let mut computer = MeshComputer::create();
            Arc::get_mut(&mut computer.engine)
                .expect("nobody else has it yet")
                .set_mesh_budget(Budget::new(BudgetLimits::for_memory(2048 * MIB as u64)));
            let (listener, address) = listen(&computer).await;
            let project = tempfile::tempdir().unwrap();
            let root = pu_core::canon::CanonicalPath::canonical(project.path())
                .unwrap()
                .display()
                .to_string();
            let init = Request::Init {
                project_root: root.clone(),
            };
            computer.engine.handle_request(init).await;
            (computer, listener, address, project, root)
        });
        let (computer, listener, address, _project, root) = started.await.unwrap();
        Self {
            runtime: Some(runtime),
            heap,
            computer: Arc::new(computer),
            address,
            root,
            _project,
            _listener: Arc::new(listener),
        }
    }

    /// Run `work` on the daemon's runtime, where its memory counts as its.
    async fn on<T: Send + 'static>(&self, work: impl Future<Output = T> + Send + 'static) -> T {
        let runtime = self.runtime.as_ref().unwrap();
        runtime.spawn(work).await.unwrap()
    }

    /// A terminal agent running `command`.
    async fn terminal(&self, command: &'static str) -> String {
        let (computer, root) = (self.computer.clone(), self.root.clone());
        self.on(async move {
            let request = serde_json::json!({
                "type": "spawn", "project_root": root, "agent": "terminal",
                "prompt": "", "root": true, "command": command,
            });
            let request = serde_json::from_value(request).unwrap();
            match computer.engine.handle_request(request).await {
                Response::SpawnResult { agent_id, .. } => agent_id,
                other => panic!("{other:?}"),
            }
        })
        .await
    }

    /// A chat agent with `count` messages of `bytes` each.
    async fn chat(&self, count: usize, bytes: usize) -> Arc<ChatSession> {
        let agent = self.terminal("sleep 600").await;
        let (computer, root) = (self.computer.clone(), self.root.clone());
        self.on(async move {
            let thread: Thread =
                serde_json::from_value(serde_json::json!({"driver": "claude"})).unwrap();
            let mut snapshot = Conversation::new(&agent, thread, Default::default())
                .snapshot()
                .clone();
            snapshot.items = (0..count)
                .map(|at| message(&format!("m{at}"), text(at, bytes)))
                .collect();
            let launch = crate::chat::fake_launch(std::path::Path::new("/"), "");
            let on_change = Arc::new(|| {});
            let chat = ChatSession::new(&agent, &root, launch, Some(snapshot), None, on_change);
            computer.engine.add_chat(chat.clone());
            chat
        })
        .await
    }

    /// A device that may do nothing yet.
    fn stranger(&self, name: &str) -> Credentials {
        device_of(&self.computer, name)
    }

    /// A device that may read conversations and type into terminals.
    fn phone(&self) -> Credentials {
        let phone = device_of(&self.computer, "phone");
        grant(
            &self.computer,
            &phone,
            &["attach", "input", "conversation_subscribe"],
        );
        phone
    }

    async fn dial(&self, device: &Credentials) -> Tls {
        connect(
            &self.computer,
            self.address,
            device,
            crate::mesh::ALPN_DEVICE,
        )
        .await
        .unwrap()
    }

    async fn mux(&self, device: &Credentials) -> MuxClient {
        let (read, write) = tokio::io::split(self.dial(device).await);
        MuxClient::handshake(read, write, ClientConfig::default())
            .await
            .unwrap()
    }

    /// What the daemon holds once it stopped changing: whatever is given
    /// back in the background has been.
    async fn settled(&self) -> usize {
        // A slow runner can pause mid-reply for longer than one reading.
        const QUIET: u32 = 10;
        let mut last = self.heap.live();
        let mut quiet = 0;
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let now = self.heap.live();
            quiet = if now.abs_diff(last) < 16 * KIB {
                quiet + 1
            } else {
                0
            };
            if quiet == QUIET {
                return now;
            }
            last = now;
        }
        last
    }
}

fn message(id: &str, text: String) -> Item {
    let body = ItemBody::AssistantMessage { text };
    Item::new(id, None, ItemStatus::Completed, body)
}

/// `bytes` of text that no other item has.
fn text(at: usize, bytes: usize) -> String {
    let mut text = format!("{at:08} ").repeat(bytes / 9 + 1);
    text.truncate(bytes);
    text
}

/// A request and the replies to it, on a channel of its own.
struct Stream {
    read: BufReader<MuxReader>,
    write: MuxWriter,
    batches: Batches,
    line: Vec<u8>,
    /// Bytes read so far.
    bytes: usize,
}

impl Stream {
    async fn open(mux: &MuxClient, request: &Request) -> Self {
        let (read, write) = mux.open().await.unwrap();
        let mut stream = Self {
            read: BufReader::new(read),
            write,
            batches: Batches::default(),
            line: Vec::new(),
            bytes: 0,
        };
        stream.send(request).await;
        stream
    }

    async fn send(&mut self, request: &Request) {
        self.write.write_all(&line_of(request)).await.unwrap();
    }

    async fn line(&mut self) -> &[u8] {
        self.line.clear();
        let read = self.read.read_until(b'\n', &mut self.line).await.unwrap();
        assert!(read > 0, "the daemon closed the channel");
        self.bytes += read;
        &self.line
    }

    /// The next whole reply. A stream ended partway through a line has that
    /// line cut short, and the error that ended it on the next.
    async fn reply(&mut self) -> Response {
        loop {
            let Ok(response) = serde_json::from_slice(self.line().await) else {
                let ended = serde_json::from_slice(self.line().await).unwrap();
                assert!(matches!(ended, Response::Error { .. }), "{ended:?}");
                return ended;
            };
            if let Some(response) = self.batches.take(response) {
                return response;
            }
        }
    }

    /// Reads a conversation's snapshot without putting it together: a hash
    /// of its lines, which are the same whenever the conversation is.
    async fn snapshot_hash(&mut self) -> u64 {
        use std::hash::{DefaultHasher, Hasher as _};
        let mut hasher = DefaultHasher::new();
        loop {
            let line = self.line().await;
            hasher.write(line);
            if !line.starts_with(br#"{"type":"conversation_items""#) {
                return hasher.finish();
            }
        }
    }
}

fn line_of(request: &Request) -> Vec<u8> {
    let mut line = serde_json::to_vec(request).unwrap();
    line.push(b'\n');
    line
}

fn subscribe(chat: &ChatSession) -> Request {
    let request = serde_json::json!({"type": "conversation_subscribe", "agent_id": chat.agent_id});
    serde_json::from_value(request).unwrap()
}

fn whole(reply: Response) -> Snapshot {
    match reply {
        Response::ConversationSubscribed { snapshot, .. } => *snapshot,
        other => panic!("{other:?}"),
    }
}

fn texts(snapshot: &Snapshot) -> Vec<&str> {
    let text = snapshot.items.iter().map(|item| match &item.body {
        ItemBody::AssistantMessage { text } => text.as_str(),
        other => panic!("{other:?}"),
    });
    text.collect()
}

fn mib_per_second(bytes: usize, took: Duration) -> f64 {
    bytes as f64 / MIB as f64 / took.as_secs_f64()
}

/// 300 conversations of 4 MB at once: every one whole, in no more memory
/// than one device may use, at half a single one's speed or better in all;
/// then all of them go on, and each stream has every change.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load test: run alone, by the Rust CI step for it"]
async fn given_300_growing_conversations_should_carry_them_all_within_the_budget() {
    const STREAMS: usize = 300;
    const CHANGES: usize = 100;
    let daemon = Daemon::start().await;
    let chat = daemon.chat(500, 8_000).await;
    let phone = daemon.phone();
    let mux = daemon.mux(&phone).await;

    let mut one = Stream::open(&mux, &subscribe(&chat)).await;
    let snapshot = whole(one.reply().await);
    let expected: Vec<String> = (0..500).map(|at| text(at, 8_000)).collect();
    assert!(texts(&snapshot) == expected);
    let began = Instant::now();
    let (mut hash, mut bytes) = (0, 0);
    for _ in 0..10 {
        let mut stream = Stream::open(&mux, &subscribe(&chat)).await;
        hash = stream.snapshot_hash().await;
        bytes += stream.bytes;
    }
    assert!(bytes > 10 * 500 * 8_000);
    let single = mib_per_second(bytes, began.elapsed());

    let before = daemon.settled().await;
    daemon.heap.peak();
    let began = Instant::now();
    let mut streams = tokio::task::JoinSet::new();
    for _ in 0..STREAMS {
        let (mux, request) = (mux.clone(), subscribe(&chat));
        streams.spawn(async move {
            let mut stream = Stream::open(&mux, &request).await;
            assert_eq!(stream.snapshot_hash().await, hash, "a stream differs");
            stream
        });
    }
    let mut streams = streams.join_all().await;
    let bytes: usize = streams.iter().map(|stream| stream.bytes).sum();
    let all = mib_per_second(bytes, began.elapsed());
    let peak = daemon.heap.peak().saturating_sub(before);
    eprintln!(
        "{STREAMS} streams, {} MiB: {all:.0} MiB/s, one alone {single:.0} MiB/s; peak {} KiB",
        bytes / MIB,
        peak / KIB
    );
    assert!(peak <= DEVICE, "{} MiB held", peak / MIB);
    assert!(all >= single / 2.0, "{all:.0} against {single:.0} MiB/s");

    let growing = daemon.on(async move {
        for at in 0..CHANGES {
            let item = message(&format!("new{at}"), text(at, 1_000));
            chat.apply_host_events(vec![Event::Item { item }]).await;
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });
    let reading = async {
        let mut readers = tokio::task::JoinSet::new();
        for mut stream in streams.drain(..) {
            readers.spawn(async move {
                let mut at = 0;
                while at < CHANGES {
                    match stream.reply().await {
                        Response::ConversationUpdate { event, .. } => match *event {
                            Event::Item { item } => {
                                let sent = message(&format!("new{at}"), text(at, 1_000));
                                assert_eq!((item.id, item.body), (sent.id, sent.body));
                                at += 1;
                            }
                            other => panic!("{other:?}"),
                        },
                        // It fell behind, and starts over from all of it.
                        Response::ConversationSubscribed { snapshot, .. } => {
                            at = snapshot.items.len() - 500;
                        }
                        other => panic!("{other:?}"),
                    }
                }
            });
        }
        readers.join_all().await;
    };
    tokio::join!(growing, reading);
    let peak = daemon.heap.peak().saturating_sub(before);
    assert!(peak <= DEVICE, "{} MiB held", peak / MIB);
}

/// 200 streams of 40 conversations that all grow while the device's budget is
/// full, by changes too long for what is kept for small ones, and that nobody
/// reads: little is held, and another conversation opens at once beside them.
/// Once there is room each stream gets every change, and no conversation is sent
/// again, but for the few that took their turn in the one place there is for
/// that and weren't read: they are told to open again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load test: run alone, by the Rust CI step for it"]
async fn given_growing_conversations_and_a_full_budget_should_send_only_what_was_missed() {
    const CHATS: usize = 40;
    const EACH: usize = 5;
    const CHANGES: usize = 10;
    const CHANGE: usize = 20_000;
    let daemon = Daemon::start().await;
    let mut chats = Vec::new();
    for _ in 0..CHATS {
        chats.push(daemon.chat(50, 2_000).await);
    }
    let phone = daemon.phone();
    let mux = daemon.mux(&phone).await;
    let mut streams = Vec::new();
    for chat in chats.iter().cycle().take(CHATS * EACH) {
        let mut stream = Stream::open(&mux, &subscribe(chat)).await;
        whole(stream.reply().await);
        stream.bytes = 0;
        streams.push(stream);
    }
    let before = daemon.settled().await;
    daemon.heap.peak();
    let budget = daemon.computer.engine.mesh_budget();
    let member = budget.member(&phone.member_id);
    let full = member
        .try_charge(member.free(), false)
        .expect("nobody else takes any");

    let filled = Instant::now();
    let growing = chats.clone();
    daemon
        .on(async move {
            for at in 0..CHANGES {
                for chat in &growing {
                    let item = message(&format!("new{at}"), text(at, CHANGE));
                    chat.apply_host_events(vec![Event::Item { item }]).await;
                }
            }
        })
        .await;
    let held = daemon.settled().await.saturating_sub(before);
    let mut opened = Vec::new();
    for chat in &chats[..10] {
        let open = async {
            let mut stream = Stream::open(&mux, &subscribe(chat)).await;
            assert_eq!(whole(stream.reply().await).items.len(), 50 + CHANGES);
            stream
        };
        let open = tokio::time::timeout(Duration::from_secs(1), open).await;
        opened.push(open.expect("a chat opens beside them"));
    }
    drop(full);
    let turns = filled.elapsed().as_secs() as usize / 2 + 1;
    let began = Instant::now();
    let mut readers = tokio::task::JoinSet::new();
    for mut stream in streams {
        readers.spawn(async move {
            for at in 0..CHANGES {
                match stream.reply().await {
                    Response::ConversationUpdate { event, .. } => match *event {
                        Event::Item { item } => {
                            let sent = message(&format!("new{at}"), text(at, CHANGE));
                            assert_eq!((item.id, item.body), (sent.id, sent.body));
                        }
                        other => panic!("{other:?}"),
                    },
                    Response::Error { code, .. } if code == "OPENING_ENDED" => return None,
                    other => panic!("the whole conversation again: {other:?}"),
                }
            }
            Some(stream.bytes)
        });
    }
    let read = readers.join_all().await;
    let ended = read.iter().filter(|bytes| bytes.is_none()).count();
    let bytes: usize = read.into_iter().flatten().sum();
    let peak = daemon.heap.peak().saturating_sub(before);
    eprintln!(
        "full budget: {} KiB held while it was, peak {} KiB; {} KiB of changes sent in {:?}; {ended} streams were ended",
        held / KIB,
        peak / KIB,
        bytes / KIB,
        began.elapsed()
    );
    // The changes themselves, which each conversation has and keeps for those
    // who missed them.
    let changes = 4 * CHATS * CHANGES * CHANGE;
    assert!(held <= changes + 4 * MIB, "{} KiB held", held / KIB);
    assert!(peak <= DEVICE + changes, "{} MiB held", peak / MIB);
    assert!(bytes <= CHATS * EACH * CHANGES * (CHANGE + 500));
    assert!(ended <= turns, "{ended} were ended");
}

/// Chats on a full device that each get one change too long for what is kept
/// for small ones, all at once and nothing after it: every one ends up current
/// while the device stays full. Then the one that has the place they share
/// stops reading: the others still get theirs, and it is told to open again.
/// With 20 that don't read waiting, one that is read is still current soon.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load test: run alone, by the Rust CI step for it"]
async fn given_chats_catching_up_on_a_full_device_should_never_stop_quietly() {
    const CHATS: usize = 8;
    const UNREAD: usize = 20;
    let limit = Duration::from_secs(10);
    let daemon = Daemon::start().await;
    let phone = daemon.phone();
    let mux = daemon.mux(&phone).await;
    let mut chats = Vec::new();
    for _ in 0..CHATS {
        let chat = daemon.chat(5, 2_000).await;
        let mut stream = Stream::open(&mux, &subscribe(&chat)).await;
        whole(stream.reply().await);
        chats.push((chat, stream));
    }
    let budget = daemon.computer.engine.mesh_budget();
    let member = budget.member(&phone.member_id);
    let _full = member.try_charge(member.free(), false).unwrap();
    let full = member.used();
    let change = async |chat: &ChatSession, id: &str, bytes: usize| {
        let item = message(id, text(1, bytes));
        chat.apply_host_events(vec![Event::Item { item }]).await;
    };
    // All read at once. The change comes alone, or with the whole chat where
    // it is longer than a place holds.
    let current = async |chats: Vec<(Arc<ChatSession>, Stream)>| {
        let mut readers = tokio::task::JoinSet::new();
        for (chat, mut stream) in chats {
            readers.spawn(async move {
                let end = chat.snapshot().await.revision;
                let caught_up = async {
                    loop {
                        let revision = match stream.reply().await {
                            Response::ConversationUpdate { revision, .. } => revision,
                            Response::ConversationSubscribed { snapshot, .. } => snapshot.revision,
                            other => panic!("{other:?}"),
                        };
                        if revision == end {
                            return;
                        }
                    }
                };
                let caught_up = tokio::time::timeout(limit, caught_up).await;
                caught_up.expect("a chat stopped quietly");
                (chat, stream)
            });
        }
        readers.join_all().await
    };

    for (round, bytes) in [20_000, 200_000].into_iter().enumerate() {
        for (chat, _) in &chats {
            change(chat, &format!("all{round}"), bytes).await;
        }
        chats = current(chats).await;
    }

    let (stalled, mut unread) = chats.remove(0);
    let settled = async |bytes: usize| {
        while member.used() != bytes {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let given_back = tokio::time::timeout(limit, settled(full)).await;
    given_back.expect("what they took is given back");
    change(&stalled, "unread", 100_000).await;
    let taken = tokio::time::timeout(limit, settled(full + 256 * KIB)).await;
    taken.expect("it has the place");
    for (chat, _) in &chats {
        change(chat, "beside", 20_000).await;
    }
    let began = Instant::now();
    let mut chats = current(chats).await;
    eprintln!(
        "{} chats caught up in {:?} beside one that stopped reading",
        chats.len(),
        began.elapsed()
    );
    let told =
        async { while !String::from_utf8_lossy(unread.line().await).contains("OPENING_ENDED") {} };
    let told = tokio::time::timeout(limit, told).await;
    told.expect("it is told");
    let mut again = Stream::open(&mux, &subscribe(&stalled)).await;
    let snapshot = tokio::time::timeout(limit, again.reply()).await;
    let end = stalled.snapshot().await.revision;
    assert_eq!(whole(snapshot.expect("it opens")).revision, end);

    // Many that stopped reading wait before one that was opened after them and
    // is read: it doesn't wait for each of them.
    let (read, _) = chats.pop().unwrap();
    let mut waiting = Vec::new();
    for at in 0..UNREAD {
        let mut stream = Stream::open(&mux, &subscribe(&chats[at % chats.len()].0)).await;
        whole(stream.reply().await);
        waiting.push(stream);
    }
    let mut stream = Stream::open(&mux, &subscribe(&read)).await;
    whole(stream.reply().await);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let full = member.used();
    for (chat, _) in &chats {
        change(chat, "many", 100_000).await;
    }
    let taken = tokio::time::timeout(limit, settled(full + 256 * KIB)).await;
    taken.expect("they wait for their turn");
    change(&read, "last", 20_000).await;
    let began = Instant::now();
    current(vec![(read, stream)]).await;
    let took = began.elapsed();
    eprintln!("one that is read is current after {took:?}, behind {UNREAD} that aren't");
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert!(member.free() < 8 * KIB, "the device was full throughout");
}

/// The time from a key to its echo, `count` times over.
async fn echoes(terminal: &mut Stream, agent: &str, count: usize) -> Vec<Duration> {
    let mut took = Vec::new();
    for at in 0..count {
        let key = [b'a' + (at % 26) as u8];
        let input = serde_json::json!({"type": "input", "agent_id": agent, "data": hex(&key)});
        let began = Instant::now();
        terminal.send(&serde_json::from_value(input).unwrap()).await;
        loop {
            match terminal.reply().await {
                Response::Output { data, .. } if data.contains(&key[0]) => break,
                Response::Error { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
        took.push(began.elapsed());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    took.sort();
    took
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A terminal beside 200 idle conversations and one that never stops: its
/// echo waits a bounded while longer than on an idle session, and an idle
/// stream costs the daemon no more than the budget says.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load test: run alone, by the Rust CI step for it"]
async fn given_a_terminal_beside_200_idle_streams_and_a_busy_one_should_still_echo_quickly() {
    const IDLE: usize = 200;
    let daemon = Daemon::start().await;
    let (chat, bulk) = (daemon.chat(1, 100).await, daemon.chat(500, 8_000).await);
    let agent = daemon.terminal("stty -icanon -echo; exec cat").await;
    let phone = daemon.phone();
    let mux = daemon.mux(&phone).await;
    let attach = serde_json::json!({"type": "attach", "agent_id": agent});
    let attach: Request = serde_json::from_value(attach).unwrap();
    let mut terminal = Stream::open(&mux, &attach).await;
    // Past the shell's start.
    echoes(&mut terminal, &agent, 20).await;
    let alone = echoes(&mut terminal, &agent, 100).await;

    let before = daemon.settled().await;
    let mut idle = Vec::new();
    for _ in 0..IDLE {
        let mut stream = Stream::open(&mux, &subscribe(&chat)).await;
        whole(stream.reply().await);
        idle.push(stream);
    }
    let each = (daemon.settled().await.saturating_sub(before)) / IDLE;
    let charged = pu_transport::mux::CHANNEL_COST + pu_transport::mux::FLOOR_WINDOW;

    let busy = tokio::spawn({
        let mux = mux.clone();
        async move {
            loop {
                let mut stream = Stream::open(&mux, &subscribe(&bulk)).await;
                stream.snapshot_hash().await;
            }
        }
    });
    let beside = echoes(&mut terminal, &agent, 100).await;
    busy.abort();
    eprintln!(
        "echo: p50 {:?} and p95 {:?} alone, {:?} and {:?} beside; an idle stream holds {each} bytes",
        alone[50], alone[95], beside[50], beside[95]
    );
    assert!(each <= charged, "{each} bytes, {charged} charged");
    // The slack is one turn of the busy stream on a slow machine.
    let bound = alone[95] * 5 + Duration::from_millis(20);
    assert!(beside[50] <= bound, "{:?}, {bound:?} allowed", beside[50]);
}

/// A session whose client breaks no rule and reads nothing.
struct Raw {
    read: ReadHalf<Tls>,
    write: WriteHalf<Tls>,
}

impl Raw {
    async fn start(daemon: &Daemon, device: &Credentials) -> Self {
        let (mut read, mut write) = tokio::io::split(daemon.dial(device).await);
        let mut hello = [0; 8];
        read.read_exact(&mut hello).await.unwrap();
        assert_eq!(hello, pu_transport::mux::HELLO);
        write.write_all(&hello).await.unwrap();
        Self { read, write }
    }

    /// The channels the daemon opened: `count`, or as many as it does in a
    /// second.
    async fn opened(&mut self, count: usize) -> Vec<u32> {
        let mut opened = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            while opened.len() < count {
                match frame::read_frame(&mut self.read).await {
                    Ok(Some(Frame::OpenOk { id, .. })) => opened.push(id),
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
        })
        .await;
        opened
    }

    /// Writes what the daemon takes within `limit`.
    async fn flood(&mut self, frames: impl IntoIterator<Item = Frame>, limit: Duration) {
        let _ = tokio::time::timeout(limit, async {
            for frame in frames {
                if self.write.write_all(&frame.to_bytes()).await.is_err() {
                    return;
                }
            }
            let _ = self.write.flush().await;
        })
        .await;
    }
}

/// Channels opened by the thousand, long lines never finished, pings nobody
/// reads the answers to, and `blocked` that isn't so: without an authorized
/// request, all of it fits in 8 MiB, and another device doesn't notice.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load test: run alone, by the Rust CI step for it"]
async fn given_a_flood_with_no_request_should_hold_8_mib_at_most() {
    let daemon = Daemon::start().await;
    let (stranger, phone) = (daemon.stranger("other"), daemon.phone());
    let mux = daemon.mux(&phone).await;
    let mut raw = Raw::start(&daemon, &stranger).await;
    let before = daemon.settled().await;
    daemon.heap.peak();

    let opens = (1..=4096).map(|id| Frame::Open {
        id,
        credit: u32::MAX,
    });
    raw.flood(opens, Duration::from_secs(5)).await;
    // The channels it did open: a request that never ends on each.
    let opened = raw.opened(300).await;
    assert!(!opened.is_empty(), "some channels open");
    let window = pu_transport::mux::FLOOR_WINDOW;
    let lines = opened.iter().flat_map(|&id| {
        let mut bytes = br#"{"type":"input","agent_id":""#.to_vec();
        bytes.resize(window, b'x');
        [Frame::Data { id, bytes }, Frame::Blocked { id }]
    });
    let live = daemon.settled().await.saturating_sub(before);
    eprintln!(
        "{} opened: {} KiB, {} each",
        opened.len(),
        live / KIB,
        live / opened.len()
    );
    raw.flood(lines, Duration::from_secs(5)).await;
    let live = daemon.settled().await.saturating_sub(before);
    eprintln!("lines: {} KiB, {} each", live / KIB, live / opened.len());
    let pings = std::iter::repeat_with(|| Frame::Ping { data: [1; 8] }).take(400_000);
    raw.flood(pings, Duration::from_secs(4)).await;

    let began = Instant::now();
    let hello = Request::DeviceHello {
        protocol_version: PROTOCOL_VERSION,
    };
    for _ in 0..20 {
        let reply = Stream::open(&mux, &hello).await.reply().await;
        assert!(matches!(reply, Response::DeviceHello(_)), "{reply:?}");
    }
    let answered = began.elapsed() / 20;
    let peak = daemon.heap.peak().saturating_sub(before);
    eprintln!(
        "flood: {} KiB held; another device's answer {answered:?}",
        peak / KIB
    );
    // The session itself: its queue of answers, buffers, TLS.
    let session = MIB;
    assert!(peak <= 8 * MIB + session, "{} KiB held", peak / KIB);
    assert!(answered < Duration::from_secs(1), "{answered:?}");
}

/// Endless credit granted for replies nobody reads: the daemon builds no
/// more than it can hand over.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load test: run alone, by the Rust CI step for it"]
async fn given_endless_credit_and_no_reading_should_hold_a_batch_a_stream_at_most() {
    const STREAMS: u32 = 100;
    let daemon = Daemon::start().await;
    let chat = daemon.chat(500, 8_000).await;
    let phone = daemon.phone();
    let mut raw = Raw::start(&daemon, &phone).await;
    let before = daemon.settled().await;
    let opens = (1..=STREAMS).map(|id| Frame::Open {
        id,
        credit: u32::MAX,
    });
    raw.flood(opens, Duration::from_secs(5)).await;
    assert_eq!(raw.opened(STREAMS as usize).await.len(), STREAMS as usize);
    let requests = (1..=STREAMS).map(|id| Frame::Data {
        id,
        bytes: line_of(&subscribe(&chat)),
    });
    raw.flood(requests, Duration::from_secs(5)).await;
    let first = daemon.settled().await.saturating_sub(before);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let later = daemon.settled().await.saturating_sub(before);
    let peak = daemon.heap.peak().saturating_sub(before);
    eprintln!(
        "unread: {} KiB, then {} KiB; peak {} KiB",
        first / KIB,
        later / KIB,
        peak / KIB
    );
    assert!(peak <= DEVICE, "{} KiB held", peak / KIB);
    assert!(first >= STREAMS as usize * 16 * KIB, "nothing is served");
    assert!(
        later <= first + MIB,
        "it grows: {first}, then {later} bytes"
    );
    drop(raw);
}

/// Windows filled a byte at a time, on channels whose requests wait to be
/// answered: what each small frame would take beside its byte isn't held.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load test: run alone, by the Rust CI step for it"]
async fn given_windows_full_of_one_byte_frames_should_hold_8_mib_at_most() {
    const CHANNELS: u32 = 150;
    let daemon = Daemon::start().await;
    let stranger = daemon.stranger("other");
    let mut raw = Raw::start(&daemon, &stranger).await;
    let before = daemon.settled().await;
    daemon.heap.peak();
    // No credit: the answer to the request can't be written.
    let opens = (1..=CHANNELS).map(|id| Frame::Open { id, credit: 0 });
    raw.flood(opens, Duration::from_secs(5)).await;
    assert_eq!(raw.opened(CHANNELS as usize).await.len(), CHANNELS as usize);
    let hello = line_of(&Request::DeviceHello {
        protocol_version: PROTOCOL_VERSION,
    });
    let left = pu_transport::mux::FLOOR_WINDOW - 2 * hello.len();
    let began = Instant::now();
    for id in 1..=CHANNELS {
        // The second request is what stays unread, with all that follows.
        let mut bytes = Frame::Data {
            id,
            bytes: hello.repeat(2),
        }
        .to_bytes();
        for _ in 0..left {
            bytes.extend(
                Frame::Data {
                    id,
                    bytes: vec![b'x'],
                }
                .to_bytes(),
            );
        }
        raw.write.write_all(&bytes).await.unwrap();
    }
    raw.write.flush().await.unwrap();
    let live = daemon.settled().await.saturating_sub(before);
    let peak = daemon.heap.peak().saturating_sub(before);
    eprintln!(
        "one-byte frames: {} KiB held, peak {} KiB, sent in {:?}",
        live / KIB,
        peak / KIB,
        began.elapsed()
    );
    assert!(live >= CHANNELS as usize * left, "they are held: {live}");
    assert!(peak <= 9 * MIB, "{} KiB held", peak / KIB);
}

/// 150 attaches to a terminal with 4 MiB of output, and as many logs,
/// transcripts and git outputs, for a device that takes nothing: together
/// they hold what one device may. More channels would wait for room.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load test: run alone, by the Rust CI step for it"]
async fn given_replies_of_every_kind_and_no_reading_should_stay_within_the_budget() {
    const STREAMS: u32 = 300;
    let daemon = Daemon::start().await;
    let agent = daemon
        .terminal("yes 0123456789012345678901234567890123456789 | head -c 6000000; sleep 600")
        .await;
    let (buffer, ..) = daemon
        .computer
        .engine
        .get_attach_handles(&agent)
        .await
        .unwrap();
    for _ in 0..600 {
        if buffer.current_offset() >= 6_000_000 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(buffer.len() > 4_000_000, "{}", buffer.len());
    std::fs::write(format!("{}/big", daemon.root), text(0, 5_000_000)).unwrap();
    for args in [
        &["init", "-q"][..],
        &["add", "big"],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "big",
        ],
    ] {
        let mut git = tokio::process::Command::new("git");
        crate::git::clear_hook_git_env(&mut git);
        let done = git
            .arg("-C")
            .arg(&daemon.root)
            .args(args)
            .status()
            .await
            .unwrap();
        assert!(done.success(), "git {args:?}");
    }
    let phone = daemon.phone();
    grant(&daemon.computer, &phone, &["logs", "read", "git_exec"]);
    let mut raw = Raw::start(&daemon, &phone).await;
    let before = daemon.settled().await;
    daemon.heap.peak();
    let request = |id: u32| {
        let request = match id % 4 {
            _ if id % 24 == 3 => serde_json::json!({
                "type": "git_exec", "cwd": daemon.root, "program": "git",
                "args": ["show", "HEAD:big"], "timeout_ms": 60_000,
            }),
            0 => serde_json::json!({"type": "attach", "agent_id": agent}),
            1 => serde_json::json!({"type": "attach", "agent_id": agent, "replay": "snapshot"}),
            2 => serde_json::json!({"type": "logs", "agent_id": agent, "tail": 4_194_304}),
            _ => serde_json::json!({
                "type": "read", "project_root": daemon.root, "agent_id": agent, "limit": 200,
            }),
        };
        let bytes = line_of(&serde_json::from_value(request).unwrap());
        Frame::Data { id, bytes }
    };
    let opens = (1..=STREAMS).map(|id| Frame::Open {
        id,
        credit: u32::MAX,
    });
    raw.flood(opens, Duration::from_secs(5)).await;
    assert_eq!(raw.opened(STREAMS as usize).await.len(), STREAMS as usize);
    raw.flood((1..=STREAMS).map(request), Duration::from_secs(5))
        .await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let live = daemon.settled().await.saturating_sub(before);
    let peak = daemon.heap.peak().saturating_sub(before);
    let phone = daemon
        .computer
        .engine
        .mesh_budget()
        .member(&phone.member_id);
    eprintln!(
        "{STREAMS} unread replies: {} KiB held, peak {} KiB, {} KiB charged",
        live / KIB,
        peak / KIB,
        phone.used() / KIB
    );
    assert!(live > 8 * MIB, "nothing is served: {} KiB", live / KIB);
    assert!(peak <= DEVICE + MIB, "{} MiB held", peak / MIB);
    drop(raw);
}

/// A phone whose unread replies take all they may, with more of them waiting,
/// still opens a terminal, sees its screen and has a tiny request answered; and
/// cancels some, which needs no channel, to get the next long one. With the
/// reserve taken too, a channel opens once a long reply is read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load test: run alone, by the Rust CI step for it"]
async fn given_a_device_full_of_unread_replies_should_still_open_a_terminal() {
    const UNREAD: usize = 40;
    let daemon = Daemon::start().await;
    let busy = daemon
        .terminal("yes 0123456789012345678901234567890123456789 | head -c 6000000; sleep 600")
        .await;
    let quiet = daemon.terminal("echo ready; sleep 600").await;
    let handles = daemon.computer.engine.get_attach_handles(&busy).await;
    let buffer = handles.unwrap().0;
    let written = async {
        while buffer.current_offset() < 6_000_000 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let limit = Duration::from_secs(60);
    tokio::time::timeout(limit, written).await.expect("output");
    let phone = daemon.phone();
    grant(&daemon.computer, &phone, &["logs"]);
    let budget = daemon.computer.engine.mesh_budget();
    let member = budget.member(&phone.member_id);
    let mux = daemon.mux(&phone).await;
    let request = |json| serde_json::from_value::<Request>(json).unwrap();
    let logs = request(serde_json::json!({"type": "logs", "agent_id": busy, "tail": 4_000_000}));
    let within = |seconds| Duration::from_secs(seconds);
    let hello = Request::DeviceHello {
        protocol_version: PROTOCOL_VERSION,
    };
    let before = member.used();

    // As many as fit, none of which waits for what the first gives back. The
    // first byte says that a reply is made, and charged what it takes.
    let mut unread = Vec::new();
    while member.free() >= member.limit() / 4 {
        let mut stream = Stream::open(&mux, &logs).await;
        let made = tokio::time::timeout(within(30), stream.read.fill_buf()).await;
        assert!(!made.expect("it fits").unwrap().is_empty());
        unread.push(stream);
    }
    let nothing_left = member.exhaust();
    let mut opening = std::pin::pin!(Stream::open(&mux, &hello));
    let early = tokio::time::timeout(within(1), &mut opening).await;
    assert!(early.is_err(), "there is room after all");
    let read = tokio::time::timeout(within(30), unread.remove(0).reply()).await;
    assert!(matches!(read, Ok(Response::LogsResult { .. })));
    let opened = tokio::time::timeout(within(10), opening).await;
    drop(opened.expect("a channel opens once one is read"));
    drop(nothing_left);

    for _ in 0..UNREAD {
        let open = tokio::time::timeout(Duration::from_secs(5), Stream::open(&mux, &logs));
        unread.push(open.await.expect("a channel opens beside them"));
    }
    let mut last = unread.pop().unwrap();
    let early = tokio::time::timeout(within(3), last.reply()).await;
    assert!(early.is_err(), "a long reply was made without room");
    let (used, free) = (member.used(), member.free());
    assert!(free < member.limit() / 4, "{} KiB are free", free / KIB);

    let attach = serde_json::json!({"type": "attach", "agent_id": quiet, "replay": "snapshot"});
    let attach = request(attach);
    let mut slowest = Duration::ZERO;
    let mut terminals = Vec::new();
    for _ in 0..20 {
        let began = Instant::now();
        let screen = async {
            let mut stream = Stream::open(&mux, &attach).await;
            while !matches!(stream.reply().await, Response::Output { .. }) {}
            stream
        };
        let screen = tokio::time::timeout(Duration::from_secs(2), screen).await;
        terminals.push(screen.expect("a terminal opens beside them"));
        let answer = async { Stream::open(&mux, &hello).await.reply().await };
        let answer = tokio::time::timeout(within(2), answer).await;
        assert!(matches!(answer, Ok(Response::DeviceHello(_))));
        slowest = slowest.max(began.elapsed());
    }

    drop(unread);
    let began = Instant::now();
    let long = tokio::time::timeout(Duration::from_secs(30), last.reply()).await;
    assert!(matches!(long, Ok(Response::LogsResult { .. })));
    eprintln!(
        "{UNREAD} unread long replies: {} of {} KiB used; a terminal opens and a tiny request is answered in {slowest:?} at most; the last reply {:?} after the others are cancelled",
        used / KIB,
        member.limit() / KIB,
        began.elapsed()
    );
    drop((last, terminals));
    let given_back = async {
        while member.used() > before {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let given_back = tokio::time::timeout(within(10), given_back).await;
    assert!(
        given_back.is_ok(),
        "{} KiB are still charged",
        member.used() / KIB
    );
}

/// What a person opens on a phone whose unread replies take all they may: a
/// terminal with a full history and a long chat, both to their end and with
/// what comes after. Openings nobody reads take every place there is for that,
/// and the next ones still open.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load test: run alone, by the Rust CI step for it"]
async fn given_a_device_full_of_unread_replies_should_still_open_a_long_screen_and_a_chat() {
    const LINES: usize = 1_000;
    const PLACES: usize = 4;
    let limit = Duration::from_secs(10);
    let daemon = Daemon::start().await;
    let agent = daemon
        .terminal("i=0; while [ $i -lt 1100 ]; do printf 'line %04d %0108d\\n' $i 0; i=$((i+1)); done; cat")
        .await;
    let handles = daemon.computer.engine.get_attach_handles(&agent).await;
    let buffer = handles.unwrap().0;
    let written = async {
        while !String::from_utf8_lossy(&buffer.read_tail(400)).contains("line 1099") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(limit, written).await.expect("output");
    let chat = daemon.chat(200, 8_000).await;
    let long = message("long", text(7, 500_000));
    chat.apply_host_events(vec![Event::Item { item: long }])
        .await;
    let phone = daemon.phone();
    let member = daemon
        .computer
        .engine
        .mesh_budget()
        .member(&phone.member_id);
    let mux = daemon.mux(&phone).await;
    let before = member.used();
    let _unread = member.try_charge(member.free(), false).unwrap();
    let full = member.used();
    let attach = serde_json::json!({"type": "attach", "agent_id": agent, "replay": "snapshot"});
    let attach: Request = serde_json::from_value(attach).unwrap();
    let shown = async |stream: &mut Stream, until: &str| {
        let mut shown = String::new();
        while !shown.contains(until) {
            match stream.reply().await {
                Response::Output { data, .. } => shown += &String::from_utf8_lossy(&data),
                Response::AttachReady { .. } => {}
                other => panic!("{other:?}"),
            }
        }
        shown
    };
    let open_both = async || {
        let began = Instant::now();
        let mut terminal = Stream::open(&mux, &attach).await;
        let screen = shown(&mut terminal, "line 1099").await;
        let screen_after = began.elapsed();
        let mut conversation = Stream::open(&mux, &subscribe(&chat)).await;
        let snapshot = whole(conversation.reply().await);
        let took = (screen_after, began.elapsed() - screen_after);
        (terminal, screen, conversation, snapshot, took)
    };

    let opened = tokio::time::timeout(limit, open_both()).await;
    let (mut terminal, screen, mut conversation, snapshot, took) =
        opened.expect("both open beside them");
    let lines = screen.matches("line ").count();
    assert!(lines >= LINES, "{lines} lines");
    let whole_chat = chat.snapshot().await;
    let (got, all) = (texts(&snapshot), texts(&whole_chat));
    assert_eq!(got.len(), all.len());
    assert!(got[..200] == all[..200]);
    assert!(got[200].contains("[cut: "), "too long for its place");
    // What comes after arrives too, though there is still no room for more.
    let typed = Request::Input {
        agent_id: agent.clone(),
        data: format!("{}\n", "typed ".repeat(20)).into_bytes(),
        submit: false,
        cancel_on_disconnect: false,
    };
    terminal.send(&typed).await;
    let changed = message("m1", text(3, 10_000));
    chat.apply_host_events(vec![Event::Item { item: changed }])
        .await;
    let after = async {
        shown(&mut terminal, "typed typed").await;
        conversation.reply().await
    };
    let after = tokio::time::timeout(limit, after).await;
    assert!(matches!(
        after.expect("the streams go on"),
        Response::ConversationUpdate { .. }
    ));
    // One change that is too long for what is left arrives as well, with
    // nothing published after it: alone, or with the chat if it is longer
    // than a place holds.
    for (id, bytes) in [("m2", 20_000), ("m3", 200_000), ("m4", 600_000)] {
        let changed = message(id, text(4, bytes));
        chat.apply_host_events(vec![Event::Item { item: changed }])
            .await;
        let whole_chat = chat.snapshot().await;
        let caught_up = async {
            loop {
                match conversation.reply().await {
                    Response::ConversationSubscribed { snapshot, .. }
                        if snapshot.revision == whole_chat.revision =>
                    {
                        assert!(bytes > 100_000, "the whole chat for {bytes} bytes");
                        let at = snapshot.items.iter().position(|item| item.id == id);
                        return snapshot.items[at.unwrap()].clone();
                    }
                    Response::ConversationUpdate {
                        revision, event, ..
                    } if revision == whole_chat.revision => match *event {
                        Event::Item { item } => return item,
                        other => panic!("{other:?}"),
                    },
                    _ => {}
                }
            }
        };
        let got = tokio::time::timeout(limit, caught_up).await;
        let got = got.unwrap_or_else(|_| panic!("a change of {bytes} bytes never came"));
        let ItemBody::AssistantMessage { text: got } = got.body else {
            panic!("{got:?}");
        };
        assert!(got == text(4, bytes) || bytes > 100_000 && got.contains("[cut: "));
    }

    let idle = member.used();
    let mut unread = Vec::new();
    for at in 0..PLACES {
        let request = if at % 2 == 0 {
            attach.clone()
        } else {
            subscribe(&chat)
        };
        unread.push(Stream::open(&mux, &request).await);
    }
    let taken = async {
        while member.used() < idle + PLACES * 256 * KIB {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let taken = tokio::time::timeout(limit, taken).await;
    taken.expect("each has a place");
    let opened = tokio::time::timeout(limit, open_both()).await;
    let (.., late) = opened.expect("both open in the places of those");
    eprintln!(
        "a full device opens {} KiB of screen in {:?} and a chat of {} KiB in {:?}; with every \
         place taken by unread ones, in {:?} and {:?}",
        screen.len() / KIB,
        took.0,
        pu_core::protocol::json_len(&whole_chat) / KIB,
        took.1,
        late.0,
        late.1
    );
    // Those that lost their place are told, once they read again.
    let mut ended = 0;
    for stream in &mut unread {
        let to_end = async {
            loop {
                let line = String::from_utf8_lossy(stream.line().await).into_owned();
                if line.contains("OPENING_ENDED") {
                    let error: Response = serde_json::from_str(&line).unwrap();
                    assert!(matches!(error, Response::Error { .. }));
                    return;
                }
            }
        };
        ended += usize::from(tokio::time::timeout(limit / 10, to_end).await.is_ok());
    }
    assert!((1..PLACES).contains(&ended), "{ended} were ended");

    drop((terminal, conversation, unread));
    let given_back = async {
        while member.used() > full {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let given_back = tokio::time::timeout(limit, given_back).await;
    assert!(given_back.is_ok(), "{} over {full}", member.used());
    drop(_unread);
    assert!(member.used() <= before);
}

/// A 20 MB conversation that changes all the while: what arrives, with the
/// changes that follow, is the conversation as it ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load test: run alone, by the Rust CI step for it"]
async fn given_a_20_mb_conversation_that_changes_should_arrive_as_it_is() {
    const CHANGES: usize = 300;
    let daemon = Daemon::start().await;
    let chat = daemon.chat(2_500, 8_000).await;
    let phone = daemon.phone();
    let mux = daemon.mux(&phone).await;
    let before = daemon.settled().await;
    daemon.heap.peak();
    let changing = daemon.on({
        let chat = chat.clone();
        async move {
            for at in 0..CHANGES {
                let changed = message(&format!("m{}", at * 37 % 2_500), format!("changed {at}"));
                let added = message(&format!("new{at}"), text(at, 500));
                let events = [changed, added].map(|item| Event::Item { item });
                chat.apply_host_events(events.to_vec()).await;
                tokio::time::sleep(Duration::from_millis(3)).await;
            }
        }
    });
    let reading = async {
        let mut stream = Stream::open(&mux, &subscribe(&chat)).await;
        let first = whole(stream.reply().await);
        assert!(stream.bytes > 18 * MIB, "{} bytes", stream.bytes);
        (stream, first)
    };
    let ((), (mut stream, first)) = tokio::join!(changing, reading);
    let end = 2 * CHANGES as u64;
    let sent_at = first.revision;
    let mut mirror = Conversation::mirror(first);
    while mirror.snapshot().revision < end {
        match stream.reply().await {
            Response::ConversationUpdate {
                event, revision, ..
            } => {
                assert_eq!(revision, mirror.snapshot().revision + 1);
                mirror.apply(&event, 0);
            }
            Response::ConversationSubscribed { snapshot, .. } => {
                mirror = Conversation::mirror(*snapshot);
            }
            other => panic!("{other:?}"),
        }
    }
    let peak = daemon.heap.peak().saturating_sub(before);
    eprintln!(
        "20 MB sent at revision {sent_at} of {end}; peak {} KiB",
        peak / KIB
    );
    assert!(sent_at > 1, "it changed while it was sent");
    assert!(texts(mirror.snapshot()) == texts(&chat.snapshot().await));
    assert!(peak < 16 * MIB, "{} KiB held", peak / KIB);
}
