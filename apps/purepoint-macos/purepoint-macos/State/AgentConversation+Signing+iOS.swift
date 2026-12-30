#if os(iOS)
extension AgentConversation: SignedAnswerChat {
    var agentID: String { agentId }
}
#endif
