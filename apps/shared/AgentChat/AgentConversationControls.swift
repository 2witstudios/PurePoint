import Foundation

/// The conversation actions the chat views call (CHAT-2.5). `AgentConversation` (macOS, iPad)
/// and the iPhone's conversation adopt it once CHAT-2.5 lands; until a source does, hosts reach
/// it with `as? AgentConversationControls` and leave the controls that need it undrawn
/// (CONV-005: never emulate).
@MainActor protocol AgentConversationControls: AnyObject {
    func send(text: String, attachments: [String], mentions: [String])
    func setModel(_ model: String)
    func setMode(_ mode: String)
    func sendNow(queuedId: String)
    func unqueue(queuedId: String)
    func compact()
    /// Sends `conversation_retry`: runs the failed turn again (the lost-connection banner).
    func retry()
}
