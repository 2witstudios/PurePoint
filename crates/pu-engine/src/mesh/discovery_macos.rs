//! DNS-SD on macOS through the system responder (`dns_sd.h`, in
//! libSystem): mDNSResponder owns port 5353 there (ruling 3).
//!
//! One thread owns one shared connection (`kDNSServiceFlagsShareConnection`)
//! and every operation on it: the browse, a resolve and an address lookup
//! per instance, and the registrations. Callbacks run only inside
//! `DNSServiceProcessResult` on that thread, so their state needs no lock.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use super::{Admit, Advert, MAX_ADDRESSES, MAX_MEMBERS, SERVICE, Seen};

/// Instances (a member on an interface) tracked and resolved at once.
const MAX_INSTANCES: usize = MAX_MEMBERS;

type DNSServiceRef = *mut c_void;
type DNSServiceFlags = u32;
type DNSServiceErrorType = i32;

const NO_ERROR: DNSServiceErrorType = 0;
const FLAG_MORE_COMING: DNSServiceFlags = 0x1;
const FLAG_ADD: DNSServiceFlags = 0x2;
const FLAG_SHARE_CONNECTION: DNSServiceFlags = 0x4000;
const PROTOCOL_IPV4: u32 = 0x01;
const PROTOCOL_IPV6: u32 = 0x02;

type RegisterReply = unsafe extern "C" fn(
    DNSServiceRef,
    DNSServiceFlags,
    DNSServiceErrorType,
    *const c_char,
    *const c_char,
    *const c_char,
    *mut c_void,
);
type BrowseReply = unsafe extern "C" fn(
    DNSServiceRef,
    DNSServiceFlags,
    u32,
    DNSServiceErrorType,
    *const c_char,
    *const c_char,
    *const c_char,
    *mut c_void,
);
type ResolveReply = unsafe extern "C" fn(
    DNSServiceRef,
    DNSServiceFlags,
    u32,
    DNSServiceErrorType,
    *const c_char,
    *const c_char,
    u16,
    u16,
    *const u8,
    *mut c_void,
);
type AddrInfoReply = unsafe extern "C" fn(
    DNSServiceRef,
    DNSServiceFlags,
    u32,
    DNSServiceErrorType,
    *const c_char,
    *const libc::sockaddr,
    u32,
    *mut c_void,
);

unsafe extern "C" {
    fn DNSServiceCreateConnection(sd: *mut DNSServiceRef) -> DNSServiceErrorType;
    fn DNSServiceRefSockFD(sd: DNSServiceRef) -> c_int;
    fn DNSServiceProcessResult(sd: DNSServiceRef) -> DNSServiceErrorType;
    fn DNSServiceRefDeallocate(sd: DNSServiceRef);
    fn DNSServiceRegister(
        sd: *mut DNSServiceRef,
        flags: DNSServiceFlags,
        interface: u32,
        name: *const c_char,
        regtype: *const c_char,
        domain: *const c_char,
        host: *const c_char,
        port_be: u16,
        txt_len: u16,
        txt: *const c_void,
        reply: Option<RegisterReply>,
        context: *mut c_void,
    ) -> DNSServiceErrorType;
    fn DNSServiceBrowse(
        sd: *mut DNSServiceRef,
        flags: DNSServiceFlags,
        interface: u32,
        regtype: *const c_char,
        domain: *const c_char,
        reply: Option<BrowseReply>,
        context: *mut c_void,
    ) -> DNSServiceErrorType;
    fn DNSServiceResolve(
        sd: *mut DNSServiceRef,
        flags: DNSServiceFlags,
        interface: u32,
        name: *const c_char,
        regtype: *const c_char,
        domain: *const c_char,
        reply: Option<ResolveReply>,
        context: *mut c_void,
    ) -> DNSServiceErrorType;
    fn DNSServiceGetAddrInfo(
        sd: *mut DNSServiceRef,
        flags: DNSServiceFlags,
        interface: u32,
        protocol: u32,
        hostname: *const c_char,
        reply: Option<AddrInfoReply>,
        context: *mut c_void,
    ) -> DNSServiceErrorType;
}

enum Command {
    Advertise(Option<Advert>),
    Stop,
}

pub struct Responder {
    commands: Sender<Command>,
}

impl Responder {
    pub fn start(sink: Arc<dyn Fn(Seen) + Send + Sync>, admit: Admit) -> std::io::Result<Self> {
        let (commands, receiver) = channel();
        let (ready_tx, ready_rx) = channel();
        std::thread::Builder::new()
            .name("pu-mesh-dnssd".into())
            .spawn(move || run(sink, admit, receiver, ready_tx))?;
        ready_rx
            .recv()
            .map_err(|_| std::io::Error::other("the DNS-SD thread ended"))?
            .map_err(|code| std::io::Error::other(format!("DNS-SD error {code}")))?;
        Ok(Self { commands })
    }

    pub fn advertise(&self, advert: Option<Advert>) {
        let _ = self.commands.send(Command::Advertise(advert));
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
    }
}

/// One browsed instance on one interface.
struct Instance {
    state: *mut State,
    name: String,
    interface: u32,
    resolve: DNSServiceRef,
    lookup: DNSServiceRef,
    port: u16,
    txt: HashMap<String, String>,
    addresses: Vec<SocketAddr>,
}

struct State {
    main: DNSServiceRef,
    sink: Arc<dyn Fn(Seen) + Send + Sync>,
    /// The roster filter, checked before an instance is resolved.
    admit: Admit,
    /// Keyed by (instance name, interface index).
    instances: HashMap<(String, u32), Box<Instance>>,
    registrations: Vec<DNSServiceRef>,
}

impl State {
    fn emit(&self, name: &str) {
        let mut txt = HashMap::new();
        let mut addresses = Vec::new();
        let mut any = false;
        for ((instance, _), entry) in &self.instances {
            if instance != name {
                continue;
            }
            any = true;
            if txt.is_empty() {
                txt = entry.txt.clone();
            }
            addresses.extend(entry.addresses.iter().copied());
        }
        if any {
            (self.sink)(Seen::Resolved {
                instance: name.to_string(),
                txt,
                addresses,
            });
        } else {
            (self.sink)(Seen::Removed {
                instance: name.to_string(),
            });
        }
    }

    fn drop_instance(&mut self, key: &(String, u32)) {
        if let Some(instance) = self.instances.remove(key) {
            unsafe {
                if !instance.lookup.is_null() {
                    DNSServiceRefDeallocate(instance.lookup);
                }
                if !instance.resolve.is_null() {
                    DNSServiceRefDeallocate(instance.resolve);
                }
            }
        }
    }

    fn withdraw(&mut self) {
        for registration in self.registrations.drain(..) {
            unsafe { DNSServiceRefDeallocate(registration) };
        }
    }

    fn advertise(&mut self, advert: Advert) {
        self.withdraw();
        let Ok(name) = CString::new(advert.member_id.clone()) else {
            return;
        };
        let regtype = CString::new(SERVICE).expect("no NUL");
        let txt = txt_record(&advert.txt());
        // Each listener's interfaces with that listener's port.
        let registrations = advert.by_port().into_iter().flat_map(|(port, ips)| {
            interface_indexes(&ips)
                .into_iter()
                .map(move |interface| (interface, port))
        });
        for (interface, port) in registrations {
            let mut registration = self.main;
            let code = unsafe {
                DNSServiceRegister(
                    &mut registration,
                    FLAG_SHARE_CONNECTION,
                    interface,
                    name.as_ptr(),
                    regtype.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    port.to_be(),
                    txt.len() as u16,
                    txt.as_ptr().cast(),
                    Some(on_register),
                    std::ptr::null_mut(),
                )
            };
            if code == NO_ERROR {
                self.registrations.push(registration);
            } else {
                tracing::warn!(
                    "mesh discovery: cannot advertise on interface {interface}: DNS-SD error {code}"
                );
            }
        }
    }
}

fn run(
    sink: Arc<dyn Fn(Seen) + Send + Sync>,
    admit: Admit,
    commands: Receiver<Command>,
    ready: Sender<Result<(), i32>>,
) {
    let mut main: DNSServiceRef = std::ptr::null_mut();
    let code = unsafe { DNSServiceCreateConnection(&mut main) };
    if code != NO_ERROR {
        let _ = ready.send(Err(code));
        return;
    }
    let mut state = Box::new(State {
        main,
        sink,
        admit,
        instances: HashMap::new(),
        registrations: Vec::new(),
    });
    let state_ptr: *mut State = &mut *state;
    let regtype = CString::new(SERVICE).expect("no NUL");
    let mut browse = main;
    let code = unsafe {
        DNSServiceBrowse(
            &mut browse,
            FLAG_SHARE_CONNECTION,
            0,
            regtype.as_ptr(),
            std::ptr::null(),
            Some(on_browse),
            state_ptr.cast(),
        )
    };
    if code != NO_ERROR {
        unsafe { DNSServiceRefDeallocate(main) };
        let _ = ready.send(Err(code));
        return;
    }
    let _ = ready.send(Ok(()));
    let fd = unsafe { DNSServiceRefSockFD(main) };
    'outer: loop {
        loop {
            match commands.try_recv() {
                Ok(Command::Advertise(Some(advert))) => state.advertise(advert),
                Ok(Command::Advertise(None)) => state.withdraw(),
                Ok(Command::Stop) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    break 'outer;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
            }
        }
        let mut poll = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe {
            libc::poll(
                &mut poll,
                1,
                Duration::from_millis(200).as_millis() as c_int,
            )
        };
        if ready > 0 {
            if poll.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                tracing::warn!("mesh discovery: the DNS-SD connection closed");
                break;
            }
            let code = unsafe { DNSServiceProcessResult(main) };
            if code != NO_ERROR {
                tracing::warn!("mesh discovery: DNS-SD error {code}");
                break;
            }
        }
    }
    state.withdraw();
    let keys: Vec<_> = state.instances.keys().cloned().collect();
    for key in keys {
        state.drop_instance(&key);
    }
    unsafe {
        DNSServiceRefDeallocate(browse);
        DNSServiceRefDeallocate(main);
    }
}

unsafe fn text(ptr: *const c_char) -> String {
    if ptr.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}

unsafe extern "C" fn on_register(
    _sd: DNSServiceRef,
    _flags: DNSServiceFlags,
    code: DNSServiceErrorType,
    name: *const c_char,
    _regtype: *const c_char,
    _domain: *const c_char,
    _context: *mut c_void,
) {
    if code != NO_ERROR {
        tracing::warn!("mesh discovery: registration failed: DNS-SD error {code}");
    } else {
        tracing::debug!("mesh discovery: advertising {}", unsafe { text(name) });
    }
}

unsafe extern "C" fn on_browse(
    _sd: DNSServiceRef,
    flags: DNSServiceFlags,
    interface: u32,
    code: DNSServiceErrorType,
    name: *const c_char,
    regtype: *const c_char,
    domain: *const c_char,
    context: *mut c_void,
) {
    if code != NO_ERROR {
        return;
    }
    let state = unsafe { &mut *(context as *mut State) };
    let instance = unsafe { text(name) };
    let key = (instance.clone(), interface);
    if flags & FLAG_ADD == 0 {
        state.drop_instance(&key);
        state.emit(&instance);
        return;
    }
    // Resolve only this mesh's roster (the instance name is the member
    // ID), and only so many at once (review #6).
    if state.instances.contains_key(&key)
        || !(state.admit)(&key.0)
        || state.instances.len() >= MAX_INSTANCES
    {
        return;
    }
    let mut entry = Box::new(Instance {
        state: state as *mut State,
        name: instance,
        interface,
        resolve: state.main,
        lookup: std::ptr::null_mut(),
        port: 0,
        txt: HashMap::new(),
        addresses: Vec::new(),
    });
    let entry_ptr: *mut Instance = &mut *entry;
    let code = unsafe {
        DNSServiceResolve(
            &mut entry.resolve,
            FLAG_SHARE_CONNECTION,
            interface,
            name,
            regtype,
            domain,
            Some(on_resolve),
            entry_ptr.cast(),
        )
    };
    if code != NO_ERROR {
        return;
    }
    state.instances.insert(key, entry);
}

unsafe extern "C" fn on_resolve(
    _sd: DNSServiceRef,
    _flags: DNSServiceFlags,
    _interface: u32,
    code: DNSServiceErrorType,
    _fullname: *const c_char,
    host: *const c_char,
    port_be: u16,
    txt_len: u16,
    txt: *const u8,
    context: *mut c_void,
) {
    if code != NO_ERROR {
        return;
    }
    let entry = unsafe { &mut *(context as *mut Instance) };
    let main = unsafe { (*entry.state).main };
    entry.port = u16::from_be(port_be);
    entry.txt = if txt.is_null() {
        HashMap::new()
    } else {
        parse_txt(unsafe { std::slice::from_raw_parts(txt, txt_len as usize) })
    };
    // A new resolve answer (host or port) restarts the address lookup.
    if !entry.lookup.is_null() {
        unsafe { DNSServiceRefDeallocate(entry.lookup) };
        entry.lookup = std::ptr::null_mut();
    }
    entry.addresses.clear();
    let mut lookup = main;
    let code = unsafe {
        DNSServiceGetAddrInfo(
            &mut lookup,
            FLAG_SHARE_CONNECTION,
            entry.interface,
            PROTOCOL_IPV4 | PROTOCOL_IPV6,
            host,
            Some(on_address),
            context,
        )
    };
    if code == NO_ERROR {
        entry.lookup = lookup;
    }
}

unsafe extern "C" fn on_address(
    _sd: DNSServiceRef,
    flags: DNSServiceFlags,
    _interface: u32,
    code: DNSServiceErrorType,
    _host: *const c_char,
    address: *const libc::sockaddr,
    _ttl: u32,
    context: *mut c_void,
) {
    if code != NO_ERROR || address.is_null() {
        return;
    }
    let entry = unsafe { &mut *(context as *mut Instance) };
    let Some(ip) = (unsafe { sockaddr_ip(address) }) else {
        return;
    };
    let socket = SocketAddr::new(ip, entry.port);
    if flags & FLAG_ADD != 0 {
        if !entry.addresses.contains(&socket) && entry.addresses.len() < MAX_ADDRESSES {
            entry.addresses.push(socket);
        }
    } else {
        entry.addresses.retain(|known| *known != socket);
    }
    if flags & FLAG_MORE_COMING == 0 {
        // End the `&mut Instance` borrow before calling `State::emit`, which
        // borrows `&self.instances` (containing this `Instance`).
        let state = entry.state;
        let name = entry.name.clone();
        unsafe { &*state }.emit(&name);
    }
}

unsafe fn sockaddr_ip(address: *const libc::sockaddr) -> Option<IpAddr> {
    match unsafe { (*address).sa_family } as c_int {
        libc::AF_INET => {
            let v4 = unsafe { &*(address as *const libc::sockaddr_in) };
            Some(IpAddr::V4(Ipv4Addr::from(u32::from_be(v4.sin_addr.s_addr))))
        }
        libc::AF_INET6 => {
            let v6 = unsafe { &*(address as *const libc::sockaddr_in6) };
            Some(IpAddr::V6(Ipv6Addr::from(v6.sin6_addr.s6_addr)))
        }
        _ => None,
    }
}

/// The TXT record: each entry a length byte then `key=value`.
fn txt_record(entries: &[(String, String)]) -> Vec<u8> {
    let mut record = Vec::new();
    for (key, value) in entries {
        let entry = format!("{key}={value}");
        let bytes = &entry.as_bytes()[..entry.len().min(255)];
        record.push(bytes.len() as u8);
        record.extend_from_slice(bytes);
    }
    record
}

fn parse_txt(mut record: &[u8]) -> HashMap<String, String> {
    let mut entries = HashMap::new();
    while let Some((&len, rest)) = record.split_first() {
        let len = (len as usize).min(rest.len());
        let (entry, rest) = rest.split_at(len);
        record = rest;
        let entry = String::from_utf8_lossy(entry);
        if let Some((key, value)) = entry.split_once('=') {
            entries
                .entry(key.to_ascii_lowercase())
                .or_insert_with(|| value.to_string());
        }
    }
    entries
}

/// The interface indexes of the listener's addresses, so the advertisement
/// covers only the interfaces the listener is bound on.
fn interface_indexes(addresses: &[IpAddr]) -> Vec<u32> {
    let Ok(interfaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut indexes: Vec<u32> = interfaces
        .iter()
        .filter(|interface| addresses.contains(&interface.ip()))
        .filter_map(|interface| interface.index)
        .collect();
    indexes.sort();
    indexes.dedup();
    indexes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_txt_entries_should_round_trip_through_the_record() {
        let entries = vec![
            ("v".to_string(), "1".to_string()),
            ("m".to_string(), "abc".to_string()),
            ("x".to_string(), "deadbeef".to_string()),
        ];
        let parsed = parse_txt(&txt_record(&entries));
        assert_eq!(parsed.get("v").map(String::as_str), Some("1"));
        assert_eq!(parsed.get("m").map(String::as_str), Some("abc"));
        assert_eq!(parsed.get("x").map(String::as_str), Some("deadbeef"));
    }

    #[test]
    fn given_a_truncated_record_should_parse_what_is_whole() {
        let parsed = parse_txt(&[3, b'v', b'=', b'1', 9, b'm', b'=']);
        assert_eq!(parsed.get("v").map(String::as_str), Some("1"));
        assert_eq!(parsed.get("m").map(String::as_str), Some(""));
    }
}
