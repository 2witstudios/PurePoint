//! The keyring of a Linux desktop, over the Secret Service API that GNOME's
//! and KDE's speak: <https://specifications.freedesktop.org/secret-service/>
//!
//! Any program of the person's can read it while it is unlocked. Whatever
//! would ask the person something is left alone: that takes a call of its own
//! (`Prompt`), which is never made.

use std::collections::HashMap;
use std::time::Duration;

use zbus::blocking::{Connection, Proxy, connection};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use super::{RELEASED, Shut, Vault, What, about_development};

const SERVICE: &str = "org.freedesktop.secrets";
const AT: &str = "/org/freedesktop/secrets";
/// Less than whoever waits for all of it.
const WITHIN: Duration = Duration::from_secs(4);

/// The session, its parameters, the value, and what kind of value it is.
type Sent = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

pub(super) struct Keyring;

/// The collection that programs keep things in, unlocked.
struct Open {
    bus: Connection,
    session: OwnedObjectPath,
    collection: OwnedObjectPath,
}

fn wrong(error: zbus::Error) -> Shut {
    if let zbus::Error::MethodError(name, ..) = &error {
        match name.as_str() {
            "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NameHasNoOwner" => return Shut::NoStore,
            "org.freedesktop.Secret.Error.IsLocked" => return Shut::Locked,
            "org.freedesktop.Secret.Error.NoSuchObject" => return Shut::TypeAgain,
            _ => {}
        }
    }
    Shut::Other(error.to_string())
}

fn is_none(path: &OwnedObjectPath) -> bool {
    path.as_str() == "/"
}

impl Open {
    fn new() -> Result<Self, Shut> {
        // Without a session there is no bus, and no keyring either.
        let bus = connection::Builder::session().map_err(|_| Shut::NoStore)?;
        let bus = bus.method_timeout(WITHIN).build();
        let bus = bus.map_err(|_| Shut::NoStore)?;
        let service = proxy(&bus, AT, "Service")?;
        let (_, session): (OwnedValue, OwnedObjectPath) = service
            .call("OpenSession", &("plain", Value::from("")))
            .map_err(wrong)?;
        let collection: OwnedObjectPath =
            service.call("ReadAlias", &("default",)).map_err(wrong)?;
        if is_none(&collection) {
            return Err(Shut::NoStore);
        }
        // Unlocks only what it can without asking.
        let (open, _): (Vec<OwnedObjectPath>, OwnedObjectPath) = service
            .call("Unlock", &(vec![&collection],))
            .map_err(wrong)?;
        if !open.contains(&collection) {
            return Err(Shut::Locked);
        }
        Ok(Self {
            bus,
            session,
            collection,
        })
    }

    fn find(&self, id: &str) -> Result<Vec<OwnedObjectPath>, Shut> {
        let collection = proxy(&self.bus, &self.collection, "Collection")?;
        collection
            .call("SearchItems", &(attributes(id),))
            .map_err(wrong)
    }
}

fn proxy<'a>(bus: &Connection, at: &'a str, of: &str) -> Result<Proxy<'a>, Shut> {
    let of = format!("org.freedesktop.Secret.{of}");
    Proxy::new(bus, SERVICE, at, of).map_err(wrong)
}

fn attributes(id: &str) -> HashMap<&'static str, &str> {
    let application = match RELEASED {
        true => "PurePoint",
        false => "PurePoint development",
    };
    HashMap::from([("application", application), ("tool-key", id)])
}

impl Vault for Keyring {
    fn name(&self) -> &'static str {
        match RELEASED {
            true => "keyring",
            false => "keyring-development",
        }
    }

    fn takes_over(&self) -> bool {
        RELEASED
    }

    fn about(&self, of: &What) -> Option<&'static str> {
        (!RELEASED).then_some(about_development(of))
    }

    fn has_stand_in(&self) -> bool {
        RELEASED
    }

    fn read(&self, id: &str) -> Result<Vec<u8>, Shut> {
        let open = Open::new()?;
        let found = open.find(id)?;
        let item = found.first().ok_or(Shut::TypeAgain)?;
        let item = proxy(&open.bus, item, "Item")?;
        let (sent,): (Sent,) = item.call("GetSecret", &(&open.session,)).map_err(wrong)?;
        Ok(sent.2)
    }

    fn write(&self, id: &str, what: &[u8]) -> Result<(), Shut> {
        let open = Open::new()?;
        let about = HashMap::from([
            (
                "org.freedesktop.Secret.Item.Label",
                Value::from("A key for one of your tools in PurePoint"),
            ),
            (
                "org.freedesktop.Secret.Item.Attributes",
                Value::from(attributes(id)),
            ),
        ]);
        let session = ObjectPath::from(&open.session);
        let secret = (session, Vec::<u8>::new(), what, "text/plain");
        let collection = proxy(&open.bus, &open.collection, "Collection")?;
        let (item, _): (OwnedObjectPath, OwnedObjectPath) = collection
            .call("CreateItem", &(about, secret, true))
            .map_err(wrong)?;
        // The collection is open, and it would ask the person all the same.
        match is_none(&item) {
            true => Err(Shut::Asks),
            false => Ok(()),
        }
    }

    fn remove(&self, id: &str) -> Result<(), Shut> {
        let open = Open::new()?;
        for item in open.find(id)? {
            let item = proxy(&open.bus, &item, "Item")?;
            let prompt: OwnedObjectPath = item.call("Delete", &()).map_err(wrong)?;
            if !is_none(&prompt) {
                return Err(Shut::Asks);
            }
        }
        Ok(())
    }
}
