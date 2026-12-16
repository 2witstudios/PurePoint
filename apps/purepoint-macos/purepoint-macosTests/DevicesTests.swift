import XCTest

@testable import PurePoint

/// Settings › Devices: route labels and the computers it lists.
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

    func testGivenMacDevicesShouldListThisComputerThenSSHComputers() {
        let catalog = DeviceCatalog.build(
            thisComputer: (name: "Studio", endpoints: ["wss://studio.local:8787/v1"]),
            sshComputers: [.init(id: "ssh-1", name: "linux-box", sshHost: "jono@box")])
        XCTAssertEqual(catalog.computers.map(\.kind), [.thisComputer, .sshComputer])
        XCTAssertEqual(catalog.computers[0].routes, [.wifi])
        XCTAssertEqual(catalog.computers[1].routes, [.ssh])
        XCTAssertEqual(catalog.computers[1].detail, "jono@box")
    }

    func testGivenIPadDevicesShouldListSSHComputersOnly() {
        let catalog = DeviceCatalog.build(
            thisComputer: nil,
            sshComputers: [.init(id: "ssh-1", name: "linux-box", sshHost: "box")])
        XCTAssertEqual(catalog.computers.map(\.kind), [.sshComputer])
    }

    @MainActor func testDevicesIsASettingsSection() {
        XCTAssertEqual(SettingsSection.devices.title, "Devices")
        XCTAssertEqual(SettingsSection.allCases.first { $0 != .general }, .devices)
    }
}
