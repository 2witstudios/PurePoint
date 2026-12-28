//! Pane streams: something the daemon shows and a person drives, a browser tab
//! ([`BrowserPane`]) or a simulator ([`SimPane`]). Frames and state go out, the viewer's
//! ops come in; [`Viewed`] is what the two do differently.
//!
//! Ops on a pane's stream act as the person at the pane and default to what it attached
//! to. Input, resizes and frame acks are answered only on error; ops with a reply run
//! beside the stream, so a slow navigation never stalls frames. Any line that is not a
//! request for the attached thing ends the stream.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pu_core::protocol::{
    BrowserOp, BrowserTabInfo, Request, Response, SimClosedReason, SimInfo, SimOp,
};
use tokio::sync::{mpsc, watch};

use super::streams::{FrameGate, revoked_frame};
use super::{
    Frame, IpcReader, IpcWriter, parse_stream_request, read_frame, reject_frame_too_large,
    write_covered, write_end, write_response,
};
use crate::browser::{BrowserManager, Caller, tab};
use crate::engine::Engine;
use crate::parts::{Parts, newest};
use crate::principal::Principal;
use crate::sim::{self, Asker, SimError, SimManager, device::Sim};
use crate::viewers::InFlight;

/// A viewer that stops reading must not hold its stream (and what it shows) forever: a
/// write stuck this long ends the connection.
const WRITE_TIMEOUT: Duration = Duration::from_secs(20);

/// Ops with a reply (navigate, snapshot, install, …) one viewer stream may have running or
/// waiting to be written at once. Beyond it they are refused with [`Viewed::BUSY`].
const OPS_OUTSTANDING: usize = 8;

/// What a viewer's op waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Turn {
    /// The viewer drew this frame. The only op that drives nothing, so the only one a
    /// viewer who may just watch sends unrefused.
    Drawn(u64),
    /// Only the newest size counts; it is applied beside the stream.
    Resize,
    /// Quick, and run in stream order. Answered when `answer`, else only on error.
    InOrder { answer: bool },
    /// Runs beside the stream and always answers.
    Beside,
}

/// Something shown in panes.
pub(super) trait Viewed: Clone + Send + Sync + 'static {
    /// The refusal for too many ops at once.
    const BUSY: &'static str;
    type Op: Clone + Send + Sync + 'static;
    type State: Clone + Send + Sync + 'static;
    type Frame: Send + Sync + 'static;

    fn frames(&self) -> watch::Receiver<Option<Arc<Self::Frame>>>;
    fn states(&self) -> watch::Receiver<Self::State>;
    fn closed(&self) -> watch::Receiver<bool>;
    /// What went wrong with an op after it was answered.
    fn late(&self) -> Option<watch::Receiver<Option<SimError>>> {
        None
    }

    /// The frame's number, and the bytes of its picture.
    fn weigh(frame: &Self::Frame) -> (u64, usize);
    fn frame_line(&self, frame: &Self::Frame) -> Response;
    fn state_line(&self, state: Self::State) -> Response;
    fn closed_line(&self) -> Response;

    /// The op `request` carries, if it is one for this kind of pane.
    fn op(request: Request) -> Option<Self::Op>;
    /// Points `op` at what the stream shows and says how it runs, or refuses it.
    #[allow(clippy::result_large_err)]
    fn place(&self, op: &mut Self::Op) -> Result<Turn, Response>;
    /// The request `op` is checked as, for a peer.
    fn request(&self, op: Self::Op) -> Request;

    /// `ended` is set once the viewer has left.
    fn resize(&self, op: Self::Op, ended: &AtomicBool) -> impl Future<Output = Response> + Send;
    fn answer(&self, op: Self::Op, parts: Option<&Parts>) -> impl Future<Output = Response> + Send;
}

/// `write`, given up after [`WRITE_TIMEOUT`]. A timed-out write may have sent part of a
/// line, so the caller must close the connection on any error.
async fn bounded(write: impl Future<Output = std::io::Result<()>>) -> std::io::Result<()> {
    match tokio::time::timeout(WRITE_TIMEOUT, write).await {
        Ok(result) => result,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "viewer stopped reading",
        )),
    }
}

async fn write_bounded(writer: &mut IpcWriter, response: &Response) -> std::io::Result<()> {
    bounded(write_response(writer, response)).await
}

/// Set when a stream ends, however it returns: no more resizes start for a viewer that
/// has left (one already running finishes).
struct EndOnDrop(Arc<AtomicBool>);

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Applies the newest size a viewer sent, beside its stream, and reports only failures.
/// The slot holds one size: older ones are stale, and a viewer cannot queue them.
fn resizer<V: Viewed>(
    pane: &V,
    replies: mpsc::UnboundedSender<Reply>,
) -> (watch::Sender<Option<V::Op>>, EndOnDrop) {
    let (sizes, mut size) = watch::channel::<Option<V::Op>>(None);
    let ended = Arc::new(AtomicBool::new(false));
    let guard = EndOnDrop(ended.clone());
    let pane = pane.clone();
    tokio::spawn(async move {
        while size.changed().await.is_ok() {
            let Some(op) = size.borrow_and_update().clone() else {
                continue;
            };
            if ended.load(Ordering::SeqCst) {
                break;
            }
            // Rechecked once this resize's turn comes (another pane's may run first).
            let resp = pane.resize(op, &ended).await;
            if matches!(resp, Response::Error { .. }) && replies.send((resp, None)).is_err() {
                break;
            }
        }
    });
    (sizes, guard)
}

/// A reply, with the permit of the op that made it and what was set aside for it: an op
/// counts against [`OPS_OUTSTANDING`] until its reply is written, not just until it ran.
type Reply = (Response, Option<(Parts, tokio::sync::OwnedSemaphorePermit)>);

/// The next of [`Viewed::late`], or never.
async fn next_late(late: &mut Option<watch::Receiver<Option<SimError>>>) -> SimError {
    if let Some(late) = late {
        while late.changed().await.is_ok() {
            if let Some(error) = late.borrow_and_update().clone() {
                return error;
            }
        }
    }
    std::future::pending().await
}

/// Serves `pane` to one viewer. Returns whether the connection may go back to requests.
async fn pane_stream<V: Viewed>(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    revoked: &(dyn Fn() -> bool + Send + Sync),
    pane: &V,
    gate: &mut FrameGate<'_>,
) -> bool {
    let mut frames = pane.frames();
    let mut states = pane.states();
    let mut closed = pane.closed();
    let mut late = pane.late();
    // A frame drawn before this viewer arrived is still worth showing now.
    frames.mark_changed();
    let mut in_flight = InFlight::default();
    let (replies_tx, mut replies_rx) = mpsc::unbounded_channel::<Reply>();
    let ops = Arc::new(tokio::sync::Semaphore::new(OPS_OUTSTANDING));
    let (sizes, _end_resizes) = resizer(pane, replies_tx.clone());

    if *closed.borrow() {
        return write_bounded(writer, &pane.closed_line()).await.is_ok();
    }
    // The state always comes first: an error before it means that the attach was refused.
    // It may also have changed since the attach reply (another pane taking control, say).
    let state = states.borrow_and_update().clone();
    if write_bounded(writer, &pane.state_line(state))
        .await
        .is_err()
    {
        return false;
    }

    loop {
        tokio::select! {
            changed = frames.changed(), if in_flight.has_room() => {
                if changed.is_err() {
                    break;
                }
                let mut sent = None;
                let written = bounded(async {
                    let frame = newest(writer.account(), || {
                        let frame = frames.borrow_and_update().clone()?;
                        // The frame, its reply and the line.
                        let bytes = 3 * V::weigh(&frame).1;
                        Some((frame, bytes))
                    });
                    let (frame, _room) = match frame.await {
                        Ok(Some(frame)) => frame,
                        Ok(None) => return Ok(()),
                        Err(too_large) => return write_response(writer, &too_large.into()).await,
                    };
                    sent = Some(V::weigh(&frame).0);
                    write_covered(writer, &pane.frame_line(&frame)).await
                });
                if written.await.is_err() {
                    return false;
                }
                if let Some(seq) = sent {
                    in_flight.sent(seq);
                }
            }
            changed = states.changed() => {
                if changed.is_err() {
                    break;
                }
                let state = states.borrow_and_update().clone();
                if write_bounded(writer, &pane.state_line(state)).await.is_err() {
                    return false;
                }
            }
            changed = closed.changed() => {
                if changed.is_err() || *closed.borrow() {
                    return write_bounded(writer, &pane.closed_line()).await.is_ok();
                }
            }
            error = next_late(&mut late) => {
                let line = Response::error(error.code, error.message);
                if write_bounded(writer, &line).await.is_err() {
                    return false;
                }
            }
            Some((reply, held)) = replies_rx.recv() => {
                let written = match &held {
                    Some((parts, _)) => bounded(write_end(writer, parts, &reply)).await,
                    None => write_bounded(writer, &reply).await,
                };
                drop(held);
                if written.is_err() {
                    return false;
                }
            }
            frame = read_frame(reader, partial) => {
                let line = match frame {
                    Ok(Frame::Line(line)) => line,
                    Ok(Frame::Eof) => return false,
                    Ok(Frame::TooLarge) => {
                        // Bounded like every write here, so a viewer that sends an
                        // oversized line and stops reading cannot hold the stream.
                        let _ = tokio::time::timeout(
                            WRITE_TIMEOUT,
                            reject_frame_too_large(writer),
                        )
                        .await;
                        return false;
                    }
                    Err(_) => return false,
                };
                if revoked() {
                    let _ = write_bounded(writer, &revoked_frame()).await;
                    return false;
                }
                let Some(mut op) = parse_stream_request(&line).and_then(V::op) else {
                    break;
                };
                let turn = match pane.place(&mut op) {
                    Ok(turn) => turn,
                    Err(refused) => {
                        if write_bounded(writer, &refused).await.is_err() {
                            return false;
                        }
                        continue;
                    }
                };
                if let Turn::Drawn(seq) = turn {
                    in_flight.drawn(seq);
                    continue;
                }
                // Every op that drives is checked as its own request, so the right to
                // attach alone only watches (as `attach` without `input` does,
                // MESH-ISSUE.56).
                if !gate.allows(writer, &pane.request(op.clone())).await {
                    continue;
                }
                match turn {
                    Turn::Drawn(_) => unreachable!("handled above"),
                    Turn::Resize => {
                        sizes.send_replace(Some(op));
                    }
                    Turn::InOrder { answer } => {
                        let resp = pane.answer(op, None).await;
                        if (answer || matches!(resp, Response::Error { .. }))
                            && write_bounded(writer, &resp).await.is_err()
                        {
                            return false;
                        }
                    }
                    Turn::Beside => {
                        // Acks, input and teardown never wait on this cap; only ops that
                        // answer with a reply do, and past it the viewer is told to wait.
                        let Ok(permit) = ops.clone().try_acquire_owned() else {
                            let refused = Response::error(
                                V::BUSY,
                                "too many requests are waiting on this stream; retry when one finishes",
                            );
                            if write_bounded(writer, &refused).await.is_err() {
                                return false;
                            }
                            continue;
                        };
                        let pane = pane.clone();
                        let replies = replies_tx.clone();
                        let parts = Parts::wire(writer.account()).0;
                        tokio::spawn(async move {
                            let resp = pane.answer(op, Some(&parts)).await;
                            let _ = replies.send((resp, Some((parts, permit))));
                        });
                    }
                }
            }
        }
    }
    true
}

/// A browser tab in a pane.
#[derive(Clone)]
struct BrowserPane {
    browsers: Arc<BrowserManager>,
    project: String,
    tab: Arc<tab::Tab>,
    caller: Caller,
}

impl Viewed for BrowserPane {
    const BUSY: &'static str = "BROWSER_BUSY";
    type Op = BrowserOp;
    type State = BrowserTabInfo;
    type Frame = tab::Frame;

    fn frames(&self) -> watch::Receiver<Option<Arc<tab::Frame>>> {
        self.tab.subscribe_frames()
    }

    fn states(&self) -> watch::Receiver<BrowserTabInfo> {
        self.tab.subscribe_info()
    }

    fn closed(&self) -> watch::Receiver<bool> {
        self.tab.subscribe_closed()
    }

    fn weigh(frame: &tab::Frame) -> (u64, usize) {
        (frame.seq, frame.data.len())
    }

    fn frame_line(&self, frame: &tab::Frame) -> Response {
        Response::BrowserFrame {
            tab_id: self.tab.id.clone(),
            seq: frame.seq,
            data: frame.data.clone(),
            width: frame.width,
            height: frame.height,
        }
    }

    fn state_line(&self, tab: BrowserTabInfo) -> Response {
        Response::BrowserTabState { tab }
    }

    fn closed_line(&self) -> Response {
        Response::BrowserTabClosed {
            tab_id: self.tab.id.clone(),
        }
    }

    fn op(request: Request) -> Option<BrowserOp> {
        match request {
            Request::Browser { op, .. } => Some(op),
            _ => None,
        }
    }

    fn place(&self, op: &mut BrowserOp) -> Result<Turn, Response> {
        // A pane's stream is scoped to the tab it attached to: it cannot open tabs, and an
        // op naming another tab is refused, so a pane can never drive, type into or take
        // control of a tab it is not showing.
        if matches!(op, BrowserOp::Open { .. }) {
            return Err(Response::error(
                "BROWSER_NOT_ON_STREAM",
                "open a tab with a plain browser request, then attach to it",
            ));
        }
        if op.tab_id().is_some_and(|named| named != self.tab.id) {
            return Err(Response::error(
                "BROWSER_OTHER_TAB",
                format!("this stream is attached to tab {}", self.tab.id),
            ));
        }
        op.default_tab(&self.tab.id);
        Ok(match op {
            BrowserOp::FrameAck { seq, .. } => Turn::Drawn(*seq),
            BrowserOp::Resize { .. } => Turn::Resize,
            // Control only flips the driver; run in stream order, it can never land after
            // this viewer's teardown handed the tab back.
            BrowserOp::Control { .. } => Turn::InOrder { answer: true },
            BrowserOp::Input { .. } => Turn::InOrder { answer: false },
            _ => Turn::Beside,
        })
    }

    fn request(&self, op: BrowserOp) -> Request {
        Request::Browser {
            project_root: self.project.clone(),
            op,
        }
    }

    async fn resize(&self, op: BrowserOp, ended: &AtomicBool) -> Response {
        self.browsers
            .resize_for_viewer(&self.project, op, ended)
            .await
    }

    async fn answer(&self, op: BrowserOp, parts: Option<&Parts>) -> Response {
        match parts {
            Some(parts) => {
                self.browsers
                    .reply(&self.project, op, self.caller, parts)
                    .await
            }
            None => self.browsers.handle(&self.project, op, self.caller).await,
        }
    }
}

pub(super) async fn handle_browser_stream(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Engine,
    principal: &Principal,
    project_root: &str,
    tab_id: &str,
) -> bool {
    let browsers = engine.browsers().clone();
    let revoked = engine.revocation_fence(principal);
    let tab = match browsers.attach(project_root, Some(tab_id)).await {
        Ok(attached) => attached,
        Err(_) => {
            let closed = Response::BrowserTabClosed {
                tab_id: tab_id.to_string(),
            };
            return write_bounded(writer, &closed).await.is_ok();
        }
    };
    let pane = BrowserPane {
        browsers,
        project: project_root.to_string(),
        tab,
        caller: match principal {
            Principal::Peer(_) => Caller::RemoteViewer,
            Principal::Agent(_) => Caller::Agent,
            Principal::Local | Principal::Terminal(_) => Caller::Viewer,
        },
    };
    pane.tab.add_viewer();
    tracing::debug!(project_root, tab_id, "browser stream started");
    let opened = Request::BrowserAttach {
        project_root: project_root.to_string(),
        tab_id: Some(tab_id.to_string()),
    };
    let mut gate = FrameGate::new(engine, principal, &opened).await;
    let result = pane_stream(reader, partial, writer, &revoked, &pane, &mut gate).await;
    pane.tab.remove_viewer();
    tracing::debug!(project_root, tab_id, "browser stream ended");
    result
}

/// A simulator in a pane.
#[derive(Clone)]
struct SimPane {
    sims: SimManager,
    project: String,
    sim: Arc<Sim>,
    /// This pane, as the person at it.
    viewer: Arc<sim::device::Viewer>,
    /// Who does what this stream asks for.
    caller: sim::Caller,
}

impl SimPane {
    fn asker(&self) -> Asker<'_> {
        Asker {
            project: &self.project,
            peer: self.viewer.peer,
        }
    }
}

fn sim_closed(sim_id: &str, (reason, message): (SimClosedReason, String)) -> Response {
    Response::SimClosed {
        sim_id: sim_id.into(),
        reason,
        message,
    }
}

/// What ends a stream that could not start after all. Only one that is gone counts as
/// removed: any other refusal may pass, so a pane shows it as an error and tries again.
fn refused_attach(sim_id: &str, refused: sim::SimError) -> Response {
    let reason = match refused.code {
        "SIM_IN_USE" => SimClosedReason::InUse,
        "SIM_NOT_FOUND" => SimClosedReason::Removed,
        code => {
            return Response::Error {
                code: code.into(),
                message: refused.message,
                detail: None,
            };
        }
    };
    sim_closed(sim_id, (reason, refused.message))
}

impl Viewed for SimPane {
    const BUSY: &'static str = "SIM_BUSY";
    type Op = SimOp;
    type State = SimInfo;
    type Frame = sim::device::Frame;

    fn frames(&self) -> watch::Receiver<Option<Arc<sim::device::Frame>>> {
        self.sim.subscribe_frames()
    }

    fn states(&self) -> watch::Receiver<SimInfo> {
        self.sim.subscribe_info()
    }

    fn closed(&self) -> watch::Receiver<bool> {
        self.viewer.closed()
    }

    fn late(&self) -> Option<watch::Receiver<Option<SimError>>> {
        Some(self.viewer.failed())
    }

    fn weigh(frame: &sim::device::Frame) -> (u64, usize) {
        (frame.seq, frame.data.len())
    }

    fn frame_line(&self, frame: &sim::device::Frame) -> Response {
        Response::SimFrame {
            sim_id: self.sim.id.clone(),
            seq: frame.seq,
            data: frame.data.clone(),
            width: frame.width,
            height: frame.height,
            rotation: frame.rotation,
        }
    }

    fn state_line(&self, info: SimInfo) -> Response {
        Response::SimState {
            sim: self.asker().sees(info),
        }
    }

    fn closed_line(&self) -> Response {
        sim_closed(&self.sim.id, self.viewer.why())
    }

    fn op(request: Request) -> Option<SimOp> {
        match request {
            Request::Sim { op, .. } => Some(op),
            _ => None,
        }
    }

    fn place(&self, op: &mut SimOp) -> Result<Turn, Response> {
        // `open` here turns the shown simulator on again; it never starts another.
        let named = match op {
            SimOp::Open { sim, .. } => {
                let named = sim.replace(self.sim.id.clone());
                named.is_some_and(|named| named != self.sim.id)
            }
            _ => op.sim_id().is_some_and(|named| named != self.sim.id),
        };
        if named {
            return Err(Response::error(
                "SIM_OTHER",
                format!("this stream shows {}", self.sim.id),
            ));
        }
        op.default_sim(&self.sim.id);
        Ok(match op {
            SimOp::FrameAck { seq, .. } => Turn::Drawn(*seq),
            SimOp::Resize { .. } => Turn::Resize,
            SimOp::Control { .. } => Turn::InOrder { answer: true },
            SimOp::Input { .. } => Turn::InOrder { answer: false },
            _ => Turn::Beside,
        })
    }

    fn request(&self, op: SimOp) -> Request {
        Request::Sim {
            project_root: self.project.clone(),
            caller: None,
            op,
        }
    }

    async fn resize(&self, op: SimOp, ended: &AtomicBool) -> Response {
        if ended.load(Ordering::SeqCst) {
            return Response::Ok;
        }
        self.answer(op, None).await
    }

    async fn answer(&self, op: SimOp, parts: Option<&Parts>) -> Response {
        let answer = self.sims.handle(self.asker(), op, &self.caller).await;
        match parts {
            Some(parts) => parts.cover(answer),
            None => answer,
        }
    }
}

pub(super) async fn handle_sim_stream(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Engine,
    principal: &Principal,
    project_root: &str,
    sim_id: &str,
) -> bool {
    let sims = engine.sims().clone();
    let revoked = engine.revocation_fence(principal);
    let asker = Asker {
        project: project_root,
        peer: principal.is_peer(),
    };
    let (sim, viewer) = match sims.attach(asker, sim_id).await {
        Ok(attached) => attached,
        Err(refused) => {
            let over = refused_attach(sim_id, refused);
            return write_bounded(writer, &over).await.is_ok();
        }
    };
    // Also when the connection's task is dropped: a pane that is gone must not keep it.
    let _leaves = Leaves(sim.clone(), viewer.clone());
    let caller = match principal.agent() {
        // At a pane or not, an agent is not the person.
        Some(agent) => match engine.sim_caller(Some(agent.agent_id.clone()), asker).await {
            Ok(caller) => caller,
            Err(refused) => {
                let over = refused_attach(sim_id, refused);
                return write_bounded(writer, &over).await.is_ok();
            }
        },
        None => sim::Caller::Viewer(viewer.clone()),
    };
    let pane = SimPane {
        sims,
        project: project_root.to_string(),
        sim,
        viewer,
        caller,
    };
    tracing::debug!(project_root, sim_id, "simulator stream started");
    let opened = Request::SimAttach {
        project_root: project_root.to_string(),
        sim_id: sim_id.to_string(),
    };
    let mut gate = FrameGate::new(engine, principal, &opened).await;
    let result = pane_stream(reader, partial, writer, &revoked, &pane, &mut gate).await;
    tracing::debug!(project_root, sim_id, "simulator stream ended");
    result
}

struct Leaves(Arc<Sim>, Arc<sim::device::Viewer>);

impl Drop for Leaves {
    fn drop(&mut self) {
        self.0.detach(&self.1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_refused_attach_should_call_it_removed_only_when_it_is_gone() {
        let answer = |code| refused_attach("ios:1", sim::SimError::new(code, "why"));
        for (code, expected) in [
            ("SIM_NOT_FOUND", SimClosedReason::Removed),
            ("SIM_IN_USE", SimClosedReason::InUse),
        ] {
            let Response::SimClosed { reason, .. } = answer(code) else {
                panic!("{code}")
            };
            assert_eq!(reason, expected);
        }
        for passing in ["SIM_UNAVAILABLE", "SIM_TIMEOUT", "SIM_FAILED"] {
            let Response::Error { code, .. } = answer(passing) else {
                panic!("{passing}")
            };
            assert_eq!(code, passing);
        }
    }

    /// A stream checks each op that drives as its own request, so the right to attach
    /// alone (View) only watches: an acknowledged frame is all it sends unchecked.
    #[tokio::test]
    async fn given_a_browser_op_should_check_all_but_an_ack_as_driving() {
        let engine = Engine::new();
        let pane = BrowserPane {
            browsers: engine.browsers().clone(),
            project: "/p".into(),
            tab: engine.browsers().add_tab_for_test("/p"),
            caller: Caller::Viewer,
        };
        let turn = |op: &str| {
            let mut op: BrowserOp = serde_json::from_str(op).unwrap();
            pane.place(&mut op).unwrap()
        };
        assert_eq!(turn(r#"{"action":"frame_ack","seq":3}"#), Turn::Drawn(3));
        for op in [
            r#"{"action":"click","ref":"e1"}"#,
            r#"{"action":"type","text":"x"}"#,
            r#"{"action":"resize","width":10,"height":10}"#,
            r#"{"action":"navigate","url":"https://example.com"}"#,
            r#"{"action":"control","driver":"human"}"#,
        ] {
            assert!(!matches!(turn(op), Turn::Drawn(_)), "{op}");
        }
    }
}
