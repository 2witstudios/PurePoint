//! Cutting what is too long for a device, so that one long text never keeps a
//! whole conversation from it.

use std::sync::Mutex;

use pu_core::protocol::json_len;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// What a text that was cut ends with: that it was, and what was how big.
pub(crate) fn note(what: &str, bytes: usize) -> String {
    let kib = bytes.div_ceil(1024);
    let size = match kib {
        ..1024 => format!("{kib} KiB"),
        _ => format!("{} MiB", kib.div_ceil(1024)),
    };
    format!(
        "\n… [cut: {what} is {size}, too large to show here; the agent's machine has all of it]"
    )
}

/// Nothing is cut to less than this, so names and IDs stay whole.
const LEAST: usize = 1024;

/// `whole` with its longest texts, and if that isn't enough its longest
/// lists, cut until its JSON takes `most` bytes. It is copied for that, so
/// one is cut at a time, whoever asks.
pub(crate) fn shortened<T: Serialize + DeserializeOwned>(
    whole: &T,
    most: usize,
) -> serde_json::Result<T> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let note = note("this entry", json_len(whole));
    let mut value = serde_json::to_value(whole)?;
    cut_until(&mut value, most, |value, keep| {
        cut_texts(value, keep, &note)
    });
    cut_until(&mut value, most, cut_lists);
    serde_json::from_value(value)
}

/// `cut` to less and less, until `value` takes `most` bytes.
fn cut_until(value: &mut Value, most: usize, cut: impl Fn(&mut Value, usize)) {
    let mut keep = most / 2;
    while keep >= LEAST && json_len(value) > most {
        cut(value, keep);
        keep /= 2;
    }
}

/// Cut `text` to about `keep` bytes, with `note` at its end.
pub(crate) fn cut_text(text: &mut String, keep: usize, note: &str) {
    if text.len() <= keep + note.len() {
        return;
    }
    let mut end = keep;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str(note);
}

fn cut_texts(value: &mut Value, keep: usize, note: &str) {
    match value {
        Value::String(text) => cut_text(text, keep, note),
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| cut_texts(item, keep, note)),
        Value::Object(fields) => fields
            .values_mut()
            .for_each(|field| cut_texts(field, keep, note)),
        _ => {}
    }
}

/// Keep of each list what fits in `keep` bytes.
fn cut_lists(value: &mut Value, keep: usize) {
    match value {
        Value::Array(items) => {
            let mut left = keep;
            items.retain(|item| {
                let bytes = json_len(item) + 1;
                let fits = bytes <= left;
                left = if fits { left - bytes } else { 0 };
                fits
            });
            items.iter_mut().for_each(|item| cut_lists(item, keep));
        }
        Value::Object(fields) => fields.values_mut().for_each(|field| cut_lists(field, keep)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use pu_core::conversation::{Item, ItemBody, ItemStatus, PlanEntry, PlanStatus};

    use super::*;

    const MOST: usize = 64 * 1024;

    fn item(body: ItemBody) -> Item {
        Item::new("item-1", None, ItemStatus::Completed, body)
    }

    #[test]
    fn given_a_long_text_should_cut_it_and_keep_the_rest() {
        let whole = item(ItemBody::Command {
            command: "cat big".into(),
            output: "é".repeat(MOST),
            exit_code: Some(3),
        });

        let short = shortened(&whole, MOST).unwrap();

        assert!(json_len(&short) <= MOST);
        assert_eq!(short.id, "item-1");
        let ItemBody::Command {
            command,
            output,
            exit_code,
        } = short.body
        else {
            panic!("another kind of item");
        };
        assert_eq!((command.as_str(), exit_code), ("cat big", Some(3)));
        assert!(output.starts_with('é'));
        assert!(output.ends_with(&note("this entry", json_len(&whole))));
        assert!(output.contains("is 129 KiB, too large to show here"));
        assert!(output.len() > MOST / 4, "{}", output.len());
    }

    #[test]
    fn given_a_long_list_of_short_texts_should_keep_its_beginning() {
        let entry = |n: usize| PlanEntry {
            text: format!("step {n}"),
            status: PlanStatus::Pending,
        };
        let whole = item(ItemBody::Plan {
            entries: (0..10_000).map(entry).collect(),
        });

        let short = shortened(&whole, MOST).unwrap();

        assert!(json_len(&short) <= MOST);
        let ItemBody::Plan { entries } = short.body else {
            panic!("another kind of item");
        };
        assert!(entries.len() > 100, "{}", entries.len());
        assert_eq!(entries[0], entry(0));
    }

    #[test]
    fn given_an_item_that_fits_should_leave_it_as_it_is() {
        let whole = item(ItemBody::AssistantMessage {
            text: "a".repeat(MOST / 2),
        });
        assert_eq!(shortened(&whole, MOST).unwrap(), whole);
    }
}
