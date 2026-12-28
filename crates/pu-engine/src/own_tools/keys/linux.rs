//! The keyring of a Linux desktop, over the Secret Service API that GNOME's
//! and KDE's speak: <https://specifications.freedesktop.org/secret-service/>
//!
//! Any program of the person's can read it while it is unlocked. Whatever
//! would ask the person something is left alone: that takes a call of its own
//! (`Prompt`), which is never made.

use std::collections::HashMap;
use std::time::Duration;

use zbus::{Connection, ObjectPath, OwnedObjectPath, OwnedVariant, Proxy, Variant, connection};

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

/// Do `work`, on a thread that may wait for it.
fn waits_for<T>(work: impl Future<Output = Result<T, Shut>>) -> Result<T, Shut> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let runtime = runtime.map_err(|error| Shut::Other(error.to_string()))?;
    runtime.block_on(work)
}

impl Open {
    async fn new() -> Result<Self, Shut> {
        // Without a session there is no bus, and no keyring either.
        let bus = connection::Builder::session().method_timeout(WITHIN);
        let bus = bus.build().await.map_err(|_| Shut::NoStore)?;
        let service = proxy(&bus, AT, "Service").await?;
        let (_, session): (OwnedVariant, OwnedObjectPath) = service
            .call("OpenSession", &("plain", Variant::from("")))
            .await
            .map_err(wrong)?;
        let collection: OwnedObjectPath = service
            .call("ReadAlias", &("default",))
            .await
            .map_err(wrong)?;
        if is_none(&collection) {
            return Err(Shut::NoStore);
        }
        // Unlocks only what it can without asking.
        let (open, _): (Vec<OwnedObjectPath>, OwnedObjectPath) = service
            .call("Unlock", &(vec![&collection],))
            .await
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

    async fn find(&self, id: &str) -> Result<Vec<OwnedObjectPath>, Shut> {
        let collection = proxy(&self.bus, &self.collection, "Collection").await?;
        collection
            .call("SearchItems", &(attributes(id),))
            .await
            .map_err(wrong)
    }
}

async fn proxy<'a>(bus: &Connection, at: &'a str, of: &str) -> Result<Proxy<'a>, Shut> {
    let of = format!("org.freedesktop.Secret.{of}");
    Proxy::new(bus, SERVICE, at, of).await.map_err(wrong)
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
        waits_for(async {
            let open = Open::new().await?;
            let found = open.find(id).await?;
            let item = found.first().ok_or(Shut::TypeAgain)?;
            let item = proxy(&open.bus, item, "Item").await?;
            let sent = item.call("GetSecret", &(&open.session,)).await;
            let (sent,): (Sent,) = sent.map_err(wrong)?;
            Ok(sent.2)
        })
    }

    fn write(&self, id: &str, what: &[u8]) -> Result<(), Shut> {
        let about = HashMap::from([
            (
                "org.freedesktop.Secret.Item.Label",
                Variant::from("A key for one of your tools in PurePoint"),
            ),
            (
                "org.freedesktop.Secret.Item.Attributes",
                Variant::from(attributes(id)),
            ),
        ]);
        waits_for(async {
            let open = Open::new().await?;
            let session = ObjectPath::from(&open.session);
            let secret = (session, Vec::<u8>::new(), what, "text/plain");
            let collection = proxy(&open.bus, &open.collection, "Collection").await?;
            let (item, _): (OwnedObjectPath, OwnedObjectPath) = collection
                .call("CreateItem", &(about, secret, true))
                .await
                .map_err(wrong)?;
            // The collection is open, and it would ask the person all the same.
            match is_none(&item) {
                true => Err(Shut::Asks),
                false => Ok(()),
            }
        })
    }

    fn remove(&self, id: &str) -> Result<(), Shut> {
        waits_for(async {
            let open = Open::new().await?;
            for item in open.find(id).await? {
                let item = proxy(&open.bus, &item, "Item").await?;
                let prompt = item.call("Delete", &()).await;
                let prompt: OwnedObjectPath = prompt.map_err(wrong)?;
                if !is_none(&prompt) {
                    return Err(Shut::Asks);
                }
            }
            Ok(())
        })
    }
}
