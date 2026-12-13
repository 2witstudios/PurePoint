//! `pu push`: the phones and iPads this machine's daemon sends push
//! notifications to. Apps register themselves; this lists, tests and removes.
use crate::client;
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use clap::Subcommand;
use pu_core::protocol::{PushDeviceSummary, Request};
use std::path::Path;

#[derive(Subcommand)]
pub enum PushAction {
    /// List the devices that get push notifications from this machine
    Devices {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Send a test notification to a device
    Test {
        /// The device id (from `pu push devices`)
        device: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Stop sending push notifications to a device
    Remove {
        /// The device id (from `pu push devices`)
        device: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
}

pub async fn run(socket: &Path, action: PushAction) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    daemon_ctrl::ensure_protocol(
        socket,
        daemon_ctrl::PUSH_PROTOCOL,
        "push notification devices",
    )
    .await?;
    let (request, json) = match action {
        PushAction::Devices { json } => (Request::PushDevices, json),
        PushAction::Test { device, json } => (Request::PushTest { device_id: device }, json),
        PushAction::Remove { device, json } => {
            (Request::PushUnregister { device_id: device }, json)
        }
    };
    let response = output::check_response(client::send_request(socket, &request).await?, json)?;
    output::print_response(&response, json)
}

pub(crate) fn device_lines(devices: &[PushDeviceSummary]) -> String {
    if devices.is_empty() {
        return "No devices. Turn on notifications in the PurePoint app on your iPhone or iPad.\n"
            .into();
    }
    let mut out = String::new();
    for d in devices {
        let mut kinds = Vec::new();
        for (on, name) in [
            (d.kinds.question, "questions"),
            (d.kinds.permission, "permissions"),
            (d.kinds.finished, "finished"),
            (d.kinds.error, "errors"),
        ] {
            if on {
                kinds.push(name);
            }
        }
        let kinds = if kinds.is_empty() {
            "nothing".into()
        } else {
            kinds.join(", ")
        };
        let previews = if d.previews {
            "previews"
        } else {
            "no previews"
        };
        let last = d
            .last_result
            .as_deref()
            .map(|r| format!(", last {r}"))
            .unwrap_or_default();
        out.push_str(&format!(
            "{}  {}  ({kinds}; {previews}{last})\n",
            d.device_id, d.label
        ));
    }
    out
}

pub(crate) fn test_line(result: &str, reason: Option<&str>) -> String {
    let because = reason.map(|r| format!(" ({r})")).unwrap_or_default();
    match result {
        "sent" => "Sent. It should appear on the device in a few seconds.".into(),
        "gone" => format!(
            "The device can no longer receive pushes{because}; it was removed. Open the app to register it again."
        ),
        "retry" => {
            format!("The relay or Apple could not take it right now{because}. Try again shortly.")
        }
        _ => format!("Rejected{because}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pu_core::protocol::PushKinds;

    #[test]
    fn given_devices_should_list_what_each_gets() {
        assert!(device_lines(&[]).starts_with("No devices."));
        let device = PushDeviceSummary {
            device_id: "device-0001".into(),
            label: "Jono's iPad".into(),
            relay: "https://relay".into(),
            kinds: PushKinds {
                error: true,
                ..PushKinds::default()
            },
            previews: false,
            registered_at_ms: 0,
            last_result: Some("sent".into()),
        };
        assert_eq!(
            device_lines(&[device]),
            "device-0001  Jono's iPad  (questions, permissions, errors; no previews, last sent)\n"
        );
        assert!(test_line("gone", Some("Unregistered")).contains("(Unregistered); it was removed"));
        assert!(test_line("sent", None).starts_with("Sent."));
    }
}
