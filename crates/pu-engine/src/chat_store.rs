//! How a chat is kept on disk, and the only code that reads, writes or
//! removes it.
//!
//! A chat is `<agent>.json`, the whole conversation, which names a random ID
//! under `changes`. Beside it `<agent>.changes.ndjson` can hold what changed
//! since: its first line names the whole file's ID, each further line is one
//! save's difference to the one before. A changes file whose ID is not the
//! whole file's is ignored, so writing a new whole file is one atomic step and
//! an old changes file is never applied to it.
//!
//! A small chat stays one file, written whole at every save. A large one is
//! written whole at its first save after opening, and again once its changes
//! would grow past half of it; every other save appends one line.

use std::collections::BTreeMap;
use std::io::{self, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pu_core::conversation::Item;
use serde::{Serialize, ser};
use serde_json::Value;

use super::StoredConversation;

/// Below this a chat is written whole at every save.
const SMALL: usize = 256 * 1024;
/// The changes may grow to half of the whole file, and at least to this.
const MIN_CHANGES: usize = 1024 * 1024;
const ITEMS: &str = "items";

/// The changes file beside the whole file `path`.
pub(crate) fn changes_path(path: &Path) -> PathBuf {
    path.with_extension("changes.ndjson")
}

/// The chat saved at `path`, with what its changes file adds. `None` when there
/// is none; an error of kind [`io::ErrorKind::InvalidData`] when the whole file
/// can't be read.
pub(crate) fn read(path: &Path) -> io::Result<Option<StoredConversation>> {
    let bytes = match std::fs::read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        read => read?,
    };
    let stored = StoredConversation::decode(&bytes).map_err(invalid)?;
    let Some(id) = whole_id(&bytes) else {
        return Ok(Some(stored));
    };
    let changes = match std::fs::read(changes_path(path)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Some(stored)),
        read => read?,
    };
    match replay(stored, &id, &changes, path, false) {
        Ok(stored) => Ok(Some(stored)),
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "a chat's changes can't be applied: reading them one by one");
            let stored = StoredConversation::decode(&bytes).map_err(invalid)?;
            replay(stored, &id, &changes, path, true)
                .map(Some)
                .map_err(invalid)
        }
    }
}

/// Write `stored` as one whole file, leaving no changes file. For whoever
/// changes a chat no session has open.
pub(crate) fn write_whole(path: &Path, stored: &StoredConversation) -> io::Result<()> {
    let id = pu_core::id::session_id();
    write_whole_file(path, stored, &id)?;
    remove_changes(path)
}

/// Remove the chat at `path`: both files. Nothing there is no error.
pub(crate) fn remove(path: &Path) -> io::Result<()> {
    let whole = absent_ok(pu_core::fs_retry::remove_file(path));
    let changes = remove_changes(path);
    whole.and(changes)
}

fn remove_changes(path: &Path) -> io::Result<()> {
    absent_ok(pu_core::fs_retry::remove_file(changes_path(path)))
}

fn absent_ok(done: io::Result<()>) -> io::Result<()> {
    match done {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

fn invalid(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

/// The ID the whole file names its changes under, if it names one.
fn whole_id(bytes: &[u8]) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Whole {
        changes: Option<String>,
    }
    serde_json::from_slice::<Whole>(bytes).ok()?.changes
}

fn write_whole_file(path: &Path, stored: &StoredConversation, id: &str) -> io::Result<usize> {
    #[derive(Serialize)]
    struct Whole<'a> {
        #[serde(flatten)]
        stored: &'a StoredConversation,
        changes: &'a str,
    }
    let bytes = serde_json::to_vec(&Whole {
        stored,
        changes: id,
    })?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    pu_core::private_fs::write_private_file(path, &bytes)?;
    Ok(bytes.len())
}

/// Every top-level field of a chat but `items`, as JSON.
type Rest = BTreeMap<String, Value>;

/// The first line of a changes file.
#[derive(Serialize, serde::Deserialize)]
struct Header {
    changes: String,
}

/// One save's difference to the one before.
#[derive(serde::Deserialize)]
struct Line {
    /// How many items there are now.
    len: usize,
    /// The items that differ, by index, in increasing order.
    #[serde(default)]
    items: Vec<(usize, Item)>,
    /// The other fields that changed, with their new values.
    #[serde(default)]
    set: Rest,
    /// The other fields that are gone.
    #[serde(default)]
    unset: Vec<String>,
}

#[derive(Serialize)]
struct LineOut<'a> {
    len: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    items: Vec<(usize, &'a Item)>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    set: BTreeMap<&'a str, &'a Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unset: Vec<&'a str>,
}

/// `stored` with every line of `changes` that names `id`. Reading ends at the
/// first line that isn't complete, or can't be read or applied. With
/// `check_each`, the chat is checked after every line; without, an error
/// means a line set a field to what it can't be, and `stored` is gone.
fn replay(
    mut stored: StoredConversation,
    id: &str,
    changes: &[u8],
    path: &Path,
    check_each: bool,
) -> serde_json::Result<StoredConversation> {
    let mut lines = changes.split_inclusive(|byte| *byte == b'\n');
    let named = lines
        .next()
        .filter(|line| line.ends_with(b"\n"))
        .and_then(|line| serde_json::from_slice::<Header>(line).ok());
    if named.is_none_or(|header| header.changes != id) {
        // Left by an earlier whole file, or written elsewhere.
        return Ok(stored);
    }
    let mut rest = rest_of(&stored)?;
    let mut items = std::mem::take(&mut stored.snapshot.items);
    for (number, line) in lines.enumerate() {
        // A line is written with its end in one write: without it, the write
        // was cut off.
        if !line.ends_with(b"\n") {
            break;
        }
        let applied = serde_json::from_slice::<Line>(line)
            .map_err(|error| error.to_string())
            .and_then(|line| step(&mut items, &mut rest, line, check_each));
        if let Err(error) = applied {
            tracing::warn!(path = %path.display(), line = number + 2, %error, "a chat's changes end early: the rest are not read");
            break;
        }
    }
    rebuild(&rest, &mut items)
}

/// Apply one line to `items` and `rest`, or change neither. With `check`, only
/// if the chat they make can be read.
fn step(items: &mut Vec<Item>, rest: &mut Rest, line: Line, check: bool) -> Result<(), String> {
    let mut first_new = items.len();
    let mut previous = None;
    for (index, _) in &line.items {
        if *index >= line.len || previous.is_some_and(|previous| previous >= *index) {
            return Err(format!("item {index} is out of order or past the end"));
        }
        previous = Some(*index);
        if *index == first_new {
            first_new += 1;
        }
    }
    if first_new < line.len {
        return Err(format!("item {first_new} is missing"));
    }
    if line.set.contains_key(ITEMS) || line.unset.iter().any(|key| key == ITEMS) {
        return Err("items can't be set as a field".into());
    }
    let mut next = if check {
        rest.clone()
    } else {
        std::mem::take(rest)
    };
    for key in &line.unset {
        next.remove(key);
    }
    next.extend(line.set);
    if check {
        rebuild(&next, &mut Vec::new()).map_err(|error| error.to_string())?;
    }
    *rest = next;
    items.truncate(line.len);
    for (index, item) in line.items {
        if index < items.len() {
            items[index] = item;
        } else {
            items.push(item);
        }
    }
    Ok(())
}

/// The chat `rest` and `items` make, taking the items.
fn rebuild(rest: &Rest, items: &mut Vec<Item>) -> serde_json::Result<StoredConversation> {
    let mut fields: serde_json::Map<String, Value> = rest
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    fields.insert(ITEMS.into(), Value::Array(Vec::new()));
    let mut stored: StoredConversation = serde_json::from_value(Value::Object(fields))?;
    stored.snapshot.items = std::mem::take(items);
    Ok(stored)
}

/// What a writer knows is on disk.
struct Base {
    /// The whole file's ID.
    id: String,
    /// The whole file's length.
    whole_len: usize,
    /// The changes file's length; 0 when it isn't there yet.
    changes_len: u64,
    /// The chat as last saved.
    last: Arc<StoredConversation>,
    rest: Rest,
}

/// How a save went to disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Written {
    Whole(usize),
    Line(usize),
    Nothing,
}

impl Written {
    #[cfg(test)]
    pub(crate) fn bytes(self) -> usize {
        match self {
            Self::Whole(bytes) | Self::Line(bytes) => bytes,
            Self::Nothing => 0,
        }
    }
}

/// Saves one chat. Only one may write a chat's files at a time.
pub(crate) struct Writer {
    path: PathBuf,
    changes: PathBuf,
    /// `None` until the first save, and after a failure that leaves the
    /// changes file unknown: the next save writes the whole file.
    base: Option<Base>,
    #[cfg(test)]
    pub(crate) fault: Option<Fault>,
}

/// Makes the next append fail, for tests.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fault {
    /// Write half the line, then fail.
    TearAppend,
    /// Fail the write and the cut back too.
    TearAndKeep,
}

impl Writer {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            changes: changes_path(&path),
            path,
            base: None,
            #[cfg(test)]
            fault: None,
        }
    }

    /// Save `stored`. Saved only once this returns Ok.
    pub(crate) fn save(&mut self, stored: &Arc<StoredConversation>) -> io::Result<Written> {
        let rest = rest_of(stored)?;
        if let Some(base) = self.base.as_ref().filter(|base| base.whole_len >= SMALL)
            && let Some(line) = Self::line(base, stored, &rest)?
        {
            let limit = (base.whole_len / 2).max(MIN_CHANGES) as u64;
            if line.is_empty() {
                let base = self.base.as_mut().expect("base");
                base.last = stored.clone();
                base.rest = rest;
                return Ok(Written::Nothing);
            }
            if base.changes_len + line.len() as u64 <= limit {
                let written = self.append(&line);
                if written.is_ok() {
                    let base = self.base.as_mut().expect("base");
                    base.last = stored.clone();
                    base.rest = rest;
                }
                return written;
            }
        }
        self.whole(stored, rest)
    }

    fn whole(&mut self, stored: &Arc<StoredConversation>, rest: Rest) -> io::Result<Written> {
        let id = pu_core::id::session_id();
        let whole_len = write_whole_file(&self.path, stored, &id)?;
        // No longer read: it names the old whole file.
        if let Err(error) = remove_changes(&self.path) {
            tracing::debug!(path = %self.changes.display(), %error, "could not remove old chat changes");
        }
        self.base = Some(Base {
            id,
            whole_len,
            changes_len: 0,
            last: stored.clone(),
            rest,
        });
        Ok(Written::Whole(whole_len))
    }

    /// The line that takes `base` to `stored`, with its end; empty when
    /// nothing changed.
    fn line(base: &Base, stored: &StoredConversation, rest: &Rest) -> io::Result<Option<Vec<u8>>> {
        let before = &base.last.snapshot.items;
        let items: Vec<_> = stored
            .snapshot
            .items
            .iter()
            .enumerate()
            .filter(|(index, item)| before.get(*index) != Some(*item))
            .collect();
        let set: BTreeMap<_, _> = rest
            .iter()
            .filter(|(key, value)| base.rest.get(*key) != Some(*value))
            .map(|(key, value)| (key.as_str(), value))
            .collect();
        let unset: Vec<_> = base
            .rest
            .keys()
            .filter(|key| !rest.contains_key(*key))
            .map(String::as_str)
            .collect();
        let len = stored.snapshot.items.len();
        if len == before.len() && items.is_empty() && set.is_empty() && unset.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let mut line = serde_json::to_vec(&LineOut {
            len,
            items,
            set,
            unset,
        })?;
        line.push(b'\n');
        Ok(Some(line))
    }

    fn append(&mut self, line: &[u8]) -> io::Result<Written> {
        let base = self.base.as_mut().expect("a base to append to");
        if base.changes_len == 0 {
            // A new changes file: whole, and in the folder, before it counts.
            let mut content = serde_json::to_vec(&Header {
                changes: base.id.clone(),
            })?;
            content.push(b'\n');
            content.extend_from_slice(line);
            pu_core::private_fs::write_private_file(&self.changes, &content)?;
            base.changes_len = content.len() as u64;
            return Ok(Written::Line(content.len()));
        }
        let known = base.changes_len;
        let mut file = match open_append(&self.changes, known) {
            Ok(file) => file,
            Err(error) => {
                self.base = None;
                return Err(error);
            }
        };
        #[cfg(test)]
        let fault = self.fault.take();
        let written = (|| {
            #[cfg(test)]
            if fault.is_some() {
                file.write_all(&line[..line.len() / 2])?;
                return Err(io::Error::other("the disk is full"));
            }
            file.write_all(line)?;
            file.sync_data()
        })();
        match written {
            Ok(()) => {
                base.changes_len += line.len() as u64;
                Ok(Written::Line(line.len()))
            }
            Err(error) => {
                #[cfg(test)]
                let cut = if fault == Some(Fault::TearAndKeep) {
                    Err(io::Error::other("can't cut back"))
                } else {
                    file.set_len(known).and_then(|()| file.sync_data())
                };
                #[cfg(not(test))]
                let cut = file.set_len(known).and_then(|()| file.sync_data());
                if let Err(cut) = cut {
                    tracing::warn!(path = %self.changes.display(), error = %cut, "could not cut a chat's changes back: writing it whole next");
                    self.base = None;
                }
                Err(error)
            }
        }
    }
}

/// The changes file, open at its end, if it is as long as the writer left it.
fn open_append(path: &Path, known: u64) -> io::Result<std::fs::File> {
    let mut file = pu_core::private_fs::open_private_file(path)?;
    pu_core::private_fs::check_private_file(&file, path)?;
    let len = file.metadata()?.len();
    if len != known {
        return Err(io::Error::other(format!(
            "{} is {len} bytes, not {known}",
            path.display()
        )));
    }
    file.seek(io::SeekFrom::End(0))?;
    Ok(file)
}

/// Every top-level field of `stored` but `items`. Found by serializing it, so
/// a field added later is compared too.
fn rest_of(stored: &StoredConversation) -> serde_json::Result<Rest> {
    stored.serialize(Fields)
}

/// Serializes a map or struct into its fields as JSON, leaving out `items`.
struct Fields;

#[derive(Default)]
struct Collect {
    rest: Rest,
    key: Option<String>,
}

fn not_a_map() -> serde_json::Error {
    ser::Error::custom("a chat is saved as a map")
}

macro_rules! refuse {
    ($($name:ident($($arg:ty),*);)*) => {
        $(fn $name(self, $(_: $arg),*) -> serde_json::Result<Rest> { Err(not_a_map()) })*
    };
}

impl ser::Serializer for Fields {
    type Ok = Rest;
    type Error = serde_json::Error;
    type SerializeSeq = ser::Impossible<Rest, serde_json::Error>;
    type SerializeTuple = ser::Impossible<Rest, serde_json::Error>;
    type SerializeTupleStruct = ser::Impossible<Rest, serde_json::Error>;
    type SerializeTupleVariant = ser::Impossible<Rest, serde_json::Error>;
    type SerializeMap = Collect;
    type SerializeStruct = Collect;
    type SerializeStructVariant = ser::Impossible<Rest, serde_json::Error>;

    refuse! {
        serialize_bool(bool);
        serialize_i8(i8);
        serialize_i16(i16);
        serialize_i32(i32);
        serialize_i64(i64);
        serialize_u8(u8);
        serialize_u16(u16);
        serialize_u32(u32);
        serialize_u64(u64);
        serialize_f32(f32);
        serialize_f64(f64);
        serialize_char(char);
        serialize_str(&str);
        serialize_bytes(&[u8]);
        serialize_none();
        serialize_unit();
        serialize_unit_struct(&'static str);
        serialize_unit_variant(&'static str, u32, &'static str);
    }

    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> serde_json::Result<Rest> {
        value.serialize(self)
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        value: &T,
    ) -> serde_json::Result<Rest> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: &T,
    ) -> serde_json::Result<Rest> {
        Err(not_a_map())
    }
    fn serialize_seq(self, _: Option<usize>) -> serde_json::Result<Self::SerializeSeq> {
        Err(not_a_map())
    }
    fn serialize_tuple(self, _: usize) -> serde_json::Result<Self::SerializeTuple> {
        Err(not_a_map())
    }
    fn serialize_tuple_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> serde_json::Result<Self::SerializeTupleStruct> {
        Err(not_a_map())
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> serde_json::Result<Self::SerializeTupleVariant> {
        Err(not_a_map())
    }
    fn serialize_map(self, _: Option<usize>) -> serde_json::Result<Collect> {
        Ok(Collect::default())
    }
    fn serialize_struct(self, _: &'static str, _: usize) -> serde_json::Result<Collect> {
        Ok(Collect::default())
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> serde_json::Result<Self::SerializeStructVariant> {
        Err(not_a_map())
    }
}

impl Collect {
    fn field<T: ?Sized + Serialize>(&mut self, key: String, value: &T) -> serde_json::Result<()> {
        if key != ITEMS {
            self.rest.insert(key, serde_json::to_value(value)?);
        }
        Ok(())
    }
}

impl ser::SerializeMap for Collect {
    type Ok = Rest;
    type Error = serde_json::Error;

    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> serde_json::Result<()> {
        let Value::String(key) = serde_json::to_value(key)? else {
            return Err(ser::Error::custom("a chat's fields are named"));
        };
        self.key = Some(key);
        Ok(())
    }
    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> serde_json::Result<()> {
        let key = self
            .key
            .take()
            .ok_or_else(|| ser::Error::custom("a value without its key"))?;
        self.field(key, value)
    }
    fn end(self) -> serde_json::Result<Rest> {
        Ok(self.rest)
    }
}

impl ser::SerializeStruct for Collect {
    type Ok = Rest;
    type Error = serde_json::Error;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> serde_json::Result<()> {
        self.field(key.to_owned(), value)
    }
    fn end(self) -> serde_json::Result<Rest> {
        Ok(self.rest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pu_core::conversation::{Capabilities, Conversation, DriverKind, Thread};

    fn item(id: usize, bytes: usize) -> Item {
        let text = format!("{id}:{}", "x".repeat(bytes));
        super::super::notice(format!("item-{id}"), text)
    }

    /// A chat of `count` items of about `bytes` each.
    fn chat(count: usize, bytes: usize) -> StoredConversation {
        let conversation = Conversation::new(
            "ag-store",
            Thread {
                agent_version: Default::default(),
                driver: DriverKind::Claude,
                native_session_id: None,
                model: None,
            },
            Capabilities::default(),
        );
        let mut stored: StoredConversation = conversation.snapshot().clone().into();
        stored.snapshot.items = (0..count).map(|id| item(id, bytes)).collect();
        stored
    }

    fn json(stored: &StoredConversation) -> Value {
        serde_json::to_value(stored).unwrap()
    }

    fn copy(stored: &StoredConversation) -> StoredConversation {
        serde_json::from_value(json(stored)).unwrap()
    }

    fn reread(path: &Path) -> Value {
        json(&read(path).unwrap().expect("a saved chat"))
    }

    /// Change `stored` as a turn does: a new item, the last one finished, a
    /// newer revision.
    fn turn(stored: &mut StoredConversation, n: usize) {
        let items = &mut stored.snapshot.items;
        if let Some(last) = items.last_mut() {
            last.ended_at_ms = Some(n as i64);
        }
        items.push(item(10_000 + n, 200));
        stored.snapshot.revision += 1;
    }

    fn save(writer: &mut Writer, stored: &StoredConversation) -> Written {
        writer.save(&Arc::new(copy(stored))).unwrap()
    }

    #[test]
    fn given_many_saves_of_a_large_chat_should_read_back_exactly_what_was_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ag.json");
        let mut stored = chat(400, 1000);
        let mut writer = Writer::new(path.clone());
        assert!(matches!(save(&mut writer, &stored), Written::Whole(_)));

        for n in 0..50 {
            turn(&mut stored, n);
            stored.host_state.insert(format!("key-{}", n % 3), n.into());
            if n == 20 {
                stored.snapshot.session.title = Some("named".into());
            }
            if n == 30 {
                stored.host_state.clear();
            }
            assert!(
                matches!(save(&mut writer, &stored), Written::Line(_)),
                "save {n}"
            );
        }

        assert!(changes_path(&path).exists());
        assert_eq!(reread(&path), json(&stored));
    }

    #[test]
    fn given_random_changes_should_read_back_what_is_in_memory_after_every_save() {
        // A small generator, so a failure repeats with its seed.
        struct Random(u64);
        impl Random {
            fn below(&mut self, n: usize) -> usize {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                (self.0 % n.max(1) as u64) as usize
            }
        }
        for seed in [1u64, 7, 42] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("ag.json");
            let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut stored = chat(300, 1000);
            let mut writer = Writer::new(path.clone());
            let (mut lines, mut wholes) = (0, 0);
            for n in 0..150 {
                for _ in 0..=random.below(3) {
                    let items = &mut stored.snapshot.items;
                    let at = random.below(items.len());
                    match random.below(10) {
                        0..=3 => items.push(item(20_000 + n, random.below(3000))),
                        4..=5 if !items.is_empty() => {
                            items[at].ended_at_ms = Some(n as i64);
                        }
                        6 if items.len() > 1 => {
                            items.remove(at);
                        }
                        7 => items.insert(at, item(30_000 + n, 50)),
                        8 => {
                            let key = format!("k{}", random.below(4));
                            if random.below(2) == 0 {
                                stored.host_state.remove(&key);
                            } else {
                                stored.host_state.insert(key, n.into());
                            }
                        }
                        _ => {
                            stored.explicit_selection = !stored.explicit_selection;
                            stored.snapshot.session.title =
                                (random.below(2) == 0).then(|| format!("t{n}"));
                        }
                    }
                }
                stored.snapshot.revision += 1;
                match save(&mut writer, &stored) {
                    Written::Line(_) => lines += 1,
                    Written::Whole(_) => wholes += 1,
                    Written::Nothing => {}
                }
                assert_eq!(reread(&path), json(&stored), "seed {seed}, save {n}");
            }
            assert!(
                lines > 50 && wholes > 1,
                "seed {seed}: {lines} lines, {wholes} whole"
            );
        }
    }

    #[test]
    fn given_a_torn_last_line_should_read_up_to_the_line_before() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ag.json");
        let mut stored = chat(400, 1000);
        let mut writer = Writer::new(path.clone());
        save(&mut writer, &stored);
        turn(&mut stored, 1);
        save(&mut writer, &stored);
        let before = json(&stored);
        turn(&mut stored, 2);
        save(&mut writer, &stored);

        // A crash in the middle of the last write.
        let changes = changes_path(&path);
        let bytes = std::fs::read(&changes).unwrap();
        let cut = bytes.len() - 40;
        std::fs::write(&changes, &bytes[..cut]).unwrap();

        assert_eq!(reread(&path), before);
    }

    #[test]
    fn given_a_line_that_cannot_be_read_should_stop_reading_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ag.json");
        let mut stored = chat(400, 1000);
        let mut writer = Writer::new(path.clone());
        save(&mut writer, &stored);
        turn(&mut stored, 1);
        save(&mut writer, &stored);
        let before = json(&stored);
        let changes = changes_path(&path);
        let bytes = std::fs::read(&changes).unwrap();
        // One that names a missing item, one that sets a field to what it
        // can't be, one that isn't JSON: each ends the reading.
        for bad in [
            &b"{\"len\":999}\n"[..],
            b"{\"len\":401,\"set\":{\"revision\":\"many\"}}\n",
            b"not json\n",
        ] {
            let mut damaged = bytes.clone();
            damaged.extend_from_slice(bad);
            damaged.extend_from_slice(b"{\"len\":0}\n");
            std::fs::write(&changes, &damaged).unwrap();
            assert_eq!(reread(&path), before, "{}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn given_changes_of_another_whole_file_should_ignore_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ag.json");
        let mut stored = chat(400, 1000);
        let mut writer = Writer::new(path.clone());
        save(&mut writer, &stored);
        turn(&mut stored, 1);
        save(&mut writer, &stored);
        let old_changes = std::fs::read(changes_path(&path)).unwrap();

        // A new whole file, as the next daemon's first save writes.
        let mut next = Writer::new(path.clone());
        turn(&mut stored, 2);
        assert!(matches!(save(&mut next, &stored), Written::Whole(_)));
        // The crash before its changes file existed left the old one.
        std::fs::write(changes_path(&path), &old_changes).unwrap();

        assert_eq!(reread(&path), json(&stored));
        // And its own changes replace the old ones.
        turn(&mut stored, 3);
        assert!(matches!(
            save(&mut next, &stored),
            Written::Whole(_) | Written::Line(_)
        ));
        assert_eq!(reread(&path), json(&stored));
    }

    #[test]
    fn given_a_changes_file_without_a_whole_file_should_read_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ag.json");
        std::fs::write(changes_path(&path), b"{\"changes\":\"x\"}\n{\"len\":0}\n").unwrap();
        assert!(read(&path).unwrap().is_none());
    }

    #[test]
    fn given_a_failed_append_should_cut_it_back_and_save_the_same_state_next() {
        for fault in [Fault::TearAppend, Fault::TearAndKeep] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("ag.json");
            let mut stored = chat(400, 1000);
            let mut writer = Writer::new(path.clone());
            save(&mut writer, &stored);
            turn(&mut stored, 1);
            save(&mut writer, &stored);
            let saved = json(&stored);
            let length = std::fs::metadata(changes_path(&path)).unwrap().len();

            turn(&mut stored, 2);
            writer.fault = Some(fault);
            let failed = writer.save(&Arc::new(copy(&stored)));
            assert!(failed.is_err(), "{fault:?}");
            let after = std::fs::metadata(changes_path(&path)).unwrap().len();
            if fault == Fault::TearAppend {
                assert_eq!(after, length, "cut back to its known length");
            } else {
                assert!(after > length, "the torn line stays");
            }
            assert_eq!(reread(&path), saved, "{fault:?}: what was saved before");

            // Tried again, with nothing changed since.
            let retried = save(&mut writer, &stored);
            match fault {
                Fault::TearAppend => assert!(matches!(retried, Written::Line(_))),
                Fault::TearAndKeep => assert!(matches!(retried, Written::Whole(_))),
            }
            assert_eq!(reread(&path), json(&stored), "{fault:?}");
        }
    }

    #[test]
    fn given_a_changes_file_someone_else_changed_should_write_whole_next() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ag.json");
        let mut stored = chat(400, 1000);
        let mut writer = Writer::new(path.clone());
        save(&mut writer, &stored);
        turn(&mut stored, 1);
        save(&mut writer, &stored);
        std::fs::remove_file(changes_path(&path)).unwrap();
        std::fs::write(changes_path(&path), b"{\"changes\":\"else\"}\n").unwrap();

        turn(&mut stored, 2);
        assert!(writer.save(&Arc::new(copy(&stored))).is_err());
        assert!(matches!(save(&mut writer, &stored), Written::Whole(_)));
        assert_eq!(reread(&path), json(&stored));
    }

    #[test]
    fn given_a_small_chat_should_keep_it_one_whole_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ag.json");
        let mut stored = chat(20, 500);
        let mut writer = Writer::new(path.clone());
        for n in 0..30 {
            turn(&mut stored, n);
            assert!(matches!(save(&mut writer, &stored), Written::Whole(_)));
        }
        assert!(!changes_path(&path).exists());
        assert_eq!(reread(&path), json(&stored));
        // And as plain a file as before: what any reader of the chat reads.
        let plain = StoredConversation::decode(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(json(&plain), json(&stored));
    }

    #[test]
    fn given_changes_past_half_the_whole_file_should_write_it_whole_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ag.json");
        // About 1.2 MB: its changes may reach 1 MB.
        let mut stored = chat(1200, 1000);
        let mut writer = Writer::new(path.clone());
        save(&mut writer, &stored);
        let mut kinds = Vec::new();
        for n in 0..40 {
            stored.snapshot.items.push(item(50_000 + n, 50_000));
            stored.snapshot.revision += 1;
            kinds.push(save(&mut writer, &stored));
        }
        let whole = kinds
            .iter()
            .filter(|k| matches!(k, Written::Whole(_)))
            .count();
        assert!(whole >= 1, "{kinds:?}");
        let whole_len = std::fs::metadata(&path).unwrap().len();
        let changes = std::fs::metadata(changes_path(&path)).map_or(0, |m| m.len());
        assert!(
            changes <= (whole_len / 2).max(MIN_CHANGES as u64),
            "{changes} of {whole_len}"
        );
        assert_eq!(reread(&path), json(&stored));
    }

    #[test]
    fn given_a_removed_chat_should_leave_neither_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ag.json");
        let mut stored = chat(400, 1000);
        let mut writer = Writer::new(path.clone());
        save(&mut writer, &stored);
        turn(&mut stored, 1);
        save(&mut writer, &stored);
        remove(&path).unwrap();
        assert!(!path.exists() && !changes_path(&path).exists());
        remove(&path).unwrap();
    }

    #[test]
    fn given_a_whole_write_for_a_chat_nobody_has_open_should_leave_no_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ag.json");
        let mut stored = chat(400, 1000);
        let mut writer = Writer::new(path.clone());
        save(&mut writer, &stored);
        turn(&mut stored, 1);
        save(&mut writer, &stored);
        let mut read_back = read(&path).unwrap().unwrap();
        read_back.snapshot.revision += 1;
        write_whole(&path, &read_back).unwrap();
        assert!(!changes_path(&path).exists());
        assert_eq!(reread(&path), json(&read_back));
    }

    /// The numbers in the pull request: a 20 MB chat, saved 100 times with a
    /// small change each time. Run with `--nocapture` to print them.
    #[test]
    fn given_a_large_chat_and_small_saves_should_write_a_fraction_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ag.json");
        let mut stored = chat(20_000, 1000);
        let whole = serde_json::to_vec(&stored).unwrap().len();
        assert!(whole > 20_000_000, "{whole}");
        let mut writer = Writer::new(path.clone());
        let first = save(&mut writer, &stored).bytes();
        let mut took = std::time::Duration::ZERO;
        let mut after = 0;
        for n in 0..100 {
            turn(&mut stored, n);
            let next = Arc::new(copy(&stored));
            let started = std::time::Instant::now();
            after += writer.save(&next).unwrap().bytes();
            took += started.elapsed();
        }
        let before = 100 * whole;
        // What `StoredConversation::capture` costs at every change.
        let clone = std::time::Instant::now();
        let cloned = stored.snapshot.clone();
        let _ = std::hint::black_box(cloned);
        println!(
            "a {whole}-byte chat: 100 saves wrote {before} bytes before, {after} now (plus {first} for the first save after opening); {took:?} in the 100 saves; one clone of the snapshot {:?}",
            clone.elapsed()
        );
        assert!(after * 100 < before, "{after} of {before}");
        assert_eq!(reread(&path), json(&stored));
    }

    #[test]
    fn given_every_field_but_items_should_compare_each_of_them() {
        let mut stored = chat(3, 10);
        stored.host_state.insert("k".into(), 1.into());
        let rest = rest_of(&stored).unwrap();
        let mut all = serde_json::to_value(&stored).unwrap();
        let all = all.as_object_mut().unwrap();
        all.remove(ITEMS);
        let all: Rest = all.clone().into_iter().collect();
        assert_eq!(rest, all);
    }
}
