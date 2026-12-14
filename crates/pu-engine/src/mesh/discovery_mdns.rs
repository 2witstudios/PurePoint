//! DNS-SD on Windows and Linux: the `mdns-sd` responder in process
//! (ruling 3). One daemon browses on every interface, and a thread turns
//! its events into [`Seen`]; the advertisement has a daemon of its own,
//! enabled on the listener's bound interfaces only (review #7).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};

use super::{Admit, Advert, SERVICE, Seen};

fn ty_domain() -> String {
    format!("{SERVICE}.local.")
}

/// The interfaces an advertisement for `addresses` is sent on: theirs.
pub(crate) fn advert_interfaces(addresses: &[std::net::IpAddr]) -> Vec<IfKind> {
    addresses.iter().map(|ip| IfKind::Addr(*ip)).collect()
}

pub struct Responder {
    daemon: ServiceDaemon,
    /// The current advertisement: a daemon and full name per port.
    registered: Mutex<Vec<(ServiceDaemon, String)>>,
}

/// Withdraw an advertisement and stop its daemon.
fn withdraw((daemon, fullname): (ServiceDaemon, String)) {
    let _ = daemon.unregister(&fullname);
    let _ = daemon.shutdown();
}

impl Responder {
    /// The roster filter is applied to resolved instances (by [`Seen`]'s
    /// sink): `mdns-sd` resolves before it reports.
    pub fn start(sink: Arc<dyn Fn(Seen) + Send + Sync>, _admit: Admit) -> std::io::Result<Self> {
        let daemon = ServiceDaemon::new().map_err(std::io::Error::other)?;
        let events = daemon.browse(&ty_domain()).map_err(std::io::Error::other)?;
        std::thread::Builder::new()
            .name("pu-mesh-browse".into())
            .spawn(move || {
                // Ends when the daemon shuts down and drops the sender.
                while let Ok(event) = events.recv() {
                    match event {
                        ServiceEvent::ServiceResolved(service) => {
                            let txt: HashMap<String, String> = service
                                .txt_properties
                                .iter()
                                .map(|p| (p.key().to_string(), p.val_str().to_string()))
                                .collect();
                            let addresses = service
                                .addresses
                                .iter()
                                .map(|ip| std::net::SocketAddr::new(ip.to_ip_addr(), service.port))
                                .collect();
                            sink(Seen::Resolved {
                                instance: mdns_sd::instance_name_unescaped(&service.fullname),
                                txt,
                                addresses,
                            });
                        }
                        ServiceEvent::ServiceRemoved(_, fullname) => sink(Seen::Removed {
                            instance: mdns_sd::instance_name_unescaped(&fullname),
                        }),
                        _ => {}
                    }
                }
            })?;
        Ok(Self {
            daemon,
            registered: Mutex::new(Vec::new()),
        })
    }

    pub fn advertise(&self, advert: Option<Advert>) {
        let mut registered = self.registered.lock().unwrap_or_else(|e| e.into_inner());
        for current in registered.drain(..) {
            withdraw(current);
        }
        let Some(advert) = advert else { return };
        let txt: HashMap<String, String> = advert.txt().into_iter().collect();
        // The host name carries no display name: a prefix of the member ID.
        let host = format!(
            "pu-{}.local.",
            advert.member_id.chars().take(12).collect::<String>()
        );
        // One daemon per listener port, enabled on that listener's
        // interfaces only.
        for (port, ips) in advert.by_port() {
            let info = match ServiceInfo::new(
                &ty_domain(),
                &advert.member_id,
                &host,
                ips.as_slice(),
                port,
                txt.clone(),
            ) {
                Ok(info) => info,
                Err(e) => {
                    tracing::warn!("mesh discovery: cannot describe the advertisement: {e}");
                    continue;
                }
            };
            let fullname = info.get_fullname().to_string();
            let advertised = ServiceDaemon::new().and_then(|daemon| {
                let setup = daemon
                    .disable_interface(IfKind::All)
                    .and_then(|()| daemon.enable_interface(advert_interfaces(&ips)))
                    .and_then(|()| daemon.register(info));
                match setup {
                    Ok(()) => Ok(daemon),
                    Err(error) => {
                        let _ = daemon.shutdown();
                        Err(error)
                    }
                }
            });
            match advertised {
                Ok(daemon) => registered.push((daemon, fullname)),
                Err(e) => tracing::warn!("mesh discovery: cannot advertise on port {port}: {e}"),
            }
        }
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        for current in self
            .registered
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            withdraw(current);
        }
        let _ = self.daemon.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review #7: an advertisement is sent on the listener's bound
    /// interfaces, each named by its address, and nowhere else.
    #[test]
    fn given_bound_addresses_should_advertise_on_their_interfaces_only() {
        let bound: Vec<std::net::IpAddr> =
            vec!["192.168.1.20".parse().unwrap(), "10.0.0.5".parse().unwrap()];
        let kinds = advert_interfaces(&bound);
        assert_eq!(kinds.len(), 2);
        for (kind, ip) in kinds.iter().zip(&bound) {
            assert!(matches!(kind, IfKind::Addr(a) if a == ip), "{kind:?}");
        }
        assert!(advert_interfaces(&[]).is_empty());
    }
}
