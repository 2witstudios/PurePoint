#!/bin/sh
set -eu
module_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
task_dir=$(mktemp -d /tmp/pi-mobile-recovery-XXXXXX)
trap 'rm -rf "$task_dir"' EXIT HUP INT TERM
cat "$module_root/PurePoint/ChatModel.swift" "$module_root/verification/RecoveryChecks.swift" > "$task_dir/RecoveryModel.swift"
swiftc -parse-as-library -strict-concurrency=complete -warnings-as-errors \
  "$module_root/PurePoint/ChatDomain.swift" "$module_root/PurePoint/PairingSecret.swift" \
  "$module_root/PurePoint/AgentControlDomain.swift" "$module_root/PurePoint/AgentControlModel.swift" "$module_root/PurePoint/PhoneConversation.swift" "$module_root/../shared/AgentChat/AgentConversationControls.swift" "$module_root/../shared/AgentChat/AgentChatReviewModel.swift" "$module_root/../shared/AgentChat/AgentChatHeaderModel.swift" "$module_root/../shared/AgentChat/AgentChatApprovalModel.swift" "$module_root/../shared/AgentChat/AgentChatComposerModel.swift" "$module_root/../shared/AgentChat/AgentChatTranscriptModel.swift" "$module_root/../shared/AgentChat/ChatComposerInput.swift" "$module_root/../shared/AgentChat/ChatFuzzyMatch.swift" "$module_root/../shared/ChatMarkdown/ChatMarkdown.swift" "$module_root/../purepoint-macos/purepoint-macos/Models/Conversation.swift" \
  "$task_dir/RecoveryModel.swift" -o "$task_dir/checks"
CFFIXED_USER_HOME="$task_dir" "$task_dir/checks"
