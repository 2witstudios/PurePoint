#if os(macOS)
import Foundation
import Testing
@testable import PurePoint

struct AppProofTests {
    /// The same hash as `app_proof/tests.rs` expects.
    @Test func givenARequestShouldHashItAsTheDaemonDoes() {
        let line = Data(#"{"type":"computer_trust_set","trust":"off"}"#.utf8)
        let hash = AppProof.hash(for: line, as: .init(service: "com.example.engine", once: "00ff"))
        #expect(
            hash.map { String(format: "%02x", $0) }.joined()
                == "a23d6dc4947c69fb22caf8319b31af036e7e1e90650814a8cc823772b824addd")
    }

    @Test func givenARefusalThatWantsProofShouldReadHowToGiveIt() {
        let line = #"{"type":"error","code":"APP_ONLY","message":"in the app","detail":{"prove":{"service":"s","once":"1"}}}"#
        guard case .error("APP_ONLY", _, let detail) = DaemonClient.parse(Data(line.utf8)) else {
            Issue.record("not read as a refusal")
            return
        }
        #expect(detail?.prove == .init(service: "s", once: "1"))
    }

    @Test func givenAProofThatDoesntCountShouldSayWhy() {
        let refused = { (detail: MeshErrors.Detail) in
            AppProof.failure(in: .error(code: "APP_ONLY", message: "in the app", detail: detail))
        }
        var detail = MeshErrors.Detail()
        #expect(refused(detail) == "in the app")
        detail.prove = .init(service: "s", once: "1")
        #expect(refused(detail) == "its proof can’t reach the daemon")
        detail.prove = nil
        detail.unproven = "it was changed on disk"
        #expect(refused(detail) == "it was changed on disk")
        #expect(AppProof.failure(in: .ok) == nil)
        // Started by an agent, no answer of it counts.
        #expect(AppProof.failure(in: .error(code: "PERSON_ONLY", message: "by an agent")) == "by an agent")
        // A daemon from before it doesn't know the question.
        #expect(AppProof.failure(in: .error(code: "PARSE_ERROR", message: "unknown variant")) == nil)

        let line = #"{"type":"error","code":"APP_ONLY","message":"m","detail":{"unproven":"why"}}"#
        #expect(AppProof.failure(in: DaemonClient.parse(Data(line.utf8))) == "why")
    }

    @Test func givenTheQuestionWhetherItsProofCountsShouldAskItAsTheDaemonReadsIt() throws {
        #expect(String(decoding: try JSONEncoder().encode(DaemonRequest.appProof), as: UTF8.self) == #"{"type":"app_proof"}"#)
    }

    @Test func givenNoSuchDaemonShouldSayThatItWasNotTold() {
        #expect(!AppProof.send(for: Data("{}".utf8), as: .init(service: "com.example.nobody", once: "1")))
    }
}
#endif
