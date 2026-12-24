//! PurePoint's own skills, installed into `~/.agents/skills` for every harness
//! and updated with the app. A copy PurePoint wrote carries [`MANAGED_MARKER`]
//! with a digest of what it wrote; only such copies are ever replaced.

use std::io;
use std::path::Path;

use sha2::{Digest, Sha256};

use super::{MANAGED_MARKER, SkillHome};

/// One built-in skill: its folder name and files.
pub struct Builtin {
    pub name: &'static str,
    pub files: &'static [(&'static str, &'static str)],
}

/// The built-in skills, in the order the Agents & skills page lists them.
pub const BUILTINS: &[Builtin] = &[
    Builtin {
        name: "pu",
        files: &[
            ("SKILL.md", include_str!("../../assets/skills/pu/SKILL.md")),
            (
                "reference.md",
                include_str!("../../assets/skills/pu/reference.md"),
            ),
        ],
    },
    Builtin {
        name: "pu-orchestrate",
        files: &[(
            "SKILL.md",
            include_str!("../../assets/skills/pu-orchestrate/SKILL.md"),
        )],
    },
    Builtin {
        name: "pu-design",
        files: &[(
            "SKILL.md",
            include_str!("../../assets/skills/pu-design/SKILL.md"),
        )],
    },
];

/// The built-in named `name`.
pub fn builtin(name: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|builtin| builtin.name == name)
}

impl Builtin {
    /// What [`MANAGED_MARKER`] holds for this build's copy.
    pub fn digest(&self) -> String {
        let mut hasher = Sha256::new();
        for (path, content) in self.files {
            hasher.update(path.as_bytes());
            hasher.update([0]);
            hasher.update((content.len() as u64).to_le_bytes());
            hasher.update(content.as_bytes());
        }
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    /// The file named `path` in this skill.
    pub fn file(&self, path: &str) -> Option<&'static str> {
        self.files
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, content)| *content)
    }
}

/// Whether the folder at `dir` is a copy PurePoint manages.
pub fn is_managed(dir: &Path) -> bool {
    !super::tree::is_link(dir) && dir.join(MANAGED_MARKER).is_file()
}

/// What happened to one built-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installed {
    /// Written now (new, or replacing an older managed copy).
    Written,
    /// Already this build's.
    Current,
    /// The person's own skill holds the name: left alone.
    Shadowed,
}

/// Install or update every built-in in `home.agents`, except where the
/// person's own skill holds the name.
pub fn install(home: &SkillHome) -> io::Result<Vec<(&'static str, Installed)>> {
    std::fs::create_dir_all(&home.agents)?;
    let mut report = Vec::new();
    for builtin in BUILTINS {
        report.push((builtin.name, install_one(home, builtin)?));
    }
    Ok(report)
}

fn install_one(home: &SkillHome, builtin: &Builtin) -> io::Result<Installed> {
    let dir = home.agents.join(builtin.name);
    let digest = builtin.digest();
    match dir.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
        Ok(_) if !is_managed(&dir) => return Ok(Installed::Shadowed),
        Ok(_) => {
            let stored = std::fs::read_to_string(dir.join(MANAGED_MARKER)).unwrap_or_default();
            if stored.trim() == digest {
                return Ok(Installed::Current);
            }
        }
    }
    write(home, builtin, &digest)?;
    Ok(Installed::Written)
}

/// Write `builtin` beside its folder, then swap it in: an agent reading the
/// skill sees the old copy or the new one, never half of each.
pub(super) fn write(home: &SkillHome, builtin: &Builtin, digest: &str) -> io::Result<()> {
    let dir = home.agents.join(builtin.name);
    let staging = home.agents.join(format!(
        ".{}.pu-staging-{}",
        builtin.name,
        std::process::id()
    ));
    if staging.symlink_metadata().is_ok() {
        crate::fs_retry::remove_dir_all(&staging)?;
    }
    std::fs::create_dir(&staging)?;
    let result = (|| {
        for (path, content) in builtin.files {
            let file = staging.join(path);
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(file, content)?;
        }
        std::fs::write(staging.join(MANAGED_MARKER), digest)?;
        if dir.symlink_metadata().is_ok() {
            crate::fs_retry::remove_dir_all(&dir)?;
        }
        crate::fs_retry::rename(&staging, &dir)
    })();
    if result.is_err() {
        let _ = crate::fs_retry::remove_dir_all(&staging);
    }
    result
}
