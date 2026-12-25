//! Files an op names: where a screenshot or recording goes, and what is installed.
//!
//! Nothing that exists is ever replaced. Another machine's member reaches only its
//! project's folder, judged by where a path really leads.

use std::path::{Path, PathBuf};

use super::{Asker, SimError, SimResult};

pub fn unwritable(error: std::io::Error) -> SimError {
    SimError::new(
        "SIM_BAD_PATH",
        format!("it cannot be written there: {error}"),
    )
}

fn bad(message: &str) -> SimError {
    SimError::new("SIM_BAD_PATH", message)
}

fn full(path: &str) -> SimResult<&Path> {
    let path = Path::new(path);
    if path.is_absolute() {
        return Ok(path);
    }
    Err(bad("give the full path"))
}

/// `path` with its links followed, if it exists and the asker may reach it. A path outside
/// a peer's project gets one answer, so it does not tell whether anything is there.
fn real(asker: Asker<'_>, path: &Path) -> SimResult<PathBuf> {
    let real = pu_core::canon::canonicalize(path);
    if asker.peer {
        let root = pu_core::canon::canonicalize(Path::new(asker.project));
        let outside = || bad("name a path inside the project's folder, in a folder that exists");
        let (real, root) = (real.map_err(|_| outside())?, root.map_err(|_| outside())?);
        return if real.starts_with(&root) {
            Ok(real)
        } else {
            Err(outside())
        };
    }
    real.map_err(|error| bad(&format!("{}: {error}", path.display())))
}

/// An existing file or folder.
pub fn existing(asker: Asker<'_>, path: &str) -> SimResult<PathBuf> {
    real(asker, full(path)?)
}

/// The place of a file that does not exist yet, in a folder that does.
pub fn new_place(asker: Asker<'_>, path: &str) -> SimResult<PathBuf> {
    let path = full(path)?;
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(bad("name a file"));
    };
    let place = real(asker, parent)?.join(name);
    // A link to nowhere is there too.
    if place.symlink_metadata().is_ok() {
        return Err(exists(&place));
    }
    Ok(place)
}

fn exists(place: &Path) -> SimError {
    SimError::new(
        "SIM_FILE_EXISTS",
        format!("{} exists already; name another file", place.display()),
    )
}

/// A file being made. A tool writes it in a folder of the daemon's, and [`NewFile::keep`]
/// puts it in its place without replacing anything that appeared there meanwhile.
#[derive(Debug)]
pub struct NewFile {
    folder: tempfile::TempDir,
    writing: PathBuf,
    to: PathBuf,
}

impl NewFile {
    pub fn new(run: &Path, to: PathBuf, extension: &str) -> SimResult<Self> {
        std::fs::create_dir_all(run).map_err(unwritable)?;
        let folder = tempfile::Builder::new()
            .prefix("saving-")
            .tempdir_in(run)
            .map_err(unwritable)?;
        let writing = folder.path().join(format!("new.{extension}"));
        Ok(Self {
            folder,
            writing,
            to,
        })
    }

    /// Where the tool writes it. Nothing is there yet.
    pub fn writing(&self) -> &Path {
        &self.writing
    }

    pub fn keep(self) -> SimResult<PathBuf> {
        let Err(error) = place(&self.writing, &self.to) else {
            return Ok(self.to);
        };
        let why = match error.kind() {
            std::io::ErrorKind::AlreadyExists => exists(&self.to),
            _ => unwritable(error),
        };
        Err(self.leave(why))
    }

    /// Why it was not saved, and where what was written stays: a recording cannot be made
    /// again.
    pub fn leave(self, why: SimError) -> SimError {
        if !self.writing.metadata().is_ok_and(|file| file.len() > 0) {
            return why;
        }
        // Not deleted with its folder.
        let _ = self.folder.keep();
        let left = self.writing.display();
        SimError::new(why.code, format!("{}. It was left at {left}", why.message))
    }
}

fn place(from: &Path, to: &Path) -> std::io::Result<()> {
    // Both ways fail when `to` exists, and neither follows a link there.
    match std::fs::hard_link(from, to) {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {}
        done => return done,
    }
    // Another disk, or one without links.
    let mut source = std::fs::File::open(from)?;
    let mut target = std::fs::File::create_new(to)?;
    std::io::copy(&mut source, &mut target).map(|_| ())
}
