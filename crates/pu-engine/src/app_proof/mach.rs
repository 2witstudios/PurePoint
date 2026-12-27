//! The Mach service that takes the app's proofs. Mach alone puts on each
//! message who sent it. The name is made at run time, as Chromium does it
//! (`base/apple/mach_port_rendezvous_mac.cc`), so it needs no launchd job.

use std::ffi::CString;
use std::io;
use std::sync::Arc;

use super::{AppProofs, Hash, signature::TheApp};

type Port = u32;

/// An `audit_token_t`: a process, and which program it runs. Another program
/// in the same process has another.
pub(crate) type Token = [u8; 32];

/// `mach_msg_header_t`.
#[repr(C)]
#[derive(Default)]
struct Header {
    bits: u32,
    size: u32,
    remote: Port,
    local: Port,
    voucher: Port,
    id: i32,
}

/// `mach_msg_audit_trailer_t`, which the kernel writes.
#[repr(C)]
#[derive(Default)]
struct Trailer {
    kind: u32,
    size: u32,
    sequence: u32,
    sender: [u32; 2],
    token: Token,
}

#[repr(C)]
#[derive(Default)]
struct Message {
    header: Header,
    proof: Hash,
}

#[repr(C)]
#[derive(Default)]
struct Received {
    message: Message,
    trailer: Trailer,
}

/// `PuAP`. The app sends the same (`AppProof.swift`).
const PROOF: i32 = 0x5075_4150;
const RECEIVE: i32 = 0x2;
/// `MACH_RCV_TRAILER_TYPE(MACH_MSG_TRAILER_FORMAT_0)` with
/// `MACH_RCV_TRAILER_ELEMENTS(MACH_RCV_TRAILER_AUDIT)`.
const WITH_TOKEN: i32 = 3 << 24;
const COMPLEX: u32 = 0x8000_0000;
/// `MACH_RCV_PORT_DIED`, `MACH_RCV_INVALID_NAME`: nothing comes any more.
const OVER: [i32; 2] = [0x1000_4009, 0x1000_4002];

unsafe extern "C" {
    static bootstrap_port: Port;
    fn bootstrap_check_in(bootstrap: Port, name: *const libc::c_char, port: *mut Port) -> i32;
    fn mach_msg(
        message: *mut Header,
        option: i32,
        send_size: u32,
        receive_limit: u32,
        receive_name: Port,
        timeout: u32,
        notify: Port,
    ) -> i32;
    fn mach_msg_destroy(message: *mut Header);
}

/// Take proofs for `proofs` under its name, on a thread of its own, for as
/// long as this process runs.
pub(super) fn serve(proofs: &Arc<AppProofs>, mut app: TheApp) -> io::Result<()> {
    serve_from(proofs, move |token| app.check(token))
}

pub(super) fn serve_from(
    proofs: &Arc<AppProofs>,
    mut whose: impl FnMut(&Token) -> Result<(), String> + Send + 'static,
) -> io::Result<()> {
    let name = CString::new(proofs.service.as_str())?;
    let mut port = 0;
    // SAFETY: a port right of this process comes back in `port`.
    let status = unsafe { bootstrap_check_in(bootstrap_port, name.as_ptr(), &mut port) };
    if status != 0 {
        return Err(io::Error::other(format!("bootstrap_check_in: {status}")));
    }
    // Looking at a signature takes a while. A proof that comes meanwhile is
    // noted as it comes, and waits its turn.
    let (came, comes) = std::sync::mpsc::channel::<(Hash, Token)>();
    let checked = Arc::clone(proofs);
    std::thread::Builder::new()
        .name("app-proof-check".into())
        .spawn(move || {
            for (proof, token) in comes {
                checked.looked_at(&proof, whose(&token));
            }
        })?;
    let proofs = Arc::clone(proofs);
    std::thread::Builder::new()
        .name("app-proof".into())
        .spawn(move || {
            while let Some(received) = next(port) {
                // Only one that is waited for is looked at.
                if let Some((proof, token)) = received
                    && proofs.arrived(&proof)
                {
                    let _ = came.send((proof, token));
                }
            }
            tracing::error!("the port for the app's proofs is gone");
        })?;
    Ok(())
}

/// The next message, `Some(None)` for one that is no proof, and `None` once
/// the port is gone.
fn next(port: Port) -> Option<Option<(Hash, Token)>> {
    let mut received = Received::default();
    let limit = size_of::<Received>() as u32;
    // SAFETY: `received` has room for `limit` bytes. The kernel drops what is
    // longer.
    let status = unsafe {
        mach_msg(
            &mut received.message.header,
            RECEIVE | WITH_TOKEN,
            0,
            limit,
            port,
            0,
            0,
        )
    };
    if OVER.contains(&status) {
        return None;
    }
    if status != 0 {
        return Some(None);
    }
    let header = &received.message.header;
    let whole = header.id == PROOF
        && header.bits & COMPLEX == 0
        && header.size as usize == size_of::<Message>()
        && received.trailer.kind == 0
        && received.trailer.size as usize == size_of::<Trailer>();
    let said = whole.then_some((received.message.proof, received.trailer.token));
    // SAFETY: it was received whole, and nothing in it is used after this.
    unsafe { mach_msg_destroy(&mut received.message.header) };
    Some(said)
}

/// Send `proof` to `service`, as the app does.
#[cfg(test)]
pub(super) fn send(service: &str, proof: &Hash) -> io::Result<()> {
    unsafe extern "C" {
        fn bootstrap_look_up(bootstrap: Port, name: *const libc::c_char, port: *mut Port) -> i32;
    }
    const SEND: i32 = 0x1;
    /// `MACH_MSG_TYPE_COPY_SEND`.
    const COPY_SEND: u32 = 19;
    let name = CString::new(service)?;
    let mut port = 0;
    // SAFETY: as in `serve_from`.
    let status = unsafe { bootstrap_look_up(bootstrap_port, name.as_ptr(), &mut port) };
    if status != 0 {
        return Err(io::Error::other(format!("bootstrap_look_up: {status}")));
    }
    let mut message = Message {
        header: Header {
            bits: COPY_SEND,
            size: size_of::<Message>() as u32,
            remote: port,
            id: PROOF,
            ..Header::default()
        },
        proof: *proof,
    };
    let size = message.header.size;
    // SAFETY: `message` is `size` bytes long.
    let status = unsafe { mach_msg(&mut message.header, SEND, size, 0, 0, 0, 0) };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!("mach_msg: {status:#x}")))
    }
}

/// The token of the process `pid`, unless it has ended. The ID may be another
/// process's by then, but for a child that nobody has waited for.
pub(crate) fn token_of(pid: u32) -> Option<Token> {
    unsafe extern "C" {
        static mach_task_self_: Port;
        fn task_name_for_pid(own: Port, pid: libc::pid_t, name: *mut Port) -> i32;
        fn task_info(task: Port, flavor: u32, info: *mut Token, count: *mut u32) -> i32;
        fn mach_port_deallocate(own: Port, name: Port) -> i32;
    }
    /// `TASK_AUDIT_TOKEN`.
    const FLAVOR: u32 = 15;
    let mut name: Port = 0;
    let (mut token, mut count) = (Token::default(), 8);
    // SAFETY: the name is written to, the token has room for `count`
    // integers, and the name is given back once.
    let status = unsafe {
        if task_name_for_pid(mach_task_self_, pid as _, &mut name) != 0 {
            return None;
        }
        let status = task_info(name, FLAVOR, &mut token, &mut count);
        mach_port_deallocate(mach_task_self_, name);
        status
    };
    (status == 0).then_some(token)
}
