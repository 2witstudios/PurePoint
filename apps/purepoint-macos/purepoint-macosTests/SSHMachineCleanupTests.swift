import Foundation
import Security
import Testing

@testable import PurePoint

/// Machines over SSH were removed: launch deletes what this app kept about them, and nothing about a
/// mesh machine or this one.
@MainActor
struct SSHMachineCleanupTests {
    private static let ssh = UUID().uuidString.lowercased()
    private static let mesh = MeshMachines.uuid(memberId: "m-studio").uuidString.lowercased()

    private func withDefaults(_ body: (UserDefaults) throws -> Void) throws {
        let suite = "pp-ssh-cleanup-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        try body(defaults)
    }

    @Test func givenBothKindsOfMachineShouldForgetOnlyTheSSHOne() throws {
        try withDefaults { defaults in
            defaults.set([Self.ssh, Self.mesh], forKey: "PurePointDisconnectedMachines")
            defaults.set(["/a"], forKey: "PurePointHiddenRemoteProjects." + Self.ssh)
            defaults.set(["/b"], forKey: "PurePointHiddenRemoteProjects." + Self.mesh)

            SSHMachineCleanup.removeDefaults(defaults)
            // A second launch finds nothing to do.
            SSHMachineCleanup.removeDefaults(defaults)

            #expect(defaults.stringArray(forKey: "PurePointDisconnectedMachines") == [Self.mesh])
            #expect(defaults.object(forKey: "PurePointHiddenRemoteProjects." + Self.ssh) == nil)
            #expect(defaults.stringArray(forKey: "PurePointHiddenRemoteProjects." + Self.mesh) == ["/b"])
        }
    }

    @Test func givenClosedSidebarRowsShouldKeepThoseOfMeshMachinesAndThisOne() throws {
        try withDefaults { defaults in
            func rows(_ id: String) -> [String] {
                [
                    "computer:\(id)", "machine:\(id)/project:%2Fa", "checkout:machine%3A\(id)%3A%2Fa/worktree:wt-1",
                    "projectGroup:p-1/checkout:machine%3A\(id)%3A%2Fa", "projectGroup:p-1\u{1F}machine:\(id)",
                ]
            }
            // A local folder whose name looks like a machine ID is not a machine.
            let kept = rows(Self.mesh) + ["computer:local", "projectGroup:p-1", "checkout:%2F\(Self.ssh)"]
            let keys = ["PurePointSidebarExpansion", "PurePointSidebarExpansion.machineFirst", "PurePointSidebarExpansion.migrated"]
            for key in keys { defaults.set(rows(Self.ssh) + kept, forKey: key) }

            SSHMachineCleanup.removeDefaults(defaults)

            for key in keys { #expect(defaults.stringArray(forKey: key) == kept, "\(key)") }
        }
    }

    @Test func givenCheckoutSnapshotsShouldKeepTheMeshMachines() throws {
        try withDefaults { defaults in
            let checkouts = MachineCheckoutSnapshot(checkouts: [.init(root: "/a", identity: nil, worktrees: [])])
            let store = MachineCheckoutSnapshotStore(defaults: defaults)
            let ssh = try #require(UUID(uuidString: Self.ssh)), mesh = try #require(UUID(uuidString: Self.mesh))
            store.save(checkouts, for: ssh)
            store.save(checkouts, for: mesh)

            SSHMachineCleanup.removeDefaults(defaults)

            let after = MachineCheckoutSnapshotStore(defaults: defaults)
            #expect(after.snapshot(for: ssh) == nil)
            #expect(after.snapshot(for: mesh) == checkouts)
        }
    }

    @Test func givenAWorktreeLastSelectedShouldForgetItOnlyOnAnSSHMachine() throws {
        for (projectId, kept) in [
            ("machine:\(Self.ssh):/a", false), ("machine:\(Self.mesh):/a", true), ("/a", true),
        ] {
            try withDefaults { defaults in
                defaults.set(["id": "wt-1", "projectId": projectId], forKey: "PurePointActiveWorktree")
                SSHMachineCleanup.removeDefaults(defaults)
                #expect((defaults.object(forKey: "PurePointActiveWorktree") != nil) == kept, "\(projectId)")
            }
        }
    }

    #if os(iOS)
    @Test func givenPushOverSSHShouldForgetItAndKeepTheTicketAndChoices() throws {
        try withDefaults { defaults in
            defaults.set("old-install", forKey: "PP_push_device_id")
            defaults.set([Self.ssh.uppercased(), Self.mesh.uppercased()], forKey: "PP_push_registered_machines")
            defaults.set("ticket", forKey: "PP_push_ticket")
            defaults.set(false, forKey: PushSettings.previewsKey)

            SSHMachineCleanup.removeDefaults(defaults)

            #expect(defaults.object(forKey: "PP_push_device_id") == nil)
            #expect(defaults.stringArray(forKey: "PP_push_registered_machines") == [Self.mesh.uppercased()])
            #expect(defaults.string(forKey: "PP_push_ticket") == "ticket")
            #expect(PushSettings.load(defaults).previews == false)
        }
    }

    @Test func givenTheIPadsRegistryAndDebugKeyShouldRemoveOnlyThose() throws {
        let files = FileManager.default
        let root = files.temporaryDirectory.appendingPathComponent("pp-ssh-cleanup-\(UUID().uuidString)")
        defer { try? files.removeItem(at: root) }
        let support = root.appendingPathComponent("support"), documents = root.appendingPathComponent("documents")
        let removed = [
            support.appendingPathComponent("PurePoint/machines.json"),
            support.appendingPathComponent("PurePoint/.machines.json.tmp.1"),
            documents.appendingPathComponent("purepoint-debug/id_ed25519.pub"),
        ]
        let kept = [support.appendingPathComponent("PurePoint/other.json"), documents.appendingPathComponent("mine.txt")]
        for file in removed + kept {
            try files.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
            try Data("x".utf8).write(to: file)
        }

        SSHMachineCleanup.removeFiles(applicationSupport: support, documents: documents)

        for file in removed { #expect(!files.fileExists(atPath: file.path), "\(file.lastPathComponent)") }
        for file in kept { #expect(files.fileExists(atPath: file.path), "\(file.lastPathComponent)") }
    }

    @Test func givenSavedKeysAndPinsShouldRemoveEveryOneOfTheServiceAndNoOther() throws {
        #expect(SSHMachineCleanup.keychainServices == ["PurePoint.SSHIdentity.v1", "PurePoint.HostKeyPin.v1"])
        let service = "PurePoint.SSHCleanup.Tests.\(UUID().uuidString)", other = service + ".other"
        for (service, account) in [(service, "default"), (service, "host"), (other, "default")] {
            let item: [String: Any] = [
                kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service,
                kSecAttrAccount as String: account, kSecValueData as String: Data("secret".utf8),
            ]
            try #require(SecItemAdd(item as CFDictionary, nil) == errSecSuccess)
        }
        defer { SSHMachineCleanup.removeKeychainItems(service: other) }

        SSHMachineCleanup.removeKeychainItems(service: service)

        func status(_ service: String) -> OSStatus {
            let query: [String: Any] = [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service]
            return SecItemCopyMatching(query as CFDictionary, nil)
        }
        #expect(status(service) == errSecItemNotFound)
        #expect(status(other) == errSecSuccess)
    }
    #endif
}
