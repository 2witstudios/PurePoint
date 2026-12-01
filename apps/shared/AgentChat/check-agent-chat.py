#!/usr/bin/env python3
"""Run the shared agent chat's XCTests without any app or daemon build phases.

The pure parts of apps/shared/AgentChat (composer keys and triggers, the regex highlighter and
the token scale) are copied into a temporary Swift package whose module is named `PurePoint`, so
AgentChatTests.swift's `@testable import PurePoint` resolves exactly as it does in the app test
bundles. The same sources are then typechecked for the iOS simulator, as the iPhone compiles them.
"""
from pathlib import Path
import os
import subprocess
import tempfile

root = Path(__file__).resolve().parent
markdown = root.parent / 'ChatMarkdown'
# The conversation model the item views draw; the iPhone compiles it from the Mac app in place.
conversation = root.parent.parent / 'purepoint-macos/purepoint-macos/Models/Conversation.swift'
SOURCES = [
    markdown / 'ChatMarkdown.swift',
    markdown / 'ChatMarkdownView.swift',
    root / 'AgentChatTheme.swift',
    root / 'ChatComposerInput.swift',
    root / 'ChatRegexHighlighter.swift',
    root / 'ChatFuzzyMatch.swift',
    root / 'AgentConversationControls.swift',
    root / 'AgentChatApprovalModel.swift',
    root / 'AgentChatHeaderModel.swift',
    root / 'AgentChatComposerModel.swift',
    root / 'AgentChatTranscriptModel.swift',
    conversation,
]
TESTS = ['AgentChatTests.swift', 'AgentChatControlsTests.swift', 'AgentChatTranscriptTests.swift']
env = dict(os.environ)
env.setdefault('DEVELOPER_DIR', '/Applications/Xcode.app/Contents/Developer')

with tempfile.TemporaryDirectory(prefix='agent-chat-checks-') as folder:
    package = Path(folder)
    (package / 'Sources/PurePoint').mkdir(parents=True)
    (package / 'Tests/AgentChatTests').mkdir(parents=True)
    (package / 'Package.swift').write_text(
        '// swift-tools-version: 6.0\n'
        'import PackageDescription\n'
        'let package = Package(name: "PurePoint", platforms: [.macOS(.v14)], '
        'targets: [.target(name: "PurePoint"), '
        '.testTarget(name: "AgentChatTests", dependencies: ["PurePoint"])], '
        'swiftLanguageModes: [.v5])\n')
    for source in SOURCES:
        (package / 'Sources/PurePoint' / source.name).write_text(source.read_text())
    for test in TESTS:
        (package / 'Tests/AgentChatTests' / test).write_text((root / test).read_text())
    status = subprocess.call(['swift', 'test', '--package-path', folder], env=env)
    if status:
        raise SystemExit(status)

VIEWS = [
    root / 'ChatComposerTextView.swift', root / 'ChatImagePicker.swift', root / 'AgentChatView.swift',
    root / 'AgentChatTranscriptViews.swift', markdown / 'ChatBubble.swift',
    root / 'AgentChatApprovalCards.swift', root / 'AgentChatHeaderBar.swift', root / 'AgentChatComposerBox.swift',
    root / 'AgentChatScreen.swift',
]
arch = 'arm64' if os.uname().machine == 'arm64' else 'x86_64'
# The views as the Mac compiles them (the NSTextView seam), then as the iPhone and iPad do.
mac_sdk = subprocess.check_output(['xcrun', '--sdk', 'macosx', '--show-sdk-path'], env=env, text=True).strip()
status = subprocess.call([
    'xcrun', '--sdk', 'macosx', 'swiftc', '-typecheck', '-swift-version', '5',
    '-sdk', mac_sdk, '-target', f'{arch}-apple-macos14.0', *map(str, SOURCES), *map(str, VIEWS),
], env=env)
if status:
    raise SystemExit(status)
sdk = subprocess.check_output(['xcrun', '--sdk', 'iphonesimulator', '--show-sdk-path'], env=env, text=True).strip()
raise SystemExit(subprocess.call([
    'xcrun', '--sdk', 'iphonesimulator', 'swiftc', '-typecheck', '-swift-version', '5',
    '-sdk', sdk, '-target', f'{arch}-apple-ios17.0-simulator', *map(str, SOURCES), *map(str, VIEWS),
], env=env))
