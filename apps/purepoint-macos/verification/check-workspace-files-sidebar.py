#!/usr/bin/env python3
"""Render the real workspace files sidebar in a titled window without any app build phases."""
from pathlib import Path
import os
import subprocess
import tempfile

app = Path(__file__).resolve().parents[1]
source = app / "purepoint-macos"
with tempfile.TemporaryDirectory(prefix="workspace-files-sidebar-checks-") as folder:
    executable = Path(folder) / "checks"
    subprocess.run([
        "xcrun", "swiftc", "-parse-as-library", "-strict-concurrency=complete", "-warnings-as-errors", "-swift-version", "5",
        str(app.parent / "shared/AgentChat/AgentChatTheme.swift"),
        str(source / "Theme/PurePointTheme.swift"),
        str(source / "Theme/Theme.swift"),
        str(source / "Views/ErrorViews.swift"),
        str(source / "Views/TitlebarClearance.swift"),
        str(source / "Views/PresentedControlDefaults.swift"),
        str(source / "Views/WindowChrome.swift"),
        str(source / "Views/Detail/WorkspaceFilesLayout.swift"),
        str(source / "Views/Detail/WorkspaceFilesSidebar.swift"),
        str(source / "State/WorkspaceFilesState.swift"),
        str(source / "Utilities/AppPerf.swift"),
        str(source / "State/LRUCache.swift"),
        str(source / "State/WorkspaceFilesCache.swift"),
        str(source / "State/SidebarVisibility.swift"),
        str(app / "verification/WorkspaceFilesSidebarChecks.swift"),
        "-o", str(executable),
    ], check=True)
    subprocess.run([str(executable)], env=dict(os.environ, CFFIXED_USER_HOME=folder), check=True, timeout=60)
