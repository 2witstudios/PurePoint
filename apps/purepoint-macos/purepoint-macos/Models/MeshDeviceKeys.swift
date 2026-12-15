import Foundation
import Security

// The device's keys for C45 and C46 (MESH-PHONE; ruling 20). Both Secure Enclave outcomes are
// built, so the owner's spike run only picks the default: outcome A, the Secure Enclave key is the
// TLS identity; outcome B2, a keychain TLS key plus a Secure Enclave proof per session. The
// iPhone and the iPad both compile this.

// MARK: - Which outcome

/// Which key arrangement a device enrols with (ruling 20). A device keeps the arrangement it enrolled
/// with, because its member ID derives from that key; switching applies to the next enrolment.
nonisolated enum MeshKeyProvider: String, CaseIterable, Codable, Sendable {
    /// Outcome A: one Secure Enclave key is the member identity, the TLS key and the signer.
    case enclaveIdentity = "a"
    /// Outcome B2: a keychain P-256 TLS key (this device only, never synchronised) is the
    /// certificate's key; the Secure Enclave key is the member identity and signs `device_proof`.
    case enclaveProof = "b2"

    static let `default`: MeshKeyProvider = .enclaveIdentity
    /// The setting the owner flips after the Secure Enclave run (`defaults write … mesh.keyProvider b2`).
    static let defaultsKey = "mesh.keyProvider"

    static func current(_ defaults: UserDefaults = .standard) -> MeshKeyProvider {
        defaults.string(forKey: defaultsKey).flatMap(MeshKeyProvider.init(rawValue:)) ?? .default
    }

    static func set(_ provider: MeshKeyProvider, _ defaults: UserDefaults = .standard) {
        defaults.set(provider.rawValue, forKey: defaultsKey)
    }
}

/// The keys one device uses, as `MeshDeviceKeychain` loads or makes them for its provider.
nonisolated struct MeshDeviceKeys: Sendable {
    let provider: MeshKeyProvider
    /// The key in the device's TLS identity (its certificate's key).
    let tlsKey: any MeshDeviceKey
    /// The Secure Enclave key. Under A it is `tlsKey`.
    let enclaveKey: any MeshDeviceKey

    var joinSigner: any MeshJoinSigner {
        switch provider {
        case .enclaveIdentity: MeshKeyJoinSigner(key: enclaveKey)
        case .enclaveProof: MeshEnclaveProofJoinSigner(tlsKey: tlsKey, enclaveKey: enclaveKey)
        }
    }

    /// The key that signs each session's `device_proof`: B2 only.
    var proofKey: (any MeshDeviceKey)? { provider == .enclaveProof ? enclaveKey : nil }
}

// MARK: - B2's per-session proof

/// B2's `device_proof` (ruling 20; #585's `mesh::device::device_proof`): right after the handshake,
/// before `GET /v1`, the device sends one line holding the Secure Enclave key's ECDSA P-256 SHA-256
/// signature (standard base64, ASN.1 DER) over the 32-byte TLS exporter `EXPORTER-pu-device-se`
/// (RFC 8446 §7.5, empty context). The exporter is unique to the session, so the proof can't be
/// replayed on another, and the computer checks it against the Secure Enclave key its certificate
/// names before the hand-off.
nonisolated enum MeshDeviceProof {
    static let exporterLabel = "EXPORTER-pu-device-se"
    static let exporterLength = 32

    enum Failure: Error, Equatable { case exporterLength(Int) }

    static func line(exporter: Data, key: any MeshDeviceKey) throws -> Data {
        guard exporter.count == exporterLength else { throw Failure.exporterLength(exporter.count) }
        let signature = try key.sign(exporter)
        return Data("{\"type\":\"device_proof\",\"sig\":\(MeshJSON.quoted(signature.base64EncodedString()))}\n".utf8)
    }
}
