//! DNS-SD on Windows and Linux: the `mdns-sd` responder in process
//! (ruling 3). One daemon thread answers and browses; a second thread
//! turns its browse events into [`Seen`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};

use super::{Advert, SERVICE, Seen};

fn ty_domain() -> String {
    format!("{SERVICE}.local.")
}

pub struct Responder {
    daemon: ServiceDaemon,
    /// The full name of the current advertisement.
    registered: Mutex<Option<String>>,
}

impl Responder {
    pub fn start(sink: Arc<dyn Fn(Seen) + Send + Sync>) -> std::io::Result<Self> {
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
            registered: Mutex::new(None),
        })
    }

    pub fn advertise(&self, advert: Option<Advert>) {
        let mut registered = self.registered.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(fullname) = registered.take() {
            let _ = self.daemon.unregister(&fullname);
        }
        let Some(advert) = advert else { return };
        if advert.addresses.is_empty() {
            return;
        }
        let txt: HashMap<String, String> = advert.txt().into_iter().collect();
        // The host name carries no display name: a prefix of the member ID.
        let host = format!(
            "pu-{}.local.",
            advert.member_id.chars().take(12).collect::<String>()
        );
        let info = match ServiceInfo::new(
            &ty_domain(),
            &advert.member_id,
            &host,
            advert.addresses.as_slice(),
            advert.port,
            txt,
        ) {
            Ok(info) => info,
            Err(e) => {
                tracing::warn!("mesh discovery: cannot describe the advertisement: {e}");
                return;
            }
        };
        let fullname = info.get_fullname().to_string();
        match self.daemon.register(info) {
            Ok(()) => *registered = Some(fullname),
            Err(e) => tracing::warn!("mesh discovery: cannot advertise: {e}"),
        }
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        if let Some(fullname) = self
            .registered
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = self.daemon.unregister(&fullname);
        }
        let _ = self.daemon.shutdown();
    }
}
