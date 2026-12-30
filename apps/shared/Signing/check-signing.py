#!/usr/bin/env python3
"""Run the XCTests of the answers a phone signs, without any app or daemon build phases.

As `check-agent-chat.py` does: a temporary Swift package named `PurePoint`, from the sources that
`check-agent-control.sh` compiles and the ones here.
"""
from pathlib import Path
import os
import subprocess
import tempfile

here = Path(__file__).resolve().parent
apps = here.parents[1]
listed = (apps / 'shared/AgentControl/check-sources.txt').read_text().splitlines()
sources = [apps / line for line in listed if line and not line.startswith('#')]
sources += [here / name for name in ('SignedQuestion.swift', 'SigningKeys.swift', 'PhoneConnecting.swift', 'SignedAnswering.swift')]
env = dict(os.environ)
# The tests run from a copy: this is where the shared fixtures are.
env['PU_REPO_ROOT'] = str(apps.parent)
env.setdefault('DEVELOPER_DIR', '/Applications/Xcode.app/Contents/Developer')

with tempfile.TemporaryDirectory(prefix='signing-checks-') as folder:
    package = Path(folder)
    (package / 'Sources/PurePoint').mkdir(parents=True)
    (package / 'Tests/SigningTests').mkdir(parents=True)
    (package / 'Package.swift').write_text(
        '// swift-tools-version: 6.0\n'
        'import PackageDescription\n'
        'let package = Package(name: "PurePoint", platforms: [.macOS(.v14)], '
        'targets: [.target(name: "PurePoint", swiftSettings: [.define("PHONE_CONTROL_CHECKS")]), '
        '.testTarget(name: "SigningTests", dependencies: ["PurePoint"])], '
        'swiftLanguageModes: [.v5])\n')
    for source in sources:
        (package / 'Sources/PurePoint' / source.name).write_text(source.read_text())
    (package / 'Tests/SigningTests/SigningTests.swift').write_text((here / 'SigningTests.swift').read_text())
    raise SystemExit(subprocess.call(['swift', 'test', '--package-path', folder], env=env))
