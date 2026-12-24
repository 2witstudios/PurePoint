//! `pu skills` output.

use pu_core::protocol::{SkillConflict, SkillInfo, SkillScope};

/// The skills grouped as the Agents & skills page shows them, then a line about any
/// conflicts.
pub(crate) fn skill_list_lines(skills: &[SkillInfo], conflicts: &[SkillConflict]) -> String {
    let mut out = String::new();
    for (scope, heading) in [
        (SkillScope::Builtin, "PurePoint (updates with the app)"),
        (SkillScope::User, "Yours (~/.agents/skills)"),
        (SkillScope::Project, "Project (.agents/skills)"),
    ] {
        let group: Vec<_> = skills.iter().filter(|s| s.scope == scope).collect();
        if group.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(heading);
        out.push('\n');
        let width = group.iter().map(|s| s.name.len()).max().unwrap_or(0);
        for skill in group {
            out.push_str(&format!(
                "  {:width$}  {}\n",
                skill.name,
                first_line(&skill.description)
            ));
        }
    }
    if out.is_empty() {
        out.push_str("no skills\n");
    }
    if !conflicts.is_empty() {
        out.push_str(&format!(
            "\n{} skill conflict{} to resolve: pu skills conflicts\n",
            conflicts.len(),
            if conflicts.len() == 1 { "" } else { "s" }
        ));
    }
    out
}

/// Each conflict, its copies, and how to settle it.
pub fn skill_conflict_lines(conflicts: &[SkillConflict]) -> String {
    if conflicts.is_empty() {
        return "no skill conflicts\n".into();
    }
    let mut out = String::new();
    for conflict in conflicts {
        let place = conflict
            .project_root
            .as_deref()
            .map_or_else(String::new, |root| format!(" in {root}"));
        out.push_str(&format!("{}{place}\n", conflict.id));
        if conflict.builtin {
            out.push_str(&format!(
                "  current    {}  (yours, holding a PurePoint skill's name)\n",
                conflict.current.path
            ));
            out.push_str("  purepoint  PurePoint's built-in\n");
        } else {
            out.push_str(&format!("  current    {}\n", conflict.current.path));
            for copy in &conflict.parked {
                let found = copy.found_at.as_deref().unwrap_or(&copy.path);
                out.push_str(&format!(
                    "  {:9}  {found}  (parked at {})\n",
                    copy.source, copy.path
                ));
            }
        }
        out.push_str(&format!(
            "  keep one: pu skills resolve {} <current|{}>\n",
            conflict.id,
            if conflict.builtin {
                "purepoint".to_owned()
            } else {
                conflict
                    .parked
                    .iter()
                    .map(|c| c.source.as_str())
                    .collect::<Vec<_>>()
                    .join("|")
            }
        ));
    }
    out
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}
