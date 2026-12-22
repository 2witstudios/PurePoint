#!/usr/bin/env python3
"""Render the real nested sidebar/grid layout without any app build phases."""
from pathlib import Path
import os
import subprocess
import sys
import tempfile

app = Path(__file__).resolve().parents[1]
source = app / "purepoint-macos"
markdown = app.parent / "shared/ChatMarkdown"
agent_chat = app.parent / "shared/AgentChat"
with tempfile.TemporaryDirectory(prefix="point-guard-sidebar-checks-") as folder:
    executable = Path(folder) / "checks"
    # Compile the production root-safety method against the fixture AppState.
    # Keeping its implementation in the source list prevents an always-safe stub
    # from hiding changes to PointGuardView's project-root guard.
    state_source = (source / "State/AppState.swift").read_text()
    signature = "    func isTooBroadProjectRoot(_ path: String) -> Bool {"
    method_start = state_source.index(signature)
    method, separator, _ = state_source[method_start:].partition("\n    }\n")
    if not separator:
        raise RuntimeError("Cannot locate production AppState root-safety method")
    root_safety = Path(folder) / "AppStateRootSafety.swift"
    root_safety.write_text("import Foundation\nextension AppState {\n" + method + separator + "}\n")
    syntax = Path(folder) / "SyntaxHighlighting.swift"
    syntax.write_text("extension ChatCodeHighlighter { static let treeSitter = regex }\n")
    subprocess.run([
        "xcrun", "swiftc", "-parse-as-library", "-strict-concurrency=complete", "-warnings-as-errors", "-swift-version", "5",
        str(source / "Models/PiChatDomain.swift"),
        str(source / "Models/MeshAddressRule.swift"),
        str(source / "../../shared/AgentControl/BridgeWire.swift"),
        str(source / "Services/PiPairingSecret.swift"),
        str(source / "State/PiChatModel.swift"),
        str(source / "Services/PiAttachmentImport.swift"),
        str(source / "Theme/PurePointTheme.swift"),
        str(source / "Theme/Theme.swift"),
        str(source / "Views/ErrorViews.swift"),
        str(markdown / "ChatMarkdown.swift"),
        str(markdown / "ChatMarkdownView.swift"),
        str(markdown / "ChatBubble.swift"),
        str(source / "Models/Conversation.swift"),
        *[str(file) for file in sorted(agent_chat.glob("*.swift")) if not file.name.endswith("Tests.swift")],
        str(syntax),
        str(source / "Views/Chat/AcpPointGuardChatView.swift"),
        str(source / "Views/Chat/PiPointGuardChatView.swift"),
        str(source / "Views/Chat/PointGuardCourtView.swift"),
        str(source / "Models/PointGuardPlays.swift"),
        str(source / "Views/Chat/PiTranscriptScrollCoordinator.swift"),
        str(source / "Views/Chat/PointGuardView.swift"),
        str(source / "Views/Chat/PointGuardPaneControls.swift"),
        str(source / "Views/Chat/PointGuardConversationLayout.swift"),
        str(source / "Views/TitlebarClearance.swift"),
        str(source / "Views/PaneGrid/DraggableSplit.swift"),
        str(source / "Views/PresentedControlDefaults.swift"),
        str(source / "Views/WindowChrome.swift"),
        str(source / "Views/Detail/WorkspaceFilesLayout.swift"),
        str(source / "Views/Detail/WorkspaceFilesSidebar.swift"),
        str(source / "State/WorkspaceFilesState.swift"),
        str(source / "Utilities/AppPerf.swift"),
        str(source / "State/LRUCache.swift"),
        str(source / "State/WorkspaceFilesCache.swift"),
        str(source / "State/SidebarVisibility.swift"),
        str(app / "verification/PointGuardSidebarChecks.swift"),
        str(app / "verification/WorkspaceFilesHeaderChecks.swift"),
        str(root_safety),
        "-o", str(executable),
    ], check=True)
    subprocess.run([str(executable), *sys.argv[1:]], env=dict(os.environ, CFFIXED_USER_HOME=folder), check=True, timeout=60)
