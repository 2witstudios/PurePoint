//! `pu computer`: how much agents may do with the apps on this computer.

use std::path::Path;

use clap::ValueEnum;
use pu_core::protocol::{Request, Response};
use pu_core::roles::Trust;

use crate::error::CliError;
use crate::{client, daemon_ctrl, output};

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Level {
    /// They don't have the tools
    Off,
    /// They ask you before a step that sends, deletes, pays, publishes or
    /// installs
    Ask,
    /// Nothing asks you
    Full,
}

pub async fn run(socket: &Path, level: Option<Level>, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let request = match level {
        None => Request::ComputerTrust,
        Some(level) => Request::ComputerTrustSet {
            trust: match level {
                Level::Off => Trust::Off,
                Level::Ask => Trust::Ask,
                Level::Full => Trust::Full,
            },
        },
    };
    let answer = client::send_request(socket, &request).await?;
    let answer = output::check_response(answer, json)?;
    output::print_response(&answer, json)
}

pub fn print(response: &Response) {
    let Response::ComputerTrust { trust } = response else {
        return;
    };
    let means = match trust {
        Trust::Off => {
            "agents don't have the tools that use the apps on this computer.\n`pu computer ask` switches them on"
        }
        Trust::Ask => {
            "agents may use the apps on this computer, and ask you before a step that sends, deletes, pays, publishes or installs"
        }
        Trust::Full => {
            "agents may do anything with the apps on this computer, and nothing asks you"
        }
    };
    println!("{trust}: {means}.\nA role can say less (`computer:`), never more.");
}
