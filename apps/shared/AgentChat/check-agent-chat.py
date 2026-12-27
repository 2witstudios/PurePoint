#!/usr/bin/env python3
"""Run the shared agent chat's XCTests without any app or daemon build phases.

The shared chat logic and the conversation model are tested in a temporary Swift package named
`PurePoint` so `@testable import PurePoint` resolves as it does in the app test bundles.
The script also typechecks the views for macOS, for the iPhone target, and with the iPad
target's Swift settings (MainActor default isolation and its upcoming features).
"""
from pathlib import Path
import os
import subprocess
import tempfile

root = Path(__file__).resolve().parent
markdown = root.parent / 'ChatMarkdown'
# What the views draw of a conversation and a role; the iPhone compiles both from the Mac app in place.
conversation = root.parent.parent / 'purepoint-macos/purepoint-macos/Models/Conversation.swift'
roles = root.parent.parent / 'purepoint-macos/purepoint-macos/Models/Roles.swift'
SOURCES = [
    markdown / 'ChatMarkdown.swift',
    markdown / 'ChatMarkdownView.swift',
    root / 'AgentChatTheme.swift',
    root / 'ChatComposerInput.swift',
    root / 'ChatRegexHighlighter.swift',
    root / 'ChatFuzzyMatch.swift',
    root / 'AgentConversationControls.swift',
    root / 'TriggerTypes.swift',
    root / 'AgentChatTriggersModel.swift',
    root / 'AgentChatTriggers.swift',
    root / 'AgentChatComputer.swift',
    root / 'CommitChecksModel.swift',
    root / 'AgentChatApprovalModel.swift',
    root / 'AgentChatHeaderModel.swift',
    root / 'AgentChatComposerModel.swift',
    root / 'AgentChatTranscriptModel.swift',
    root / 'KnownAgent.swift',
    root / 'AgentChatReviewModel.swift',
    conversation, roles,
]
VIEWS = [
    root / 'ChatComposerTextView.swift', root / 'ChatImagePicker.swift', root / 'AgentChatView.swift',
    root / 'AgentChatTranscriptViews.swift', root / 'AgentChatVirtualTranscript.swift',
    root / 'AgentChatApprovalCards.swift', root / 'AgentChatHeaderBar.swift', root / 'AgentChatSessionViews.swift',
    root / 'AgentChatComposerBox.swift', root / 'AgentChatReviewViews.swift',
    root / 'AgentChatTriggersViews.swift', root / 'AgentChatScreen.swift',
]
TESTS = ['AgentChatTests.swift', 'AgentChatControlsTests.swift', 'AgentChatTranscriptTests.swift', 'AgentChatTriggersTests.swift',
         'AgentChatComputerTests.swift']
env = dict(os.environ)
# The tests run from a copy: this is where the shared fixtures are.
env['PU_REPO_ROOT'] = str(root.parents[2])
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
    for source in SOURCES + VIEWS:
        (package / 'Sources/PurePoint' / source.name).write_text(source.read_text())
    for test in TESTS:
        (package / 'Tests/AgentChatTests' / test).write_text((root / test).read_text())
    status = subprocess.call(['swift', 'test', '--package-path', folder], env=env)
    if status:
        raise SystemExit(status)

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
status = subprocess.call([
    'xcrun', '--sdk', 'iphonesimulator', 'swiftc', '-typecheck', '-swift-version', '5',
    '-sdk', sdk, '-target', f'{arch}-apple-ios17.0-simulator', *map(str, SOURCES), *map(str, VIEWS),
], env=env)
if status:
    raise SystemExit(status)
# The iPad target compiles the same files with these settings (purepoint-ipad in the Mac project).
ipad_features = [
    'NonisolatedNonsendingByDefault', 'InferIsolatedConformances', 'InferSendableFromCaptures',
    'GlobalActorIsolatedTypesUsability', 'DisableOutwardActorInference', 'MemberImportVisibility',
]
raise SystemExit(subprocess.call([
    'xcrun', '--sdk', 'iphonesimulator', 'swiftc', '-typecheck', '-swift-version', '5',
    '-sdk', sdk, '-target', f'{arch}-apple-ios26.0-simulator', '-D', 'PUREPOINT_IPAD',
    '-default-isolation', 'MainActor',
    *[arg for feature in ipad_features for arg in ('-enable-upcoming-feature', feature)],
    *map(str, SOURCES), *map(str, VIEWS),
], env=env))
