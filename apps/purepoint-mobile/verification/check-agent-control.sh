#!/bin/sh
set -eu
module_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
task_dir=$(mktemp -d /tmp/pi-mobile-agent-control-XXXXXX)
trap 'rm -rf "$task_dir"' EXIT HUP INT TERM
swiftc -parse-as-library -strict-concurrency=complete -warnings-as-errors -D PHONE_CONTROL_CHECKS \
  "$module_root/PurePoint/ChatDomain.swift" "$module_root/../shared/AgentControl/BridgeWire.swift" "$module_root/../shared/AgentControl/AgentControlDomain.swift" "$module_root/../purepoint-macos/purepoint-macos/Models/AgentSignalSnapshot.swift" \
  "$module_root/../shared/AgentControl/AgentControlModel.swift" "$module_root/../shared/AgentControl/PhoneConversation.swift" \
  "$module_root/../shared/AgentChat/AgentConversationControls.swift" "$module_root/../shared/AgentChat/AgentChatReviewModel.swift" \
  "$module_root/../purepoint-macos/purepoint-macos/Models/Conversation.swift" \
  "$module_root/PurePointTests/AgentControlScenarios.swift" \
  "$module_root/verification/AgentControlChecks.swift" -o "$task_dir/checks"
"$task_dir/checks"
# Opening a workspace agent must use the same generation-fenced model/detail, and leaving
# the pushed agent screen (Back, Point Guard, lost selection) must close its stream.
python3 - "$module_root" <<'PYCODE'
import pathlib, sys
root = pathlib.Path(sys.argv[1])
agents = (root/'PurePoint/AgentsView.swift').read_text()
chat = (root/'PurePoint/ChatView.swift').read_text()
mesh = (root/'../shared/AgentControl/MeshAgentControl.swift').read_text()
assert 'AgentControlView(model: model, screen: model.screenToken)' in agents
assert 'if let mountedScreen { model.closeScreen(screen: mountedScreen) }' in agents
assert '.onChange(of: model.selected) { _, selected in if selected == nil && visible { dismiss() } }' in agents
# An agent opens on the session of the computer that owns its row (MESH-ONE).
assert 'guard let control = mesh.open(machine, agent),' in chat
assert 'model.open(machine: machine, agent: agent, context: model.contextToken)' in mesh
assert 'mesh.cancelPendingAgentRestore()' in chat
assert '.onReceive(mesh.$selection)' in chat
print('Agent navigation lifecycle wiring checks passed')
PYCODE
