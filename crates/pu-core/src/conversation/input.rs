//! What a person sends to a chat agent: text, plus images and files it names.
//!
//! The drivers turn a [`UserMessage`] into each agent's own input (Claude
//! content blocks, Codex input items, ACP prompt parts).

use serde::{Deserialize, Serialize};

/// One message from the person.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UserMessage {
    pub text: String,
    /// Images sent with it, sent only when the agent takes them
    /// (`Capabilities::attachments`).
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    /// Files the person named with `@`.
    #[serde(default)]
    pub mentions: Vec<Mention>,
}

/// A file uploaded with a message, already on the daemon's disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Attachment {
    pub path: String,
    /// Its media type, such as `image/png`.
    pub mime: String,
}

/// A file the person named with `@`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Mention {
    pub path: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_message_with_attachments_and_mentions_should_round_trip_through_json() {
        // given
        let message = UserMessage {
            text: "What is in this screenshot?".into(),
            attachments: vec![Attachment {
                path: "/tmp/pu/attachments/shot.png".into(),
                mime: "image/png".into(),
            }],
            mentions: vec![Mention {
                path: "src/main.rs".into(),
            }],
        };

        // when
        let json = serde_json::to_value(&message).unwrap();
        let back: UserMessage = serde_json::from_value(json.clone()).unwrap();

        // then
        assert_eq!(back, message);
        assert_eq!(
            json,
            serde_json::json!({
                "text": "What is in this screenshot?",
                "attachments": [{"path": "/tmp/pu/attachments/shot.png", "mime": "image/png"}],
                "mentions": [{"path": "src/main.rs"}],
            })
        );
    }

    #[test]
    fn given_text_alone_should_read_with_no_attachments_or_mentions() {
        // when
        let message: UserMessage = serde_json::from_str(r#"{"text":"hi"}"#).unwrap();

        // then
        assert_eq!(
            message,
            UserMessage {
                text: "hi".into(),
                ..Default::default()
            }
        );
    }
}
