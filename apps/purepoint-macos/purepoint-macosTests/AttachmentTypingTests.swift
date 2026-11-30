import Foundation
import Testing

@testable import PurePoint

/// How uploaded files reach the agent's prompt, shared by the Mac and iPad: no AppKit or UIKit, so both test targets run it.
struct AttachmentTypingTests {
    @Test func givenUploadedPathsShouldTypeThemEscapedAndApartFromTheTextAroundThem() {
        #expect(AttachmentUpload.typedLine(["/a b"]) == " '/a b' ")
        #expect(AttachmentUpload.typedLine(["/a", "/it's"]) == " '/a' '/it'\\''s' ")
        // A prompt reading "describe" becomes "describe '/a' ", not "describe'/a'".
        #expect("describe" + AttachmentUpload.typedLine(["/a"]) == "describe '/a' ")
    }

    @Test func givenSeveralFilesShouldReadEachOnlyAfterThePreviousIsSent() async throws {
        var events: [String] = []
        let paths = try await AttachmentUpload.uploadEach(["a", "b"]) { item in
            events.append("read \(item)")
            return (data: Data(item.utf8), name: item)
        } send: { _, name in
            events.append("send \(name)")
            return "/remote/\(name)"
        }
        #expect(events == ["read a", "send a", "read b", "send b"])
        #expect(paths == ["/remote/a", "/remote/b"])
    }

    @Test func givenAFailedSendShouldStopBeforeReadingTheRest() async {
        var reads: [String] = []
        var failed = false
        do {
            _ = try await AttachmentUpload.uploadEach(["a", "b"]) { item in
                reads.append(item)
                return (data: Data(), name: item)
            } send: { _, _ in
                throw AttachmentUpload.UploadError.unexpectedResponse
            }
        } catch {
            failed = true
        }
        #expect(failed)
        #expect(reads == ["a"])
    }
}
