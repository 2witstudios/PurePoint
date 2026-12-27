//! What the command line and the tools both do for a mesh.

use pu_core::mesh::policy::{GROUP_OPS, Grant, presets};
use pu_core::protocol::PendingMember;

/// What signs `wanted` with the operations of `preset` too, and which
/// operations went into a grant of their own. A preset's group operations act
/// on the whole machine, so with projects they are signed without them (C42
/// Rev 2.8.2 ruling 11). One named in `wanted` stays in the scoped grant,
/// which the daemon refuses.
pub fn grants(mut wanted: Grant, preset: Option<&str>) -> (Vec<Grant>, Vec<String>) {
    let expanded = preset.and_then(presets::ops).unwrap_or_default();
    let (groups, rest) = preset_split(&expanded, &wanted.ops, wanted.projects.is_some());
    for op in rest {
        if !wanted.ops.contains(&op) {
            wanted.ops.push(op);
        }
    }
    let whole = Grant {
        ops: groups.clone(),
        projects: None,
        ..wanted.clone()
    };
    let mut grants = vec![wanted];
    if !groups.is_empty() {
        grants.push(whole);
    }
    (grants, groups)
}

/// Splits preset operations `expanded` into the group operations to grant
/// unscoped and the rest. Without projects, nothing is split. A group
/// operation already named in `explicit` is left where it was named.
fn preset_split(
    expanded: &[String],
    explicit: &[String],
    scoped: bool,
) -> (Vec<String>, Vec<String>) {
    expanded
        .iter()
        .cloned()
        .partition(|op| scoped && GROUP_OPS.contains(&op.as_str()) && !explicit.contains(op))
}

/// The member ID of the join that `named` means, by the code it shows or its
/// ID; `named` itself when none does, for the daemon to refuse.
pub fn waiting(pending: &[PendingMember], named: String) -> Result<String, String> {
    let mut shown = pending.iter().filter(|one| one.fingerprint == named);
    match (shown.next(), shown.next()) {
        (Some(one), None) => Ok(one.member_id.clone()),
        (Some(_), Some(_)) => Err(format!("two joins show {named}: give the member ID of one")),
        _ => Ok(named),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_the_code_a_machine_shows_should_name_its_join() {
        let joins = |member_id: &str| pu_core::protocol::PendingMember {
            member_id: member_id.into(),
            kind: pu_core::mesh::root::MemberKind::Computer,
            fingerprint: pu_core::mesh::join::fingerprint(member_id),
            name: "box".into(),
            at: 0,
            expires_at: 0,
            via: "m-holder".into(),
            returning: None,
            needs_update: None,
        };
        let one = [joins("m-abcdefgh"), joins("m-zzzzzzgh")];
        let named = |pending: &[_], name: &str| super::waiting(pending, name.into());
        assert_eq!(named(&one, "m-abcdef"), Ok("m-abcdefgh".into()));
        assert_eq!(named(&one, "m-abcdefgh"), Ok("m-abcdefgh".into()));
        assert_eq!(named(&one, "m-other"), Ok("m-other".into()));
        let two = [joins("m-abcdefgh"), joins("m-abcdefij")];
        assert!(named(&two, "m-abcdef").is_err());
    }

    /// Ruling 11 (Rev 2.8.2): a preset limited to projects grants its group
    /// operations unscoped and the rest scoped; unscoped, nothing splits; a
    /// group operation named with --ops is not moved out of the scoped grant.
    #[test]
    fn given_a_preset_with_group_operations_limited_to_projects_should_split_them_out() {
        let manage = presets::ops("manage").unwrap();
        let (groups, rest) = preset_split(&manage, &[], true);
        // Manage's group operations (an admin's own `mesh_join` is in no
        // preset).
        assert_eq!(groups, ["projects", "machine_home", "push_register"]);
        assert!(groups.iter().all(|op| GROUP_OPS.contains(&op.as_str())));
        assert_eq!(
            groups.len(),
            GROUP_OPS
                .iter()
                .filter(|op| manage.iter().any(|m| m == *op))
                .count()
        );
        assert!(rest.iter().all(|op| !GROUP_OPS.contains(&op.as_str())));
        assert_eq!(groups.len() + rest.len(), manage.len());

        let (groups, rest) = preset_split(&manage, &[], false);
        assert!(groups.is_empty());
        assert_eq!(rest, manage);

        let named = vec!["projects".to_string()];
        let (groups, _) = preset_split(&manage, &named, true);
        assert!(!groups.contains(&"projects".to_string()));

        // View and Control have no group operation.
        for preset in ["view", "control"] {
            let (groups, _) = preset_split(&presets::ops(preset).unwrap(), &[], true);
            assert!(groups.is_empty(), "{preset}: {groups:?}");
        }
    }
}
