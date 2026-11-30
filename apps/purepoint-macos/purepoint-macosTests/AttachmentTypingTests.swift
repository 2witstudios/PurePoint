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
}
