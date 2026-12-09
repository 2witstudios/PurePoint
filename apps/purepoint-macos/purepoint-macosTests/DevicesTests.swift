import XCTest

@testable import PurePoint

/// Settings › Devices (LANP-7, 12, 13): route labels, grouping, the pairing text form and,
/// on the Mac, the bridge listener environment and the "Allow phones on this network" setting.
final class DevicesTests: XCTestCase {
    func testGivenEndpointsShouldLabelRoutesLikeTheBridgeAddressRule() {
        let cases: [(String, DeviceRoute?)] = [
            ("wss://studio.local:8787/v1", .wifi),
            ("wss://192.168.1.20:8787/v1", .wifi),
            ("wss://10.0.0.5:8787/v1", .wifi),
            ("wss://172.16.0.1:8787/v1", .wifi),
            ("wss://172.31.255.255:8787/v1", .wifi),
            ("wss://[fd12:3456::1]:8787/v1", .wifi),
            ("wss://100.64.1.2:8787/v1", .tailscale),
            ("wss://100.127.255.1:8787/v1", .tailscale),
            ("wss://[fd7a:115c:a1e0::1]:8787/v1", .tailscale),
            ("wss://studio.tail1234.ts.net:8787/v1", .tailscale),
            ("wss://172.32.0.1:8787/v1", nil),
            ("wss://100.128.0.1:8787/v1", nil),
            ("wss://8.8.8.8:8787/v1", nil),
            ("wss://127.0.0.1:8787/v1", nil),
            ("wss://169.254.1.1:8787/v1", nil),
            ("wss://[fe80::1]:8787/v1", nil),
            ("wss://example.com:8787/v1", nil),
            ("wss://a.b.local:8787/v1", nil),
            ("wss://192.168.001.1:8787/v1", nil),
            ("not a url", nil),
        ]
        for (endpoint, route) in cases {
            XCTAssertEqual(DeviceRoute.of(endpoint: endpoint), route, endpoint)
        }
        XCTAssertEqual(DeviceRoute.of(endpoint: "192.168.1.20"), .wifi, "A bare host is labelled too")
    }

    func testGivenSeveralEndpointsShouldListEachRouteOnceInOrder() {
        let endpoints = ["wss://studio.local:8787/v1", "wss://192.168.1.20:8787/v1", "wss://100.64.1.2:8787/v1"]
        XCTAssertEqual(DeviceRoute.routes(for: endpoints), [.wifi, .tailscale])
        XCTAssertEqual(DeviceRoute.summary(for: endpoints), "Wi-Fi · Tailscale")
        XCTAssertEqual(DeviceRoute.routes(for: ["wss://100.64.1.2:8787/v1"]), [.tailscale])
        XCTAssertNil(DeviceRoute.summary(for: []))
    }

    func testGivenMacDevicesShouldGroupComputersAndPhonesAndTablets() {
        let catalog = DeviceCatalog.build(
            thisComputer: (name: "Studio", endpoints: ["wss://studio.local:8787/v1"]),
            sshComputers: [.init(id: "ssh-1", name: "linux-box", sshHost: "jono@box")],
            controllers: [.init(id: "p1", name: "Jono's iPhone"), .init(id: "t1", name: "Jono's iPad Pro")])
        XCTAssertEqual(catalog.computers.map(\.kind), [.thisComputer, .sshComputer])
        XCTAssertEqual(catalog.computers[0].routes, [.wifi])
        XCTAssertEqual(catalog.computers[1].routes, [.ssh])
        XCTAssertEqual(catalog.computers[1].detail, "jono@box")
        XCTAssertEqual(catalog.phonesAndTablets.map(\.kind), [.phone, .tablet])
        XCTAssertTrue(catalog.computers.allSatisfy(\.kind.isComputer))
        XCTAssertFalse(catalog.phonesAndTablets.contains { $0.kind.isComputer })
    }

    func testGivenIPadDevicesShouldListPairedAndSSHComputersOnly() {
        let catalog = DeviceCatalog.build(
            thisComputer: nil,
            sshComputers: [.init(id: "ssh-1", name: "linux-box", sshHost: "box")],
            pairedComputers: [.init(id: "mac-1", name: "Studio", endpoints: ["wss://192.168.1.2:8787/v1", "wss://100.64.1.2:8787/v1"])])
        XCTAssertEqual(catalog.computers.map(\.kind), [.sshComputer, .pairedComputer])
        XCTAssertEqual(catalog.computers[1].routes, [.wifi, .tailscale])
        XCTAssertTrue(catalog.phonesAndTablets.isEmpty)
    }

    func testGivenPairingPayloadShouldRoundTripItsPasteForm() {
        let json = #"{"type":"pi-mobile-pairing"}"#
        XCTAssertEqual(DevicePairingText.text(payload: json), "purepoint-pair:" + json)
        XCTAssertEqual(DevicePairingText.json(from: "  purepoint-pair:" + json + "\n"), json)
        XCTAssertEqual(DevicePairingText.json(from: json), json, "A bare QR payload is accepted as is")
    }

    @MainActor func testDevicesIsASettingsSection() {
        XCTAssertEqual(SettingsSection.devices.title, "Devices")
        XCTAssertEqual(SettingsSection.allCases.first { $0 != .general }, .devices)
    }

    #if os(macOS)
    func testGivenLANOnShouldPassTailnetHostAndLocalNameOnly() {
        let inherited = ["PI_MOBILE_HOST": "203.0.113.9", "PI_MOBILE_LAN": "on", "PI_MOBILE_LOCAL_NAME": "other", "PATH": "/bin"]
        let environment = PointGuardPhoneNetwork.environment(inherited, tailnet: "100.64.1.2", allowsLAN: true, localName: "studio")
        XCTAssertEqual(environment["PI_MOBILE_HOSTS"], "100.64.1.2")
        XCTAssertNil(environment["PI_MOBILE_HOST"])
        XCTAssertNil(environment["PI_MOBILE_LAN"], "Unset means on; the bridge finds LAN addresses itself")
        XCTAssertEqual(environment["PI_MOBILE_LOCAL_NAME"], "studio")
        XCTAssertEqual(environment["PATH"], "/bin")
        let noTailnet = PointGuardPhoneNetwork.environment([:], tailnet: nil, allowsLAN: true, localName: nil)
        XCTAssertTrue(noTailnet.isEmpty)
    }

    func testGivenLANOffShouldListenOnTailnetOnly() {
        let environment = PointGuardPhoneNetwork.environment(
            ["PI_MOBILE_HOSTS": "192.168.1.2"], tailnet: "100.64.1.2", allowsLAN: false, localName: "studio")
        XCTAssertEqual(environment["PI_MOBILE_LAN"], "off")
        XCTAssertEqual(environment["PI_MOBILE_HOSTS"], "100.64.1.2")
        XCTAssertNil(environment["PI_MOBILE_LOCAL_NAME"])
    }

    func testReachabilityMentionsTailscaleOnlyWhenTailnetOnly() throws {
        XCTAssertNil(PointGuardPhoneNetwork.reachabilityMessage(ready: false, endpoints: [], recovery: nil, allowsLAN: true))
        XCTAssertNil(PointGuardPhoneNetwork.reachabilityMessage(ready: true, endpoints: ["wss://studio.local:8787/v1"], recovery: nil, allowsLAN: true))
        XCTAssertEqual(PointGuardPhoneNetwork.reachabilityMessage(ready: true, endpoints: [], recovery: "Bridge says", allowsLAN: true), "Bridge says")
        let lan = try XCTUnwrap(PointGuardPhoneNetwork.reachabilityMessage(ready: true, endpoints: [], recovery: nil, allowsLAN: true))
        XCTAssertFalse(lan.hasPrefix("Connect Tailscale"))
        let tailnetOnly = try XCTUnwrap(PointGuardPhoneNetwork.reachabilityMessage(ready: true, endpoints: [], recovery: nil, allowsLAN: false))
        XCTAssertTrue(tailnetOnly.contains("Tailscale") && tailnetOnly.contains("Allow phones on this network"))
    }

    @MainActor func testAllowPhonesOnThisNetworkDefaultsOnAndPersists() async throws {
        let suite = "devices-tests-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        XCTAssertTrue(PointGuardPhoneNetwork.allowsLAN(defaults))
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let chat = PiChatModel(defaults: defaults, recoveryDirectory: directory)
        let service = PointGuardServiceModel(stateDirectory: directory, defaults: defaults)
        XCTAssertTrue(service.allowsLAN)
        // Not started: the setting is saved for the next launch and nothing restarts.
        await service.setAllowsLAN(false, chat: chat)
        XCTAssertFalse(service.allowsLAN)
        XCTAssertFalse(service.restartRequired)
        XCTAssertEqual(defaults.object(forKey: PointGuardPhoneNetwork.allowsLANKey) as? Bool, false)
        XCTAssertFalse(PointGuardServiceModel(stateDirectory: directory, defaults: defaults).allowsLAN)
    }

    func testChangingAllowPhonesRestartsOnlyWhenTheRunningLaunchUsedTheOtherValue() {
        // Starting, not yet launched: the launch reads the new value, so no restart.
        XCTAssertFalse(PointGuardPhoneNetwork.needsRestart(launched: nil, allowed: false))
        XCTAssertTrue(PointGuardPhoneNetwork.needsRestart(launched: true, allowed: false))
        // Toggled back to what is running: nothing to apply.
        XCTAssertFalse(PointGuardPhoneNetwork.needsRestart(launched: false, allowed: false))
    }

    func testTheCaptionSaysAPendingChangeIsNotInEffectYet() {
        XCTAssertEqual(PointGuardPhoneNetwork.caption(allowsLAN: false, pending: false, computer: "Mac"),
                       "Only phones and tablets on your Tailscale network can reach this Mac.")
        XCTAssertEqual(PointGuardPhoneNetwork.caption(allowsLAN: false, pending: true, computer: "Mac"),
                       "Saved. Phones and tablets on this network can still reach this Mac until Point Guard restarts.")
        XCTAssertEqual(PointGuardPhoneNetwork.caption(allowsLAN: true, pending: true, computer: "Mac"),
                       "Saved. Phones and tablets on this network can reach this Mac after Point Guard restarts.")
    }
    #endif
}
