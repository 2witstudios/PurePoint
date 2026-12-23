//! Replies in batches (protocol 25). A reply that may be large comes as any
//! number of batch lines, each about [`BATCH_BYTES`], then the closing reply
//! it belongs to. The sender builds each batch only once the last one was
//! taken, so what it holds doesn't grow with the reply. A small reply is its
//! closing line alone.
//!
//! [`Batches`] puts them together again: the closing reply comes out whole,
//! as if it had been sent in one line.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::{AgentInventoryEntry, ProjectInventoryEntry, Response, WorktreeInventoryEntry};
use crate::conversation::{Item, Snapshot};
use crate::read::ReadRecord;

/// About how much one batch carries. One item larger than this is a batch of
/// its own.
pub const BATCH_BYTES: usize = 64 * 1024;
/// The bytes one [`Response::DataChunk`] or upload chunk carries: 64 KiB of
/// base64, with no padding, so that chunks join as text.
pub const CHUNK_BYTES: usize = 48 * 1024;

/// Which part of the closing reply a [`Response::DataChunk`] belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum DataPart {
    /// `data_base64` (`fs_read`, `conversation_attachment_read`).
    Data,
    /// `stdout_base64` (`git_exec`).
    Stdout,
    /// `stderr_base64` (`git_exec`).
    Stderr,
}

/// Puts batched replies together.
#[derive(Debug, Default)]
pub struct Batches {
    items: Vec<Item>,
    positions: HashMap<String, usize>,
    data: String,
    stdout: String,
    stderr: String,
    projects: Vec<ProjectInventoryEntry>,
    agents: Vec<AgentInventoryEntry>,
    worktrees: Vec<WorktreeInventoryEntry>,
    records: Vec<ReadRecord>,
}

impl Batches {
    /// Take the next reply: `None` for a batch, which is kept; any other
    /// comes back, with the batches before it filled in.
    pub fn take(&mut self, response: Response) -> Option<Response> {
        match response {
            Response::ConversationItems { start, items, .. } => {
                if start {
                    self.items.clear();
                    self.positions.clear();
                }
                self.upsert(items);
                return None;
            }
            Response::DataChunk { part, data_base64 } => {
                match part {
                    DataPart::Data => &mut self.data,
                    DataPart::Stdout => &mut self.stdout,
                    DataPart::Stderr => &mut self.stderr,
                }
                .push_str(&data_base64);
                return None;
            }
            Response::InventoryRows {
                projects,
                agents,
                worktrees,
            } => {
                self.projects.extend(projects);
                self.agents.extend(agents);
                self.worktrees.extend(worktrees);
                return None;
            }
            Response::ReadRecords { records } => {
                self.records.extend(records);
                return None;
            }
            _ => {}
        }
        let mut done = std::mem::take(self);
        Some(match response {
            Response::Conversation {
                snapshot,
                first_item_id,
            } => Response::Conversation {
                snapshot: done.close(snapshot, first_item_id),
                first_item_id: None,
            },
            Response::ConversationSubscribed {
                snapshot,
                first_item_id,
            } => Response::ConversationSubscribed {
                snapshot: done.close(snapshot, first_item_id),
                first_item_id: None,
            },
            Response::FsReadResult {
                path,
                data_base64,
                size,
                modified_ms,
                truncated,
            } => Response::FsReadResult {
                path,
                data_base64: done.data + &data_base64,
                size,
                modified_ms,
                truncated,
            },
            Response::ConversationAttachmentData { data_base64 } => {
                Response::ConversationAttachmentData {
                    data_base64: done.data + &data_base64,
                }
            }
            Response::GitExecResult {
                exit_code,
                stdout_base64,
                stderr_base64,
                truncated,
            } => Response::GitExecResult {
                exit_code,
                stdout_base64: done.stdout + &stdout_base64,
                stderr_base64: done.stderr + &stderr_base64,
                truncated,
            },
            Response::Inventory(mut report) => {
                done.projects.append(&mut report.projects);
                done.agents.append(&mut report.agents);
                done.worktrees.append(&mut report.worktrees);
                report.projects = done.projects;
                report.agents = done.agents;
                report.worktrees = done.worktrees;
                Response::Inventory(report)
            }
            Response::ReadResult(mut report) => {
                done.records.append(&mut report.page.records);
                report.page.records = done.records;
                Response::ReadResult(report)
            }
            other => other,
        })
    }

    /// Add each item, or replace the earlier copy of it in place.
    fn upsert(&mut self, items: Vec<Item>) {
        for item in items {
            match self.positions.get(&item.id) {
                Some(&at) => self.items[at] = item,
                None => {
                    self.positions.insert(item.id.clone(), self.items.len());
                    self.items.push(item);
                }
            }
        }
    }

    /// The whole snapshot: with `first_item_id`, the batches' items brought
    /// up to date with the closing reply's, from that one on; without, the
    /// closing reply's alone.
    fn close(&mut self, mut snapshot: Box<Snapshot>, first: Option<String>) -> Box<Snapshot> {
        if let Some(first) = first {
            self.upsert(std::mem::take(&mut snapshot.items));
            let start = self.positions.get(&first).copied().unwrap_or(0);
            self.items.drain(..start);
            snapshot.items = std::mem::take(&mut self.items);
        }
        snapshot
    }
}

impl Response {
    /// Whether this is a batch, with more of the same reply after it.
    pub fn is_batch(&self) -> bool {
        matches!(
            self,
            Self::ConversationItems { .. }
                | Self::DataChunk { .. }
                | Self::InventoryRows { .. }
                | Self::ReadRecords { .. }
        )
    }
}

/// How many bytes `value` takes as JSON, without building it.
pub fn json_len(value: &impl Serialize) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    // Writing to a count can't fail; a value that isn't JSON counts as far
    // as it got.
    let _ = serde_json::to_writer(&mut count, value);
    count.0
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn response(value: serde_json::Value) -> Response {
        serde_json::from_value(value).expect("a response")
    }

    fn item(id: &str, text: &str) -> serde_json::Value {
        json!({"id": id, "status": "completed", "type": "assistant_message", "text": text})
    }

    fn closing(items: serde_json::Value, first: Option<&str>) -> Response {
        let snapshot = crate::conversation::Conversation::new(
            "ag-1",
            serde_json::from_value(json!({"driver": "claude"})).expect("a thread"),
            Default::default(),
        )
        .snapshot()
        .clone();
        let mut snapshot = serde_json::to_value(snapshot).unwrap();
        snapshot["items"] = items;
        let mut reply = json!({"type": "conversation", "snapshot": snapshot});
        if let Some(first) = first {
            reply["first_item_id"] = first.into();
        }
        response(reply)
    }

    fn texts(reply: Option<Response>) -> Vec<(String, String)> {
        let Some(Response::Conversation {
            snapshot,
            first_item_id: None,
        }) = reply
        else {
            panic!("not a whole conversation: {reply:?}");
        };
        snapshot
            .items
            .into_iter()
            .map(|item| match item.body {
                crate::conversation::ItemBody::AssistantMessage { text } => (item.id, text),
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    fn items(start: bool, items: serde_json::Value) -> Response {
        response(json!({"type": "conversation_items", "agent_id": "ag-1",
            "start": start, "items": items}))
    }

    #[test]
    fn given_item_batches_should_close_on_the_latest_copies_from_the_first_item_on() {
        let mut batches = Batches::default();
        let stale = items(true, json!([item("z", "stale")]));
        assert!(batches.take(stale).is_none());
        let first = items(true, json!([item("a", "1"), item("b", "1")]));
        assert!(batches.take(first).is_none());
        let second = items(false, json!([item("c", "1"), item("b", "2")]));
        assert!(batches.take(second).is_none());
        let done = batches.take(closing(json!([item("d", "1"), item("c", "2")]), Some("b")));
        let expected = [("b", "2"), ("c", "2"), ("d", "1")];
        assert_eq!(texts(done), expected.map(|(id, t)| (id.into(), t.into())));
        // The next reply starts clean.
        let small = batches.take(closing(json!([item("e", "1")]), None));
        assert_eq!(texts(small), [("e".to_string(), "1".to_string())]);
    }

    #[test]
    fn given_data_chunks_should_join_each_part_as_text() {
        let mut batches = Batches::default();
        for (part, data) in [("stdout", "QUJD"), ("stderr", "WFla"), ("stdout", "REVG")] {
            let chunk = json!({"type": "data_chunk", "part": part, "data_base64": data});
            let chunk = response(chunk);
            assert!(chunk.is_batch());
            assert!(batches.take(chunk).is_none());
        }
        let done = response(json!({"type": "git_exec_result", "exit_code": 0,
            "stdout_base64": "Rw==", "stderr_base64": "", "truncated": false}));
        assert!(!done.is_batch());
        let Some(Response::GitExecResult {
            stdout_base64,
            stderr_base64,
            ..
        }) = batches.take(done)
        else {
            panic!("not a git result");
        };
        assert_eq!(stdout_base64, "QUJDREVGRw==");
        assert_eq!(stderr_base64, "WFla");
    }

    #[test]
    fn given_an_error_after_batches_should_drop_them() {
        let mut batches = Batches::default();
        let chunk = json!({"type": "data_chunk", "part": "data", "data_base64": "QUJD"});
        assert!(batches.take(response(chunk)).is_none());
        let failed = batches.take(Response::error("io_error", "gone"));
        assert!(matches!(failed, Some(Response::Error { .. })));
        let next = response(json!({"type": "conversation_attachment_data", "data_base64": "WA=="}));
        assert!(matches!(batches.take(next),
            Some(Response::ConversationAttachmentData { data_base64 }) if data_base64 == "WA=="));
    }

    #[test]
    fn given_a_value_should_count_its_json() {
        let value = json!({"a": [1, "two\n"], "b": null});
        assert_eq!(json_len(&value), value.to_string().len());
    }
}
