//! Find the machine an ID is on before the command runs
//! (`pu_tools::locate`), and route this invocation there.

use std::path::Path;

use crate::address::{self, Target};
use crate::error::CliError;

pub use pu_tools::locate::Wanted;
use pu_tools::locate::{Search, locate as find_place};

/// Route this invocation to the machine that has `wanted`. Without one, or
/// when it's here, the command runs here and gives its own answer.
pub async fn locate(socket: &Path, wanted: &Wanted<'_>) -> Result<(), CliError> {
    let project = super::explicit_project();
    let reach = address::reach(socket);
    let search = Search {
        socket,
        reach: &reach,
        project: project.as_deref(),
    };
    if !search.needed(wanted) {
        return Ok(());
    }
    crate::daemon_ctrl::ensure_daemon(socket).await?;
    let place = find_place(&search, wanted, &|note| eprintln!("{note}")).await?;
    if let Some(root) = place.project {
        super::set_project_override(root);
    }
    address::set_routed(match place.route.remote() {
        Some((member_id, name)) => Target::Mesh {
            member_id: member_id.into(),
            name: name.into(),
        },
        None => Target::Local,
    });
    Ok(())
}
