#!/usr/bin/env python3
"""Bundle seal checks against throwaway ad-hoc signed bundles; never builds the app."""
from pathlib import Path
import subprocess
import tempfile
root = Path(__file__).resolve().parents[1]
source = root / 'purepoint-macos'
# PERF-LAUNCH-4 review B1: any process of the user can plant a legacy keychain item, so the
# seal cache must never read or write the keychain (BundleFingerprint documents why).
for name in ('Services/BundleSeal.swift', 'Services/BundleFingerprint.swift'):
    text = (source / name).read_text()
    for banned in ('SecItem', 'kSecClass', 'SecKeychain'):
        assert banned not in text, f'{name} must not use the keychain ({banned})'
print('ok: the seal cache does not use the keychain')
with tempfile.TemporaryDirectory(prefix='bundle-seal-', dir='/tmp') as folder:
    binary = str(Path(folder) / 'checks')
    subprocess.run(['swiftc', '-parse-as-library', '-strict-concurrency=complete', '-warnings-as-errors',
                    str(source / 'Services/PiPairingSecret.swift'), str(source / 'Services/BundleSeal.swift'), str(source / 'Services/BundleFingerprint.swift'),
                    str(root / 'verification/BundleSealChecks.swift'), '-o', binary], check=True)
    subprocess.run([binary], check=True, timeout=120)
