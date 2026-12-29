//! `MeshPeerCall`: one request relayed to a mesh member over this
//! computer's session to it (P2, beyond C26: the local side of a remote
//! call). The request goes out on its own request channel (C24); every
//! line and stream byte the member answers with comes back on this
//! connection, and bytes the local client sends after the call (an attach
//! stream's input) go on to the member. A virtual machine socket (C41)
//! relays each request line it reads the same way.
//!
//! C24 Rev 2.5.1:
//! - Only an operation (`RequestClass::Operation`) is relayed. Anything
//!   else, a nested `MeshPeerCall` included (no multi-hop), is refused here
//!   with `not_granted` before any dial.
//! - The member alone authorizes the request (C26): it goes out exactly as
//!   given, and this side adds nothing.
//! - A local hang-up closes the channel, which ends the request there as a
//!   local hang-up would.
//! - The relay's error codes are the router's (`mesh_route`, the outbound
//!   router P3's `machine:` addressing reuses) and the member's, unchanged.
//! - A session that closes under an open call ends it with one last error
//!   line naming the session's code (`REVOKED`, `CERT_EXPIRED`, …), on a
//!   line of its own (review #8). One that is lost without a code before
//!   the whole answer came ends it with `ANSWER_LOST` (MESH-ISSUE.106), or
//!   `PEER_UNREACHABLE` when nothing of the request had left. A stream that
//!   only follows something just ends: it can be opened again.
//!
//! C43 (Rev 2.8 rulings 7 and 8): a refusal names what was refused. This
//! side fills `Error.detail` on its own refusals and on every error line a
//! member sends, first or later, whatever its key order: the operation,
//! the routed member (always this side's, never the member's word), a
//! project only when it is a well-formed project ID, and on an admin
//! computer only (the one that can sign it) the exact `pu mesh grant` that
//! would allow it. A member's own hint never reaches the client.

use std::sync::Arc;

use pu_core::protocol::{
    ErrorDetail, PersonAnswer, PersonAnswered, PersonQuestion, PhoneAnswered, Request, Response,
};
use pu_transport::budget::{Charge, Opening};
use pu_transport::mux::ChannelAccount;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio_util::either::Either;

use super::{IpcReader, IpcWriter, write_response};
use crate::chat::person::{Gone, WhyGone};
use crate::engine::Engine;
use crate::mesh::peer::{PeerError, send_request_line};
use crate::own_tools::signed;
use crate::principal::Principal;

/// How long a relay whose channel ended unexpectedly (or with its session)
/// waits for the session to end and record its closing code.
const SESSION_END_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// The codes whose errors carry C43's detail.
pub(super) const DETAILED: &[&str] = &[
    crate::principal::NOT_GRANTED,
    crate::engine_state::codes::REVOKED,
    crate::engine_state::codes::PEER_UNREACHABLE,
    crate::engine_state::codes::ANSWER_LOST,
    crate::engine_state::codes::PEER_IDENTITY,
    crate::engine_state::codes::NOT_IN_ROSTER,
    crate::engine_state::codes::PEER_VERSION,
    crate::engine_state::codes::PEER_BUSY,
    crate::engine_state::codes::CERT_EXPIRED,
    crate::engine_state::codes::NOT_IN_MESH,
];

/// How a relayed request is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Carry {
    /// `MeshPeerCall`: the call, then everything the client sends after it
    /// goes to the member, and the connection ends with the relay.
    Call,
    /// A virtual machine socket (C41): one request line at a time. A
    /// request that opens no stream ends with its answer and the
    /// connection reads the next; a streaming one holds the connection, as
    /// on `daemon.sock`. `Health` must answer the endpoint's member.
    Socket,
}

/// Relay `request` to `member`, for the device `device` when the
/// connection is bound to one's session (MESH-AGG: sent as `AsDevice`, so
/// the member authorizes it for the device and for this computer). Returns
/// whether the connection may carry another request.
#[allow(clippy::too_many_arguments)]
pub(super) async fn relay(
    reader: &mut IpcReader,
    pending: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Arc<Engine>,
    caller: &Principal,
    member: &str,
    request: &Request,
    carry: Carry,
    device: Option<&str>,
) -> bool {
    // Built only for a refusal: a relayed answer reads no mesh state.
    let detail = || Detail::of(engine, member, request);
    if let Some(refusal) = refuse_locally(request, device.is_some()) {
        return write_response(writer, &detail().fill(refusal))
            .await
            .is_ok();
    }
    // Whatever socket it came by.
    if let Some(agent) = caller.agent()
        && let Err(refusal) = crate::roles::check(agent, request, false)
    {
        return write_response(writer, &refusal).await.is_ok();
    }
    // This machine vouches for whoever says it.
    if crate::roles::needs_the_person_confirmed(request)
        && caller.is_the_person()
        && let Err(refusal) = engine.may_answer_for_the_person(caller)
    {
        return write_response(writer, &refusal).await.is_ok();
    }
    let sent = match device {
        Some(device) => Request::AsDevice {
            device: device.to_string(),
            request: Box::new(request.clone()),
        },
        None => request.clone(),
    };
    let job = match request {
        Request::OwnToolCall { .. } => engine.job_of(caller).await,
        _ => None,
    };
    let access = caller.access();
    let held = match engine.own_tools().held(&access) {
        Ok(held) => held,
        Err(refusal) => return write_response(writer, &refusal).await.is_ok(),
    };
    let here = engine.own_member_id();
    let mut sent = match engine
        .roles()
        .sent(caller, &held, sent, job, here.as_deref())
        .await
    {
        Ok(sent) => sent,
        Err(error) => return write_response(writer, &error).await.is_ok(),
    };
    if let Request::Within { asks, signs, .. } = &mut sent {
        // A phone shows it with the chat, which an agent in a terminal lacks.
        *signs = *asks && engine.has_a_chat(caller);
    }
    let needs_roles = matches!(sent, Request::Within { .. });
    let detail = || Detail {
        needs_roles,
        ..detail()
    };
    let route = match engine.mesh_route(member).await {
        Ok(route) => route,
        Err(error) => {
            return write_response(writer, &detail().fill(error.into_response()))
                .await
                .is_ok();
        }
    };
    // Which side's certificate a closed session's `CERT_EXPIRED` names.
    let whose = |response: Response| match route.session.expired_whose() {
        Some(whose) => response.with_detail(ErrorDetail {
            whose: Some(whose.to_string()),
            ..ErrorDetail::default()
        }),
        None => response,
    };
    let (remote_read, mut remote_write, _in_use) = match route.open().await {
        Ok(channel) => channel,
        Err(error) => {
            return write_response(writer, &detail().fill(whose(error.into_response())))
                .await
                .is_ok();
        }
    };
    // A stream ends only when something ends it (its agent, its session);
    // any other request ends after its answer line.
    let streamed = !matches!(
        super::StreamMode::from_request(request),
        super::StreamMode::None
    ) || matches!(
        request,
        Request::CloneProject { .. } | Request::OwnToolCall { .. } | Request::SubscribeMachineStats
    );
    // One that only follows something ends without a line of ours when it is
    // lost before its first: a client opens it again, while an error would
    // refuse it for good.
    let follows = streamed
        && !matches!(
            request,
            Request::CloneProject { .. } | Request::OwnToolCall { .. } | Request::AttachFile { .. }
        );
    // On a socket a plain request sends its line alone: what the client
    // sends next is its next request.
    let upload_after = carry == Carry::Call || streamed;
    // Its tool may ask the person here: then this side answers there, and
    // nothing that the agent sends reaches it.
    let asks = matches!(sent, Request::Within { asks: true, .. });
    let Ok(mut line) = serde_json::to_vec(&sent) else {
        return false;
    };
    line.push(b'\n');
    let mut overheard = Overheard::new(engine, caller, member);
    if upload_after && !asks {
        // The call line, then whatever the client already sent after it.
        let call = line.len();
        line.append(pending);
        line.extend_from_slice(reader.buffer());
        let buffered = reader.buffer().len();
        reader.consume(buffered);
        let after = overheard.pass(&line[call..]).await;
        if let Some(after) = after {
            line.truncate(call);
            line.extend_from_slice(&after);
        }
    }
    // Sent or not, the read below ends when the session is gone.
    let sent = send_request_line(&mut remote_write, &line, member).await;
    // A socket's endpoint is named by member ID already.
    let health_of =
        (carry == Carry::Socket && matches!(request, Request::Health)).then_some(member);
    // This side doesn't authorize the call, the member does: its first
    // answer that isn't a refusal says it did.
    let account = reader.get_ref().account();
    let allowed = || {
        if let Some(account) = &account {
            account.prove();
        }
    };
    // What waits for a peer to read it is its own; for a client of this
    // machine, the other machine's.
    let held_for = writer.account().unwrap_or_else(|| remote_read.account());
    let opens = writer.account().is_some() && opens(request);
    let mut answered = false;
    let (remote_read, questions) = if asks {
        let (lines, rest) = tokio::io::duplex(super::SHORT_LINE);
        (Either::Left(rest), Some((remote_read, lines)))
    } else {
        (Either::Right(remote_read), None)
    };
    let download = async {
        let mut remote = BufReader::new(remote_read);
        let relayed = relay_lines(
            &mut remote,
            writer,
            &detail,
            health_of,
            Some(&held_for),
            opens,
            &allowed,
        )
        .await;
        let Relayed {
            last,
            answered: lines,
            failed,
        } = match relayed {
            Ok(relayed) => relayed,
            Err(error) => {
                drop(remote);
                super::end_opening(writer, &error).await;
                return;
            }
        };
        // Cut or broken off, it may have stopped mid-line or mid-reply: the
        // connection can't carry another request.
        answered = lines && !failed;
        // An end the request did not explain may be its session closing,
        // whose code can be recorded a moment after the channel's EOF
        // (MESH-ISSUE.30): wait briefly for it. An answered request whose
        // session is open ends at once.
        let unexpected = failed || streamed || !answered;
        let wait = if unexpected || route.session.is_closed() {
            SESSION_END_WAIT
        } else {
            std::time::Duration::ZERO
        };
        let ended = match route.session.ended_within(wait).await {
            Some(code) => Some(whose(Response::error(
                code.clone(),
                format!("the session to {member} closed: {code}"),
            ))),
            None if !lines && !follows => {
                let lost = sent.as_ref().err().cloned();
                let lost = lost.unwrap_or_else(|| PeerError::answer_lost(member));
                Some(lost.into_response())
            }
            None => None,
        };
        if let Some(ended) = ended {
            if last != b'\n' {
                let _ = writer.write_all(b"\n").await;
            }
            let _ = write_response(writer, &detail().fill(ended)).await;
            answered = false;
        }
        let _ = writer.flush().await;
    };
    if let Some((from, to)) = questions {
        let agent = caller.agent().map_or("", |agent| &agent.agent_id);
        let machine = engine.machine_name(Some(member));
        let entry = match request {
            Request::OwnToolCall { call } => call.entry.as_str(),
            _ => "",
        };
        let why = WhyGone::default();
        let questions = async {
            let asks = Questions {
                engine,
                agent,
                machine: &machine,
                entry,
                account: Some(&held_for),
                why: Arc::clone(&why),
            };
            let _ = asks.pass(from, to, &mut remote_write).await;
            std::future::pending::<()>().await;
        };
        let hang_up = async {
            while let Ok(bytes) = reader.fill_buf().await
                && !bytes.is_empty()
            {
                let passed = bytes.len();
                reader.consume(passed);
            }
            let _ = why.set(Gone::HungUp);
        };
        // The member was told what the agent's role allowed until now. It
        // isn't known here whether that tool uses the apps there, so any ends.
        let lowered = tokio::select! {
            () = download => None,
            () = questions => None,
            // As at the member: whoever hangs up ends the call.
            () = hang_up => None,
            why = engine.own_tools().role_lowered(&access, &held) => Some(why),
        };
        if let Some(why) = lowered {
            engine.say_stopped(agent, &why).await;
            let _ = write_response(writer, &crate::own_tools::ended_by_the_person()).await;
        }
        let _ = remote_write.shutdown().await;
        return false;
    }
    if !upload_after {
        download.await;
        return answered;
    }
    let upload = async {
        while let Ok(bytes) = reader.fill_buf().await
            && !bytes.is_empty()
        {
            let sent = match overheard.pass(bytes).await {
                None => remote_write.write_all(bytes).await,
                Some(allowed) => remote_write.write_all(&allowed).await,
            };
            let passed = bytes.len();
            reader.consume(passed);
            if sent.is_err() || remote_write.flush().await.is_err() {
                break;
            }
        }
        let _ = remote_write.shutdown().await;
        // The client is done sending; the answer may still be coming.
        std::future::pending::<()>().await;
    };
    tokio::select! {
        () = download => {}
        () = upload => {}
    }
    false
}

/// Asks the person here what a tool on another machine wants to know from
/// them, for the agent that called it.
pub(super) struct Questions<'a> {
    pub(super) engine: &'a Arc<Engine>,
    pub(super) agent: &'a str,
    pub(super) machine: &'a str,
    /// The tool that is called.
    pub(super) entry: &'a str,
    /// What a long question is charged to while it is read.
    pub(super) account: Option<&'a ChannelAccount>,
    /// Why an open one is withdrawn, where that is known here.
    pub(super) why: WhyGone,
}

impl Questions<'_> {
    /// Pass on every line of `from` but the app that the call uses, which is
    /// for the chat here, and the questions, whose answers go to `answers`.
    /// One that is open when `from` ends is withdrawn, and so is one that
    /// another follows or that nobody waits for any more.
    pub(super) async fn pass(
        &self,
        from: impl tokio::io::AsyncRead + Unpin,
        mut to: impl tokio::io::AsyncWrite + Unpin,
        answers: &mut (impl tokio::io::AsyncWrite + Unpin),
    ) -> std::io::Result<()> {
        let mut from = BufReader::new(from);
        let mut line = Vec::new();
        let mut whole = true;
        let mut long = false;
        let mut _room: Option<Charge> = None;
        let mut open = std::pin::pin!(None);
        // And one for the person's phones, with why it is over.
        let mut signs = std::pin::pin!(None);
        let mut signed = (String::new(), Arc::default());
        let mut asked = String::new();
        // Until the call ends.
        let mut _in_use = None;
        let mut windows = 0;
        loop {
            tokio::select! {
                read = read_part(&mut from, &mut line, match long {
                    true => LONGEST_QUESTION,
                    false => super::SHORT_LINE,
                }) => {
                    read?;
                    // One with a list or long texts in it is as much a question.
                    if !long
                        && whole
                        && line.len() == super::SHORT_LINE
                        && !line.ends_with(b"\n")
                        && (line.starts_with(ASKS) || line.starts_with(SIGNS))
                    {
                        long = true;
                        if let Some(account) = self.account {
                            _room = Some(account.reserve(LONGEST_QUESTION).await);
                        }
                        continue;
                    }
                    if long && !line.ends_with(b"\n") {
                        return match line.len() {
                            LONGEST_QUESTION => self.too_long(to).await,
                            // It broke off.
                            _ => Ok(()),
                        };
                    }
                    if line.is_empty() {
                        return Ok(());
                    }
                    let ends = line.ends_with(b"\n");
                    let meant = (whole && ends).then(|| for_this_daemon(&line)).flatten();
                    whole = ends;
                    match meant {
                        Some(ForThisDaemon::Asks(question)) => {
                            asked.clone_from(&question.id);
                            open.set(Some(self.ask(*question)));
                        }
                        Some(ForThisDaemon::Asked(question)) => {
                            if question == asked {
                                open.set(None);
                            }
                        }
                        Some(ForThisDaemon::Signs(question, keys)) => {
                            let read = signed::read(&question, keys, self.entry, |_| true);
                            // One that can't be read ends in the tool's window.
                            if let Ok(question) = read {
                                signed = (question.id().to_owned(), Arc::default());
                                let how = Arc::clone(&signed.1);
                                signs.set(Some(self.sign(question, how)));
                            }
                        }
                        Some(ForThisDaemon::Signed(question, how)) => {
                            if question == signed.0 {
                                let _ = signed.1.set(how);
                                signs.set(None);
                            }
                        }
                        Some(ForThisDaemon::Uses(app)) => {
                            let tools = self.engine.own_tools();
                            _in_use = tools.uses(self.agent, &app, Some(self.machine));
                        }
                        Some(ForThisDaemon::Window(window)) => {
                            windows += 1;
                            if windows <= crate::own_tools::MOST_WINDOWS {
                                let (engine, machine) = (self.engine, self.machine);
                                engine.say_window(self.agent, self.entry, machine, &window).await;
                            }
                        }
                        None => {
                            to.write_all(&line).await?;
                            to.flush().await?;
                        }
                    }
                    line.clear();
                    if std::mem::take(&mut long) {
                        line.shrink_to(super::SHORT_LINE);
                        _room = None;
                    }
                }
                said = async { open.as_mut().as_pin_mut().expect("checked").await }, if open.is_some() => {
                    open.set(None);
                    let mut said: Vec<u8> = serde_json::to_vec(&said)?;
                    said.push(b'\n');
                    answers.write_all(&said).await?;
                    answers.flush().await?;
                }
                said = async { signs.as_mut().as_pin_mut().expect("checked").await }, if signs.is_some() => {
                    signs.set(None);
                    let mut said: Vec<u8> = serde_json::to_vec(&said)?;
                    said.push(b'\n');
                    answers.write_all(&said).await?;
                    answers.flush().await?;
                }
            }
        }
    }

    /// Ends the call over a question that no daemon reads: nothing of it is the
    /// agent's to see, and the chat says that there was one.
    async fn too_long(&self, mut to: impl tokio::io::AsyncWrite + Unpin) -> std::io::Result<()> {
        let (entry, machine) = (self.entry, self.machine);
        let why = format!(
            "`{entry}` on {machine} had a question for you that is too long to be shown here, so nobody was asked and it did nothing more. It can only ask it in the chat of an agent on {machine}."
        );
        self.engine.say_stopped(self.agent, &why).await;
        let result = crate::own_tools::ended(&format!(
            "`{entry}` had to ask the person something that is too long to be sent from {machine}. They weren't asked, which means no, and the call ended there: a part of it may have been done. Say so, and don't look for another way to do it."
        ));
        let mut said = serde_json::to_vec(&result)?;
        said.push(b'\n');
        to.write_all(&said).await?;
        to.flush().await
    }

    async fn sign(
        &self,
        question: signed::Question,
        how: Arc<std::sync::OnceLock<signed::How>>,
    ) -> PhoneAnswered {
        let phone_question = question.id().to_owned();
        let (answer, mut said) = tokio::sync::oneshot::channel();
        let ask = signed::Ask {
            question,
            answer,
            how,
        };
        let engine = self.engine;
        engine.ask_the_phones(self.agent, ask, self.machine).await;
        let said = said.try_recv().unwrap_or(signed::Said::Nobody).into();
        PhoneAnswered {
            phone_question,
            said,
        }
    }

    async fn ask(&self, question: PersonQuestion) -> PersonAnswered {
        let id = question.id.clone();
        let answer = match crate::own_tools::person::checked(question) {
            Some(question) => {
                self.engine
                    .answer_of_the_person(
                        self.agent,
                        &question,
                        self.machine,
                        Arc::clone(&self.why),
                    )
                    .await
            }
            // It can't be shown for what it is.
            None => PersonAnswer::Withdrawn,
        };
        PersonAnswered {
            person_question: id,
            answer,
        }
    }
}

/// How a [`Response::OwnToolAsks`] begins.
const ASKS: &[u8] = br#"{"type":"own_tool_asks""#;
/// And a [`Response::OwnToolSigns`].
const SIGNS: &[u8] = br#"{"type":"own_tool_signs""#;
/// The longest line with one in it: as long as any that a daemon reads.
const LONGEST_QUESTION: usize = super::MAX_MESSAGE_SIZE as usize;

/// What the daemon at the other end says to this one, and not to the agent.
enum ForThisDaemon {
    /// A question to the person.
    Asks(Box<PersonQuestion>),
    /// Nobody waits for that one any more.
    Asked(String),
    /// One that a phone signs the answer to, and the phones that can.
    Signs(String, Vec<String>),
    /// That one is over.
    Signed(String, signed::How),
    /// The app that the call uses.
    Uses(String),
    /// The tool asks at the screen there.
    Window(crate::own_tools::Window),
}

fn for_this_daemon(line: &[u8]) -> Option<ForThisDaemon> {
    match serde_json::from_slice(line) {
        Ok(Response::OwnToolAsks { question }) => Some(ForThisDaemon::Asks(Box::new(question))),
        Ok(Response::OwnToolAsked { person_question }) => {
            Some(ForThisDaemon::Asked(person_question))
        }
        Ok(Response::OwnToolSigns { question, keys }) => Some(ForThisDaemon::Signs(question, keys)),
        Ok(Response::OwnToolSigned {
            phone_question,
            how,
        }) => Some(ForThisDaemon::Signed(phone_question, signed::How::of(&how))),
        Ok(Response::OwnToolUses { app }) => Some(ForThisDaemon::Uses(app)),
        Ok(Response::OwnToolWindow { why, seconds }) => {
            let window = crate::own_tools::Window::new(why, seconds.into());
            Some(ForThisDaemon::Window(window))
        }
        _ => None,
    }
}

/// What an agent sends another machine after its call, such as typing into a
/// terminal there: that machine doesn't know the agent, so the audit here says
/// so, once for each kind. And its role is checked here: of one that has less
/// than everything only whole requests go on that its role allows.
pub(super) struct Overheard<'a> {
    engine: &'a Engine,
    /// Set for an agent alone.
    agent: Option<&'a Principal>,
    member: &'a str,
    line: Vec<u8>,
    recorded: std::collections::HashSet<String>,
}

impl<'a> Overheard<'a> {
    pub(super) fn new(engine: &'a Engine, caller: &'a Principal, member: &'a str) -> Self {
        Self {
            engine,
            agent: Some(caller).filter(|caller| caller.agent().is_some()),
            member,
            line: Vec::new(),
            recorded: std::collections::HashSet::new(),
        }
    }

    /// Look at `bytes`. `Some` is what goes on in their place.
    pub(super) async fn pass(&mut self, bytes: &[u8]) -> Option<Vec<u8>> {
        let agent = self.agent?;
        let held = !agent.access().is_full();
        let mut allowed = Vec::new();
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            // No longer than the daemon there reads.
            if self.line.len() < super::MAX_MESSAGE_SIZE as usize {
                self.line.extend_from_slice(part);
            }
            if !part.ends_with(b"\n") {
                break;
            }
            let line = std::mem::take(&mut self.line);
            let Ok(request) = serde_json::from_slice::<Request>(&line) else {
                continue;
            };
            let checked = match agent.agent() {
                Some(agent) if held => crate::roles::check(agent, &request, false),
                _ => Ok(()),
            };
            if checked.is_ok() {
                allowed.extend_from_slice(&line);
            }
            if self.recorded.insert(crate::audit::kind_of(&request))
                && let Some(entry) = self
                    .engine
                    .asked(agent, Some(&request), Some(self.member))
                    .await
            {
                entry.answered_with(
                    checked
                        .as_ref()
                        .err()
                        .map_or(&Response::Ok, |refused| &**refused),
                );
            }
        }
        held.then_some(allowed)
    }
}

/// What [`relay_lines`] passed on.
pub(super) struct Relayed {
    /// The last byte written (`\n` when nothing was).
    pub(super) last: u8,
    /// Whether the last line written was whole and ended its reply: a batch
    /// has more to come.
    pub(super) answered: bool,
    /// Whether the member's bytes ended in a read error or an overlong line.
    pub(super) failed: bool,
}

/// Pass the member's lines on to the client, so that every line up to
/// [`WHOLE_LINE`] passes [`Detail::complete_line`] (C43): a refusal is
/// completed, and no line carries a hint, a member ID or a project this side
/// did not check, the first or any later one in a stream. `health_of` checks
/// the first line only. Lines are batched into one write while the member's
/// bytes are already here.
///
/// A longer line goes straight through, in parts, each seen by [`TopLevel`]
/// before it is passed on: no refusal is that long, so one that would read as
/// an `Error` is cut off before its end and never decodes.
///
/// `account` is what everything held until the client takes it is charged to,
/// before more than [`super::SHORT_LINE`] of a line is read. `allowed` is
/// called once the member's first answer is no refusal. A long line of what
/// somebody `opens` goes through a place kept for that while there is no other
/// room. The error is the write's: the client's, or that the place was lost
/// ([`super::end_opening`]).
pub(super) async fn relay_lines<R, W>(
    remote: &mut BufReader<R>,
    writer: &mut W,
    detail: &impl Fn() -> Detail,
    health_of: Option<&str>,
    account: Option<&ChannelAccount>,
    opens: bool,
    allowed: &impl Fn(),
) -> std::io::Result<Relayed>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut relayed = Relayed {
        last: b'\n',
        answered: false,
        failed: false,
    };
    let mut out = Vec::new();
    let mut out_room: Option<Charge> = None;
    let mut first = true;
    // A long reply came whole: the terminal or chat is open now, and what
    // follows catches up.
    let mut opened = false;
    let mut built: Option<Detail> = None;
    loop {
        let mut line = Vec::new();
        let mut read = read_part(remote, &mut line, super::SHORT_LINE).await;
        let mut line_room: Option<LineRoom> = None;
        let long = read.is_ok() && line.len() == super::SHORT_LINE && !line.ends_with(b"\n");
        if long {
            // What is ready goes first, and doesn't hold its room while this
            // waits for more.
            writer.write_all(&out).await?;
            (out, out_room) = (Vec::new(), None);
            if let Some(account) = account {
                let now = account.member().try_charge(2 * WHOLE_LINE, false);
                line_room = Some(match now.filter(|_| opens) {
                    Some(charge) => LineRoom::Charge(charge),
                    None if opens && opened => LineRoom::Opening(account.catch_up().await),
                    None if opens => LineRoom::Opening(account.open().await),
                    None => LineRoom::Charge(account.reserve(2 * WHOLE_LINE).await),
                });
            }
        }
        let opening = match &line_room {
            Some(LineRoom::Opening(opening)) => Some(opening),
            _ => None,
        };
        if long {
            // The other machine may stall, and the place is given up then too.
            let more = async { Ok(read_part(remote, &mut line, WHOLE_LINE).await) };
            read = super::unless_ended(opening, more).await?;
        }
        relayed.failed = read.is_err();
        let mut ended = line.is_empty() || relayed.failed;
        let health = if first { health_of } else { None };
        if line.len() == WHOLE_LINE && !line.ends_with(b"\n") && !relayed.failed {
            writer.write_all(&out).await?;
            out.clear();
            let mut scan = TopLevel::default();
            let batch = is_batch(&line);
            loop {
                if health.is_some() || !scan.accepts(&line) {
                    tracing::warn!("cut a relayed line over {WHOLE_LINE} bytes");
                    relayed.failed = true;
                    return Ok(relayed);
                }
                if first {
                    // What comes before the tag says nothing yet, but a
                    // refusal this long is cut off all the same.
                    first = false;
                    allowed();
                }
                super::unless_ended(opening, writer.write_all(&line)).await?;
                relayed.last = line[line.len() - 1];
                relayed.answered = false;
                if relayed.last == b'\n' {
                    relayed.answered = !batch;
                    break;
                }
                line.clear();
                let more = async { Ok(read_part(remote, &mut line, super::SHORT_LINE).await) };
                relayed.failed = super::unless_ended(opening, more).await?.is_err();
                if line.is_empty() || relayed.failed {
                    ended = true;
                    break;
                }
            }
        } else if !line.is_empty() {
            if first {
                first = false;
                if !is_error(&line) {
                    allowed();
                }
            }
            // Built once, and only for a line that may change.
            let line = if health.is_some() || may_be_error(&line) {
                built.get_or_insert_with(detail).complete_line(line, health)
            } else {
                line
            };
            if let Some(&end) = line.last() {
                relayed.last = end;
                relayed.answered = end == b'\n' && !is_batch(&line);
                if let Some(account) = account
                    && line_room.is_none()
                    && !out_room
                        .as_mut()
                        .is_some_and(|room: &mut Charge| room.grow(line.len()))
                {
                    writer.write_all(&out).await?;
                    out = Vec::new();
                    drop(out_room.take());
                    out_room = Some(account.reserve(line.len()).await);
                }
                out.extend_from_slice(&line);
            }
        }
        if ended || line_room.is_some() || remote.buffer().is_empty() || out.len() >= WHOLE_LINE {
            super::unless_ended(opening, writer.write_all(&out)).await?;
            (out, out_room) = (Vec::new(), None);
        }
        if ended {
            return Ok(relayed);
        }
        opened |= long && relayed.answered;
    }
}

/// What a long line is charged to until the client takes it.
enum LineRoom {
    Charge(#[allow(dead_code)] Charge),
    Opening(Opening),
}

/// Whether `request` is a person opening a terminal or a chat.
fn opens(request: &Request) -> bool {
    matches!(
        request,
        Request::Attach { .. }
            | Request::ConversationGet { .. }
            | Request::ConversationSubscribe { .. }
    )
}

/// Whether `line` starts as a batch of a longer reply does (protocol 25).
fn is_batch(line: &[u8]) -> bool {
    const BATCHES: [&[u8]; 4] = [
        b"conversation_items\"",
        b"data_chunk\"",
        b"inventory_rows\"",
        b"read_records\"",
    ];
    line.strip_prefix(br#"{"type":""#)
        .is_some_and(|tag| BATCHES.iter().any(|batch| tag.starts_with(batch)))
}

/// Read into `line` until it ends or holds `limit` bytes.
async fn read_part<R: tokio::io::AsyncRead + Unpin>(
    remote: &mut BufReader<R>,
    line: &mut Vec<u8>,
    limit: usize,
) -> std::io::Result<usize> {
    let room = limit.saturating_sub(line.len()) as u64;
    remote.take(room).read_until(b'\n', line).await
}

/// Relay a `MeshPeerCall`. The connection ends with the relay.
pub(super) async fn handle_peer_call(
    reader: &mut IpcReader,
    pending: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Arc<Engine>,
    caller: &Principal,
    member: &str,
    request: &Request,
) -> bool {
    relay(
        reader,
        pending,
        writer,
        engine,
        caller,
        member,
        request,
        Carry::Call,
        None,
    )
    .await
}

/// The longest line held whole, to be checked and completed (C43). Every
/// `Error` fits.
pub(super) const WHOLE_LINE: usize = 64 * 1024;

/// Reads a long line's top-level keys as it goes by, to say whether a client
/// could decode it as an `Error`: its `type` is `error`, or a key repeats
/// (a client may read either copy). A line that isn't an object, or whose
/// keys are absurd, is no answer of the protocol either.
#[derive(Default)]
pub(super) struct TopLevel {
    begun: bool,
    depth: usize,
    /// Inside a string: whether the next byte is escaped.
    string: Option<bool>,
    /// The top-level string being read, with its quotes.
    text: Option<Vec<u8>>,
    /// The key whose value comes next.
    key: Option<String>,
    seen: Vec<String>,
}

impl TopLevel {
    /// More than any key or tag of the protocol.
    const LONGEST_KEY: usize = 256;
    const MOST_KEYS: usize = 256;

    /// Take the line's next part; `false` when it must not be passed on, nor
    /// anything after it.
    pub(super) fn accepts(&mut self, part: &[u8]) -> bool {
        part.iter().all(|&byte| self.next(byte))
    }

    fn next(&mut self, byte: u8) -> bool {
        if let Some(escaped) = self.string {
            if let Some(text) = &mut self.text {
                // A long value is no tag; a long key is refused below.
                if text.len() <= Self::LONGEST_KEY {
                    text.push(byte);
                }
            }
            self.string = match (escaped, byte) {
                (false, b'"') => None,
                (false, b'\\') => Some(true),
                _ => Some(false),
            };
            return self.string.is_some() || self.string_ended();
        }
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' => {}
            b'{' | b'[' => {
                // One object, and nothing after it.
                if self.depth == 0 && (byte != b'{' || std::mem::replace(&mut self.begun, true)) {
                    return false;
                }
                self.depth += 1;
            }
            b'}' | b']' => match self.depth.checked_sub(1) {
                Some(depth) => self.depth = depth,
                None => return false,
            },
            // Between a line's braces only.
            _ if self.depth == 0 => return false,
            b'"' => {
                self.string = Some(false);
                self.text = (self.depth == 1).then(|| vec![b'"']);
            }
            b',' if self.depth == 1 => self.key = None,
            _ => {}
        }
        true
    }

    /// A string ended: at the top level it is a key, or a key's value.
    fn string_ended(&mut self) -> bool {
        let Some(text) = self.text.take() else {
            return true;
        };
        let text = serde_json::from_slice::<String>(&text).ok();
        match &self.key {
            Some(key) => key != "type" || text.is_some_and(|tag| tag != "error"),
            None => {
                let Some(key) = text else { return false };
                if self.seen.contains(&key) || self.seen.len() == Self::MOST_KEYS {
                    return false;
                }
                self.seen.push(key.clone());
                self.key = Some(key);
                true
            }
        }
    }
}

/// Whether `line` is an `Error`.
fn is_error(line: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Tag {
        r#type: String,
    }
    may_be_error(line) && serde_json::from_slice::<Tag>(line).is_ok_and(|tag| tag.r#type == "error")
}

/// Whether `line` may decode to an `Error`: its tag spells `error`,
/// literally or with a `\u` escape (the only escape that spells a letter).
/// Any other line passes unparsed, so an answer costs the relay nothing.
pub(super) fn may_be_error(line: &[u8]) -> bool {
    contains(line, b"error") || contains(line, b"\\u")
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// A JSON object's top-level members, or `None` when a key repeats: a
/// client may read either copy, so such a line is never passed on.
struct Members(Option<serde_json::Map<String, serde_json::Value>>);

impl<'de> serde::Deserialize<'de> for Members {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Members;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut access: A,
            ) -> Result<Members, A::Error> {
                let mut members = serde_json::Map::new();
                let mut repeated = false;
                while let Some((key, value)) = access.next_entry::<String, serde_json::Value>()? {
                    repeated |= members.insert(key, value).is_some();
                }
                Ok(Members((!repeated).then_some(members)))
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

/// An `Error` rebuilt from its members: only the fields the protocol
/// names, so nothing else a member put in the line reaches the client.
fn error_of(mut members: serde_json::Map<String, serde_json::Value>) -> Response {
    let mut text = |key: &str| match members.remove(key) {
        Some(serde_json::Value::String(text)) => text,
        _ => String::new(),
    };
    let (code, message) = (text("code"), text("message"));
    let detail = members
        .remove("detail")
        .and_then(|detail| serde_json::from_value::<ErrorDetail>(detail).ok())
        .map(Box::new);
    Response::Error {
        code,
        message,
        detail,
    }
}

/// An operation name as a grant spells one.
fn is_operation_name(op: &str) -> bool {
    !op.is_empty() && op.len() <= 64 && op.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

/// What this side knows to put in a refusal's detail (C43).
pub(super) struct Detail {
    pub(super) op: String,
    pub(super) member_id: String,
    /// What it is called.
    pub(super) name: String,
    /// This computer's member ID, when it holds the root key (an admin):
    /// only then is a grant hint filled (ruling 7).
    pub(super) admin_me: Option<String>,
    /// The request went out as `Within`, which an older daemon can't read.
    pub(super) needs_roles: bool,
}

impl Detail {
    fn of(engine: &Engine, member: &str, request: &Request) -> Self {
        let member_id = engine
            .resolve_member(member)
            .unwrap_or_else(|_| member.to_string());
        Self {
            op: crate::principal::operation_name(request),
            name: engine.machine_name(Some(&member_id)),
            member_id,
            admin_me: engine.mesh_admin_member_id(),
            needs_roles: false,
        }
    }

    /// `response` with its detail completed, if it is a mesh refusal, and
    /// any detail it carries checked: the member ID is the routed member's,
    /// an operation, project or `whose` that is not well formed is dropped,
    /// and the grant hint is this side's alone (an admin's), never the
    /// member's.
    pub(super) fn fill(&self, response: Response) -> Response {
        let Response::Error {
            code,
            message,
            detail,
        } = response
        else {
            return response;
        };
        if self.needs_roles && code == "PARSE_ERROR" {
            return Response::error(
                crate::roles::ROLE_REFUSED,
                format!(
                    "the PurePoint on {} is too old for this: update it there",
                    self.name
                ),
            );
        }
        let detailed = DETAILED.contains(&code.as_str());
        let Some(mut detail) = detail
            .map(|detail| *detail)
            .or_else(|| detailed.then(ErrorDetail::default))
        else {
            return Response::Error {
                code,
                message,
                detail: None,
            };
        };
        detail.op = Some(
            detail
                .op
                .filter(|op| is_operation_name(op))
                .unwrap_or_else(|| self.op.clone()),
        );
        detail.member_id = Some(self.member_id.clone());
        detail.project_id = detail
            .project_id
            .filter(|id| pu_core::git_identity::is_project_id(id));
        detail.whose = detail
            .whose
            .filter(|whose| whose == "self" || whose == "peer");
        // This side's own `CERT_EXPIRED` (the dial or the session) is the
        // member's certificate; a member's own refusal says `self` already.
        if code == crate::engine_state::codes::CERT_EXPIRED {
            detail.whose.get_or_insert_with(|| "peer".to_string());
        }
        // Never a hint from the member: only an admin here may offer one,
        // and only when a grant can allow what was refused.
        detail.grant_hint = None;
        if code == crate::principal::NOT_GRANTED && detail.grantable != Some(false) {
            detail.grant_hint = self
                .admin_me
                .as_deref()
                .and_then(|me| grant_hint(me, &self.member_id, &detail));
        }
        Response::Error {
            code,
            message,
            detail: Some(Box::new(detail)),
        }
    }

    /// A line from the member as the client may read it: an `Error`
    /// rebuilt and completed (C43), and for a socket's `Health` (the first
    /// line, `health_of`) an answer from another machine replaced with
    /// `PEER_IDENTITY` (C41). A line whose top-level keys repeat and that
    /// may be an `Error` is dropped (empty). Any other line is unchanged.
    pub(super) fn complete_line(&self, line: Vec<u8>, health_of: Option<&str>) -> Vec<u8> {
        if health_of.is_none() && !may_be_error(&line) {
            return line;
        }
        let Ok(Members(members)) = serde_json::from_slice::<Members>(&line) else {
            return line;
        };
        let Some(members) = members else {
            tracing::warn!(member = %self.member_id, "dropped a relayed line with a repeated key");
            return Vec::new();
        };
        let tag = members.get("type").and_then(serde_json::Value::as_str);
        let machine_id = members
            .get("machine_id")
            .and_then(serde_json::Value::as_str);
        let replaced = match (tag, health_of) {
            (Some("error"), _) => self.fill(error_of(members)),
            (Some("health_report"), Some(member)) if machine_id != Some(member) => {
                self.fill(Response::error(
                    crate::engine_state::codes::PEER_IDENTITY,
                    format!(
                        "{} answered as {}",
                        self.member_id,
                        machine_id.unwrap_or("no machine")
                    ),
                ))
            }
            _ => return line,
        };
        let Ok(mut json) = serde_json::to_vec(&replaced) else {
            return Vec::new();
        };
        if line.ends_with(b"\n") {
            json.push(b'\n');
        }
        json
    }
}

/// The `pu mesh grant` an admin would run to allow what was refused: IDs
/// and operation names only, never a path (ruling 7). `None` for an
/// operation no grant can allow.
fn grant_hint(me: &str, member_id: &str, detail: &ErrorDetail) -> Option<String> {
    let op = detail.op.as_deref()?;
    if !crate::principal::is_grantable(op) {
        return None;
    }
    let mut hint = format!("pu mesh grant --from {me} --to {member_id} --ops {op}");
    // A group operation is never limited to projects (C42).
    if let Some(project) = detail
        .project_id
        .as_deref()
        .filter(|id| id.starts_with("p-") && pu_core::git_identity::is_project_id(id))
        .filter(|_| !pu_core::mesh::policy::GROUP_OPS.contains(&op))
    {
        hint.push_str(" --projects ");
        hint.push_str(project);
    }
    Some(hint)
}

/// Why `request` is not relayed at all: it is not an operation, or it is a
/// call onward to another member.
fn refuse_locally(request: &Request, for_device: bool) -> Option<Response> {
    use crate::principal::{NOT_GRANTED, RequestClass, classify};
    let message = if matches!(request, Request::MeshPeerCall { .. }) {
        "a call is relayed one hop only: a nested MeshPeerCall is refused"
    } else if for_device
        && matches!(
            request,
            Request::CheckGrant { .. } | Request::DeviceGrants { subscribe: false }
        )
    {
        // The device's grants there, which the member answers (MESH-AGG).
        return None;
    } else if classify(request) != RequestClass::Operation {
        "only operations are relayed to a member"
    } else {
        return None;
    };
    Some(Response::error(NOT_GRANTED, message))
}
