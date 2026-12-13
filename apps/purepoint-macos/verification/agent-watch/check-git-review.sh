#!/bin/sh
# Runs meaningful Git/state tests in disposable repositories without the app build.
set -eu
repo=$(CDPATH= cd -- "$(dirname -- "$0")/../../../.." && pwd)
output=$(mktemp -d /tmp/purepoint-git-review-check.XXXXXX)
trap 'rm -rf "$output"' EXIT
src="$repo/apps/purepoint-macos/purepoint-macos"
xcrun swiftc -D GIT_REVIEW_HARNESS -swift-version 5 -warnings-as-errors -default-isolation MainActor \
  -enable-upcoming-feature NonisolatedNonsendingByDefault -parse-as-library \
  "$src/Models/DiffModel.swift" "$src/Models/PRModel.swift" "$src/Models/WorkspaceModel.swift" "$src/Models/AgentStatus.swift" "$src/Models/ManifestModel.swift" \
  "$src/Models/ChannelModel.swift" "$src/Services/DaemonProtocol.swift" "$repo/apps/shared/Notifications/PushDevice.swift" "$src/Services/DaemonClient.swift" "$src/Services/DaemonConnection.swift" "$src/Services/FileTreeWatcher.swift" \
  "$src/Services/ProjectHost.swift" "$src/Services/FileIOService.swift" "$src/Services/GitService.swift" "$src/Services/WorktreeWatcher.swift" "$src/State/DiffState.swift" "$src/Utilities/AppPerf.swift" \
  "$src/Models/AgentSignalSnapshot.swift" "$src/Models/AgentSignalPolicy.swift" "$src/Models/AgentSignalRouting.swift" "$src/Models/Workspace.swift" \
  "$src/Models/Conversation.swift" "$src/Models/ProjectKey.swift" "$src/Services/DaemonProtocol+Browser.swift" "$src/Services/DaemonTransport.swift" \
  "$src/Services/UnixSocketTransport.swift" "$src/Views/PaneGrid/PaneSplitNode.swift" "$repo/apps/shared/AgentChat/AgentConversationControls.swift" "$repo/apps/shared/AgentChat/AgentChatReviewModel.swift" \
  "$repo/apps/purepoint-macos/purepoint-macosTests/GitReviewTests.swift" -o "$output/check"
"$output/check"
