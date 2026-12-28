//! Saved prompts, agents and swarms are one file each in a scope's folder. An
//! item's name is the one its file holds, whatever the file is called, so
//! listing, finding, saving and deleting all go by the one rule here.

use std::io;
use std::path::{Path, PathBuf};

use crate::validation::validate_name;

pub(crate) trait DefinitionFile: Sized {
    const EXTENSION: &'static str;
    /// The item in a file, or why it holds none.
    fn parse(content: &str, file_name: &str, scope: &str) -> Result<Self, String>;
    fn name(&self) -> &str;
}

fn file_name<T: DefinitionFile>(name: &str) -> String {
    format!("{name}.{}", T::EXTENSION)
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// The folder's items by name. Of two with one name, the one in the file of
/// that name comes first.
fn read<T: DefinitionFile>(dir: &Path, scope: &str) -> Vec<(PathBuf, T)> {
    let mut items: Vec<(PathBuf, T)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == T::EXTENSION))
        .filter_map(|path| {
            let content = std::fs::read_to_string(&path).ok()?;
            match T::parse(&content, &name_of(&path), scope) {
                Ok(item) => Some((path, item)),
                Err(error) => {
                    eprintln!("warning: failed to parse {}: {error}", path.display());
                    None
                }
            }
        })
        .collect();
    items.sort_by_cached_key(|(path, item)| {
        let file = name_of(path);
        let elsewhere = file != file_name::<T>(item.name());
        (item.name().to_owned(), elsewhere, file)
    });
    items
}

/// The item of this name and its file; else the one in the file called that.
fn lookup<T: DefinitionFile>(dir: &Path, name: &str, scope: &str) -> Option<(PathBuf, T)> {
    let mut items = read::<T>(dir, scope);
    let called = file_name::<T>(name);
    let index = items
        .iter()
        .position(|(_, item)| item.name() == name)
        .or_else(|| items.iter().position(|(path, _)| name_of(path) == called))
        .or_else(|| {
            // Where the file system ignores case, that is the same file.
            let same = |path: &Path| name_of(path).to_lowercase() == called.to_lowercase();
            let exists = dir.join(&called).is_file();
            items.iter().position(|(path, _)| exists && same(path))
        })?;
    Some(items.swap_remove(index))
}

pub(crate) fn list<T: DefinitionFile>(dir: &Path, scope: &str) -> Vec<T> {
    read(dir, scope).into_iter().map(|(_, item)| item).collect()
}

pub(crate) fn find<T: DefinitionFile>(dir: &Path, name: &str, scope: &str) -> Option<T> {
    validate_name(name).ok()?;
    lookup(dir, name, scope).map(|(_, item)| item)
}

/// The item of this name that a project uses: its own, else the person's for
/// every project. With a `scope` only the one kept there.
pub(crate) fn find_in<T: DefinitionFile>(
    local: Option<&Path>,
    global: Option<&Path>,
    name: &str,
    scope: Option<&str>,
) -> Option<T> {
    let wanted = |this: &str| scope.is_none_or(|scope| scope == this);
    let own = local.filter(|_| wanted("local"));
    let own = own.and_then(|local| find(local, name, "local"));
    own.or_else(|| {
        let global = global.filter(|_| wanted("global"))?;
        find(global, name, "global")
    })
}

/// Write the item called `name` to the file that holds it, or to a new one. A
/// file that holds another item is left alone.
pub(crate) fn save<T: DefinitionFile>(dir: &Path, name: &str, content: &str) -> io::Result<()> {
    validate_name(name)?;
    std::fs::create_dir_all(dir)?;
    let path = match lookup::<T>(dir, name, "") {
        Some((path, item)) if item.name() == name => path,
        Some((path, item)) => {
            let message = format!("{} holds '{}'", name_of(&path), item.name());
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, message));
        }
        None => dir.join(file_name::<T>(name)),
    };
    crate::private_fs::write_file(&path, content.as_bytes())
}

/// Delete the file that holds `name`. False when there is none.
pub(crate) fn delete<T: DefinitionFile>(dir: &Path, name: &str) -> io::Result<bool> {
    validate_name(name)?;
    // A file that can't be read as an item can still be deleted by its name.
    let path =
        lookup::<T>(dir, name, "").map_or_else(|| dir.join(file_name::<T>(name)), |(path, _)| path);
    if !path.is_file() {
        return Ok(false);
    }
    crate::fs_retry::remove_file(path)?;
    Ok(true)
}
