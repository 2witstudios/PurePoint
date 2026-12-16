#!/usr/bin/env python3
"""Focused native model checks; never runs Xcode/build phases or touches live state."""
from pathlib import Path
import subprocess
import tempfile
root = Path(__file__).resolve().parents[1]
source = root / 'purepoint-macos'
with tempfile.TemporaryDirectory(prefix='pointguard-service-', dir='/tmp') as folder:
    binary = str(Path(folder) / 'checks')
    subprocess.run(['swiftc', '-parse-as-library', '-strict-concurrency=complete', '-warnings-as-errors',
                    str(source / 'Services/PiPairingSecret.swift'), str(source / 'Models/PointGuardRuntime.swift'), str(source / 'Services/PointGuardTailnet.swift'),
                    str(source / 'Services/PointGuardPhoneNetwork.swift'), str(source / 'Services/BundleFingerprint.swift'),
                    str(root / 'verification/PointGuardServiceChecks.swift'), '-o', binary], check=True)
    subprocess.run([binary], check=True, timeout=30)
subprocess.run(['swiftc', '-typecheck', '-strict-concurrency=complete', '-warnings-as-errors',
                *[str(source / path) for path in ['Models/PiChatDomain.swift', '../../shared/AgentControl/BridgeWire.swift', 'Models/PointGuardRuntime.swift',
                'Services/PiPairingSecret.swift', 'Services/PointGuardTailnet.swift', 'Services/PointGuardPhoneNetwork.swift', 'Services/BundleSeal.swift', 'Services/BundleFingerprint.swift',
                'Models/AgentSignalPolicy.swift', 'Models/AgentSignalSnapshot.swift',
                'Models/AgentSignalRouting.swift', 'Models/AgentSignalPendingTaps.swift',
                'Services/AgentSignalNotifications.swift',
                'State/PiChatModel.swift', 'State/PointGuardServiceModel.swift', 'Services/PointGuardApplicationDelegate.swift', 'Services/CLIInstaller.swift',
                'Utilities/AppPerf.swift',
                'Views/Chat/PointGuardSetupView.swift']]], check=True)

with tempfile.TemporaryDirectory(prefix='pointguard-service-', dir='/tmp') as folder:
    binary = str(Path(folder) / 'auth-checks')
    # Test-only same-file extension attaches a disposable sleep child; production
    # launch remains bundle-only and cannot adopt an arbitrary process.
    fixture_service = Path(folder) / 'PointGuardServiceModel.swift'
    fixture_service.write_text((source / 'State/PointGuardServiceModel.swift').read_text() + '''
@MainActor extension PointGuardServiceModel {
    func fixtureAttach(_ child: Process) { process = child; ready = true }
}
''')
    paths = ['Models/PiChatDomain.swift', '../../shared/AgentControl/BridgeWire.swift' , 'Models/PointGuardRuntime.swift', 'Services/PiPairingSecret.swift',
             'Services/PointGuardTailnet.swift', 'Services/PointGuardPhoneNetwork.swift', 'Services/BundleSeal.swift', 'Services/BundleFingerprint.swift', 'State/PiChatModel.swift', 'State/PointGuardServiceModel.swift',
             'Utilities/AppPerf.swift']
    subprocess.run(['swiftc', '-parse-as-library', '-strict-concurrency=complete', '-warnings-as-errors',
                    *[str(fixture_service) if path == 'State/PointGuardServiceModel.swift' else str(source / path) for path in paths], str(root / 'verification/PointGuardAuthChecks.swift'),
                    '-o', binary], check=True)
    subprocess.run([binary], check=True, timeout=30)
