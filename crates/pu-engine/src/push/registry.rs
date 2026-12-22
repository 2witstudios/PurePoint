//! `~/.pu/push/devices.json`: the app installs this daemon pushes to. Private
//! (0600): it holds relay tickets.
use crate::principal::device_push_id;
use pu_core::protocol::{PushDeviceRegistration, PushDeviceSummary};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// More than anyone pairs; a bound on what a client can make the daemon store.
const MAX_DEVICES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Device {
    #[serde(flatten)]
    pub registration: PushDeviceRegistration,
    pub registered_at_ms: i64,
    #[serde(default)]
    pub last_result: Option<String>,
    /// The mesh member that registered it over a peer or device session
    /// (C45); none for this computer's own clients. Its registrations go
    /// when it is revoked, leaves the roster, or this computer leaves the
    /// mesh ([`Registry::retain_members`]), and at the next push once it has
    /// lost its `push_register` grant (C2.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_member: Option<String>,
}

impl Device {
    /// Whether this is the very registration `other` is, whatever became of
    /// pushes to it.
    fn same_as(&self, other: &Self) -> bool {
        self.registration == other.registration
            && self.registered_at_ms == other.registered_at_ms
            && self.mesh_member == other.mesh_member
    }

    pub fn summary(&self) -> PushDeviceSummary {
        let r = &self.registration;
        PushDeviceSummary {
            device_id: r.device_id.clone(),
            label: r.label.clone(),
            relay: r.relay.clone(),
            kinds: r.kinds,
            previews: r.previews,
            registered_at_ms: self.registered_at_ms,
            last_result: self.last_result.clone(),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    version: u32,
    devices: Vec<Device>,
}

pub(crate) struct Registry {
    path: PathBuf,
    devices: Vec<Device>,
}

impl Registry {
    /// The devices saved at `path`; none when the file is missing or unreadable.
    pub fn load(path: PathBuf) -> Self {
        let devices: Vec<Device> = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Stored>(&bytes).ok())
            .map(|stored| stored.devices)
            .unwrap_or_default()
            .into_iter()
            .filter(|d| validate(&d.registration).is_ok())
            .take(MAX_DEVICES)
            .collect();
        let mut registry = Self { path, devices };
        registry.rename_phones();
        registry
    }

    /// Mesh phones registered as `phone-<member>` before V3.1: each becomes
    /// [`device_push_id`] of its member, once.
    fn rename_phones(&mut self) {
        let mut renamed = false;
        // One left beside its new name, by an older daemon run in between, goes.
        let named: Vec<String> = self
            .devices
            .iter()
            .map(|d| d.registration.device_id.clone())
            .collect();
        self.devices.retain(|d| {
            let twice = d.mesh_member.as_ref().is_some_and(|member| {
                d.registration.device_id == format!("phone-{member}")
                    && named.contains(&device_push_id(member))
            });
            renamed |= twice;
            !twice
        });
        for device in &mut self.devices {
            if let Some(member) = &device.mesh_member
                && device.registration.device_id == format!("phone-{member}")
            {
                device.registration.device_id = device_push_id(member);
                renamed = true;
            }
        }
        if renamed && let Err(error) = self.save() {
            tracing::warn!(%error, "could not save the renamed push devices");
        }
    }

    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    pub fn get(&self, device_id: &str) -> Option<&Device> {
        self.devices
            .iter()
            .find(|d| d.registration.device_id == device_id)
    }

    /// Add or replace a device (same id), keeping its last result.
    #[cfg(test)]
    pub fn upsert(
        &mut self,
        registration: PushDeviceRegistration,
        now_ms: i64,
    ) -> Result<(), String> {
        self.upsert_as(registration, now_ms, None)
    }

    /// [`Self::upsert`] for `member`'s request (`None`: this computer's
    /// own client). A member may replace only a registration it made.
    pub fn upsert_as(
        &mut self,
        registration: PushDeviceRegistration,
        now_ms: i64,
        member: Option<&str>,
    ) -> Result<(), String> {
        validate(&registration)?;
        if let Some(member) = member
            && self
                .get(&registration.device_id)
                .is_some_and(|existing| existing.mesh_member.as_deref() != Some(member))
        {
            return Err(format!(
                "push device {} is registered by another client",
                registration.device_id
            ));
        }
        let mesh_member = member.map(str::to_owned);
        let registration = PushDeviceRegistration {
            label: registration.label.trim().to_owned(),
            ..registration
        };
        // A relay ticket is one app install's: the same install registered
        // under another ID would get every push twice (V3.1). Another
        // member's registration is never touched.
        self.devices.retain(|d| {
            d.registration.device_id == registration.device_id
                || d.registration.ticket != registration.ticket
                || d.registration.relay != registration.relay
                || (d.mesh_member.is_some() && d.mesh_member != mesh_member)
        });
        if let Some(existing) = self
            .devices
            .iter_mut()
            .find(|d| d.registration.device_id == registration.device_id)
        {
            existing.registration = registration;
            existing.registered_at_ms = now_ms;
            existing.mesh_member = mesh_member;
        } else {
            if self.devices.len() >= MAX_DEVICES {
                return Err(format!("at most {MAX_DEVICES} push devices"));
            }
            self.devices.push(Device {
                registration,
                registered_at_ms: now_ms,
                last_result: None,
                mesh_member,
            });
        }
        self.save()
    }

    /// Remove a device. Whether it was registered.
    #[cfg(test)]
    pub fn remove(&mut self, device_id: &str) -> Result<bool, String> {
        self.remove_as(device_id, None)
    }

    /// [`Self::remove`] for `member`'s request (`None`: this computer's own
    /// client). A member may remove only a registration it made.
    pub fn remove_as(&mut self, device_id: &str, member: Option<&str>) -> Result<bool, String> {
        if let Some(member) = member
            && self
                .get(device_id)
                .is_some_and(|existing| existing.mesh_member.as_deref() != Some(member))
        {
            return Err(format!(
                "push device {device_id} is registered by another client"
            ));
        }
        let before = self.devices.len();
        self.devices
            .retain(|d| d.registration.device_id != device_id);
        if self.devices.len() == before {
            return Ok(false);
        }
        self.save().map(|()| true)
    }

    /// Drop every registration a mesh member made unless `keep` holds for
    /// that member (C45: a revoked or removed member's phone stops getting
    /// previews). How many went.
    pub fn retain_members(&mut self, keep: impl Fn(&str) -> bool) -> Result<usize, String> {
        let before = self.devices.len();
        self.devices
            .retain(|d| d.mesh_member.as_deref().is_none_or(&keep));
        let dropped = before - self.devices.len();
        if dropped == 0 {
            return Ok(0);
        }
        self.save().map(|()| dropped)
    }

    /// Drop every registration no mesh member made. Only the iPad and iPhone
    /// apps register, so these came over SSH, and their apps can no longer
    /// reach this daemon to unregister. How many went.
    pub fn drop_unowned(&mut self) -> Result<usize, String> {
        let before = self.devices.len();
        self.devices.retain(|d| d.mesh_member.is_some());
        let dropped = before - self.devices.len();
        if dropped == 0 {
            return Ok(0);
        }
        self.save().map(|()| dropped)
    }

    /// Drop `tried` if it is still the registration held (not replaced or
    /// removed since it was read). Whether it was. One that can't be saved
    /// is still gone from memory, and tried again after a restart.
    pub fn remove_same(&mut self, tried: &Device) -> bool {
        let before = self.devices.len();
        self.devices.retain(|d| !d.same_as(tried));
        if self.devices.len() == before {
            return false;
        }
        let _ = self.save();
        true
    }

    /// Note what became of a push to `tried`, if it is still held.
    pub fn set_result(&mut self, tried: &Device, result: &str) {
        let Some(device) = self.devices.iter_mut().find(|d| d.same_as(tried)) else {
            return;
        };
        if device.last_result.as_deref() != Some(result) {
            device.last_result = Some(result.to_owned());
            let _ = self.save();
        }
    }

    fn save(&self) -> Result<(), String> {
        let stored = Stored {
            version: 1,
            devices: self.devices.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&stored).map_err(|e| e.to_string())?;
        write_private(&self.path, &bytes)
    }
}

pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        pu_core::private_fs::create_private_dir(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    pu_core::private_fs::write_private_file(path, bytes)
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Why a registration is refused, if it is.
pub(crate) fn validate(r: &PushDeviceRegistration) -> Result<(), String> {
    let id_ok = (8..=64).contains(&r.device_id.len())
        && r.device_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !id_ok {
        return Err("device_id must be 8-64 of A-Z a-z 0-9 - _".into());
    }
    let label = r.label.trim();
    if label.is_empty() || label.chars().count() > 64 || label.chars().any(char::is_control) {
        return Err("label must be 1-64 printable characters".into());
    }
    if !relay_ok(&r.relay) {
        return Err("relay must be an https:// URL (http:// only for loopback)".into());
    }
    if r.ticket.is_empty() || r.ticket.len() > 1024 || !r.ticket.is_ascii() {
        return Err("ticket must be 1-1024 ASCII characters".into());
    }
    if super::seal::device_key(&r.preview_key).is_none() {
        return Err("preview_key must be a base64 X25519 public key".into());
    }
    if r.host_tag.chars().count() > 128 || r.host_tag.chars().any(char::is_control) {
        return Err("host_tag must be at most 128 printable characters".into());
    }
    Ok(())
}

fn relay_ok(relay: &str) -> bool {
    if relay.len() > 512 || relay.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some((scheme, rest)) = relay.split_once("://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let name = if host.starts_with('[') {
        host.split(']').next().map(|h| &h[1..]).unwrap_or("")
    } else {
        host.split(':').next().unwrap_or("")
    };
    match scheme {
        "https" => !name.is_empty(),
        "http" => matches!(name, "127.0.0.1" | "localhost" | "::1"),
        _ => false,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use base64::Engine as _;

    pub(crate) fn registration(id: &str) -> PushDeviceRegistration {
        let key = x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from([7u8; 32]));
        PushDeviceRegistration {
            device_id: id.into(),
            label: " Jono's iPad ".into(),
            relay: "https://push.example.dev".into(),
            ticket: format!("pt1.{id}"),
            preview_key: base64::engine::general_purpose::STANDARD.encode(key.as_bytes()),
            host_tag: "machine-1".into(),
            kinds: Default::default(),
            previews: true,
        }
    }

    /// C45: who registered a device is saved with it, so a revocation after
    /// a restart still finds the phone's registration.
    #[test]
    fn given_a_members_registration_should_keep_its_member_across_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("push/devices.json");
        let mut registry = Registry::load(path.clone());
        registry
            .upsert_as(registration("phone-0001"), 1, Some("d-phone"))
            .unwrap();
        registry.upsert(registration("local-0001"), 1).unwrap();
        let mut loaded = Registry::load(path.clone());
        assert_eq!(
            loaded.get("phone-0001").unwrap().mesh_member.as_deref(),
            Some("d-phone")
        );
        assert_eq!(loaded.get("local-0001").unwrap().mesh_member, None);
        assert_eq!(loaded.retain_members(|member| member != "d-phone"), Ok(1));
        assert_eq!(Registry::load(path).devices().len(), 1);
    }

    /// V3.1: a phone registered before the rename keeps its pushes, under the
    /// ID it registers as now; nothing else is renamed.
    #[test]
    fn given_a_stored_phone_should_be_renamed_once_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("push/devices.json");
        let mut before = Registry::load(path.clone());
        for (id, member) in [
            ("phone-d-one", Some("d-one")),
            ("phone-d-two", Some("m-computer")),
            ("phone-local", None),
        ] {
            before.upsert_as(registration(id), 7, member).unwrap();
        }
        let ids = |registry: &Registry| -> Vec<String> {
            let devices = registry.devices().iter();
            devices.map(|d| d.registration.device_id.clone()).collect()
        };
        let expected = ["device-d-one", "phone-d-two", "phone-local"];
        assert_eq!(ids(&Registry::load(path.clone())), expected);
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("\"device_id\": \"phone-d-one\""), "{saved}");
        let again = Registry::load(path);
        assert_eq!(ids(&again), expected);
        assert_eq!(again.get("device-d-one").unwrap().registered_at_ms, 7);
    }

    /// V3.1: an older daemon run in between can leave a phone stored under both
    /// IDs. The new one wins, so it isn't pushed to twice.
    #[test]
    fn given_a_phone_stored_under_both_ids_should_keep_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("push/devices.json");
        let mut before = Registry::load(path.clone());
        for (id, at) in [("phone-d-one", 7), ("device-d-one", 9)] {
            let mut stored = registration(id);
            stored.ticket = format!("ticket-{id}");
            before.upsert_as(stored, at, Some("d-one")).unwrap();
        }
        assert_eq!(before.devices().len(), 2);
        for _ in 0..2 {
            let after = Registry::load(path.clone());
            assert_eq!(after.devices().len(), 1);
            assert_eq!(after.get("device-d-one").unwrap().registered_at_ms, 9);
        }
    }

    /// V3.1: one app install is pushed to once. Its registration under another
    /// ID goes, unless another member owns it (C2.3).
    #[test]
    fn given_the_same_ticket_should_drop_only_an_unowned_or_own_registration() {
        let dir = tempfile::tempdir().unwrap();
        let mut registry = Registry::load(dir.path().join("push/devices.json"));
        let same = |id: &str| PushDeviceRegistration {
            ticket: "pt1.same".into(),
            ..registration(id)
        };
        let elsewhere = PushDeviceRegistration {
            relay: "https://other.example.dev".into(),
            ..same("elsewhere-1")
        };
        for (device, member) in [
            (same("ssh-era-1"), None),
            (same("own-older-1"), Some("d-ipad")),
            (same("others-1"), Some("d-phone")),
            (elsewhere, None),
            (registration("unrelated-1"), None),
            (same("device-d-ipad"), Some("d-ipad")),
        ] {
            registry.upsert_as(device, 1, member).unwrap();
        }
        let ids: Vec<&str> = registry
            .devices()
            .iter()
            .map(|d| d.registration.device_id.as_str())
            .collect();
        assert_eq!(
            ids,
            ["others-1", "elsewhere-1", "unrelated-1", "device-d-ipad"]
        );

        // This computer's own client drops no member's either.
        registry.upsert(same("ssh-era-1"), 2).unwrap();
        assert!(registry.get("device-d-ipad").is_some());
        assert!(registry.get("others-1").is_some());
    }

    #[test]
    fn given_devices_should_save_them_privately_and_load_them_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("push/devices.json");
        let mut registry = Registry::load(path.clone());
        assert!(registry.devices().is_empty());
        registry.upsert(registration("device-0001"), 10).unwrap();
        registry.upsert(registration("device-0002"), 11).unwrap();
        let tried = registry.get("device-0001").unwrap().clone();
        registry.set_result(&tried, "sent");
        let mut changed = registration("device-0001");
        changed.kinds.finished = true;
        registry.upsert(changed, 12).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let loaded = Registry::load(path.clone());
        assert_eq!(loaded.devices().len(), 2);
        let first = loaded.get("device-0001").unwrap();
        assert_eq!(first.registration.label, "Jono's iPad");
        assert!(first.registration.kinds.finished);
        assert_eq!(first.registered_at_ms, 12);
        assert_eq!(first.last_result.as_deref(), Some("sent"));
        let summary = first.summary();
        assert_eq!(summary.device_id, "device-0001");
        assert!(
            !serde_json::to_string(&summary)
                .unwrap()
                .contains("pt1.device-0001")
        );
        let mut registry = loaded;
        assert!(registry.remove("device-0002").unwrap());
        assert!(!registry.remove("device-0002").unwrap());
        assert_eq!(Registry::load(path).devices().len(), 1);
    }

    #[test]
    fn given_bad_registrations_should_refuse_them() {
        let ok = registration("device-0001");
        assert_eq!(validate(&ok), Ok(()));
        let cases: Vec<(&str, PushDeviceRegistration)> = vec![
            (
                "short id",
                PushDeviceRegistration {
                    device_id: "abc".into(),
                    ..ok.clone()
                },
            ),
            (
                "id chars",
                PushDeviceRegistration {
                    device_id: "device/../x".into(),
                    ..ok.clone()
                },
            ),
            (
                "empty label",
                PushDeviceRegistration {
                    label: "  ".into(),
                    ..ok.clone()
                },
            ),
            (
                "http relay",
                PushDeviceRegistration {
                    relay: "http://push.example.dev".into(),
                    ..ok.clone()
                },
            ),
            (
                "relay scheme",
                PushDeviceRegistration {
                    relay: "file:///etc/passwd".into(),
                    ..ok.clone()
                },
            ),
            (
                "userinfo trick",
                PushDeviceRegistration {
                    relay: "http://localhost@evil.dev".into(),
                    ..ok.clone()
                },
            ),
            (
                "no ticket",
                PushDeviceRegistration {
                    ticket: String::new(),
                    ..ok.clone()
                },
            ),
            (
                "bad key",
                PushDeviceRegistration {
                    preview_key: "AAAA".into(),
                    ..ok.clone()
                },
            ),
            (
                "tag control",
                PushDeviceRegistration {
                    host_tag: "a\nb".into(),
                    ..ok.clone()
                },
            ),
        ];
        for (name, bad) in cases {
            assert!(validate(&bad).is_err(), "{name}");
        }
        for relay in [
            "http://127.0.0.1:4000",
            "http://localhost:3000/",
            "http://[::1]:8080",
            "https://a.b/c",
        ] {
            assert!(relay_ok(relay), "{relay}");
        }
        let dir = tempfile::tempdir().unwrap();
        let mut registry = Registry::load(dir.path().join("devices.json"));
        for n in 0..MAX_DEVICES {
            registry
                .upsert(registration(&format!("device-{n:04}")), 0)
                .unwrap();
        }
        assert!(registry.upsert(registration("device-9999"), 0).is_err());
        assert!(
            registry.upsert(registration("device-0000"), 1).is_ok(),
            "an update still fits"
        );
    }
}
