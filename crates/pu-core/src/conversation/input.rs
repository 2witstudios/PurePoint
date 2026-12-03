//! Input types shared by PurePoint's conversation drivers.

pub(super) use byo_agent_kit::conversation::input::SENDER_CONTEXT_PREFIX;
pub use byo_agent_kit::conversation::input::{
    Attachment, Mention, Sender, SenderSource, UserMessage,
};
