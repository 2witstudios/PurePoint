#!/bin/sh
set -eu
module_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
task_dir=$(mktemp -d /tmp/pi-mobile-recovery-XXXXXX)
trap 'rm -rf "$task_dir"' EXIT HUP INT TERM
cat "$module_root/PurePoint/ChatModel.swift" "$module_root/verification/RecoveryChecks.swift" > "$task_dir/RecoveryModel.swift"
swiftc -parse-as-library -strict-concurrency=complete -warnings-as-errors \
  "$module_root/PurePoint/ChatDomain.swift" "$module_root/../shared/AgentControl/BridgeWire.swift" \
  "$module_root/../shared/AgentControl/AgentControlDomain.swift" "$module_root/../purepoint-macos/purepoint-macos/Models/AgentSignalSnapshot.swift" "$module_root/../shared/AgentControl/AgentControlModel.swift" "$module_root/../shared/AgentControl/PhoneConversation.swift" "$module_root/../shared/AgentChat/AgentConversationControls.swift" "$module_root/../shared/AgentChat/AgentChatReviewModel.swift" "$module_root/../purepoint-macos/purepoint-macos/Models/Conversation.swift" \
  "$task_dir/RecoveryModel.swift" -o "$task_dir/checks"
CFFIXED_USER_HOME="$task_dir" "$task_dir/checks"
