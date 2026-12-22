import Foundation
import Security

// The device's keys for C45 and C46 (MESH-PHONE; ruling 20). Both Secure Enclave outcomes are
// built, so the owner's spike run only picks the default: outcome A, the Secure Enclave key is the
// TLS identity; outcome B2, a keychain TLS key plus a Secure Enclave proof per session. The
// iPhone and the iPad both compile this.

// MARK: - Which outcome

/// Which key arrangement a device enrols with (ruling 20). The setting is read only when the device
/// enrols, and every enrolment starts from fresh keys (`MeshDeviceKeychain.freshKeys`). After that,
/// the stored certificate decides: with ruling 34's extension it is B2 and sends `device_proof`;
/// without it, it is A and sends none (`MeshDeviceCredentials`).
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

/// The keys a device enrols with, as `MeshDeviceKeychain.freshKeys` makes them for its provider.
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
}

/// What a device presents on `pu-device/3`: its TLS identity (its member certificate with the
/// Secure Enclave key under A, the keychain TLS key under B2) and, when its certificate carries
/// ruling 34's extension, the Secure Enclave key that signs `device_proof`. The certificate decides,
/// never the provider setting: a certificate without the extension is outcome A and sends no line.
nonisolated struct MeshDeviceCredentials: @unchecked Sendable {
    let identity: SecIdentity
    let proofKey: (any MeshDeviceKey)?

    enum Failure: Error, Equatable {
        case malformedCertificate
        /// The certificate names a Secure Enclave key, and the device has none to sign with.
        case noEnclaveKey
        /// The device's Secure Enclave key isn't the one its certificate names.
        case enclaveMismatch
    }

    /// `enclaveKey` is used only when `certificateDER` names it.
    init(identity: SecIdentity, certificateDER: Data, enclaveKey: (any MeshDeviceKey)?) throws {
        guard let certificate = X509(der: certificateDER) else { throw Failure.malformedCertificate }
        self.identity = identity
        switch certificate.enclave {
        case .absent:
            proofKey = nil
        case .malformed:
            throw Failure.malformedCertificate
        case let .present(spki):
            guard let enclaveKey else { throw Failure.noEnclaveKey }
            guard let point = try? enclaveKey.publicKeyX963(), MeshMemberID.p256SPKI(x963: point) == spki else {
                throw Failure.enclaveMismatch
            }
            proofKey = enclaveKey
        }
    }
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
