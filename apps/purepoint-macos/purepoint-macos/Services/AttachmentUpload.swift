#if os(macOS)
import AppKit
#endif
import Foundation
import ImageIO
import UniformTypeIdentifiers

/// Sends a file to an agent's daemon so the agent can read it by path, even when
/// it runs on another machine. The daemon keeps it in `~/.pu/attachments` there.
nonisolated enum AttachmentUpload {
    /// Raw bytes per `attach_file` request: base64 keeps each request well under
    /// the daemon's 1 MB message limit.
    static let chunkSize = 512 * 1024
    /// Matches the daemon's own limit.
    static let maxBytes = 64 * 1024 * 1024

    enum UploadError: LocalizedError {
        case tooLarge(name: String)
        case notAFile(name: String)
        case daemon(code: String, message: String)
        case unexpectedResponse
        case notTyped
        case notAnImage(name: String)

        var errorDescription: String? {
            switch self {
            case .notTyped: "The agent's terminal disconnected before the file path could be typed"
            case .notAnImage(let name): "\(name) could not be read as an image"
            case .tooLarge(let name): "\(name) is larger than 64 MB"
            case .notAFile(let name): "\(name) is not a regular file"
            case .daemon(_, let message): message
            case .unexpectedResponse: "The agent's daemon did not accept the file"
            }
        }
    }

    /// The `attach_file` requests that carry `data`, in order.
    static func requests(for data: Data, name: String, uploadId: String) -> [DaemonRequest] {
        guard !data.isEmpty else {
            return [.attachFile(uploadId: uploadId, name: name, offset: 0, data: Data(), done: true)]
        }
        return stride(from: 0, to: data.count, by: chunkSize).map { offset in
            let end = min(offset + chunkSize, data.count)
            return .attachFile(
                uploadId: uploadId, name: name, offset: offset,
                data: data.subdata(in: data.startIndex + offset..<data.startIndex + end),
                done: end == data.count)
        }
    }

    /// Uploads `data` and returns its path on the daemon's machine.
    static func upload(_ data: Data, name: String, via client: DaemonClient) async throws -> String {
        guard data.count <= maxBytes else { throw UploadError.tooLarge(name: name) }
        let uploadId = UUID().uuidString.lowercased()
        for request in requests(for: data, name: name, uploadId: uploadId) {
            switch try await client.send(request) {
            case .attachFileResult(_, let path?):
                return path
            case .attachFileResult(_, nil):
                continue
            case .error(let code, let message, _):
                throw UploadError.daemon(code: code, message: message)
            default:
                throw UploadError.unexpectedResponse
            }
        }
        throw UploadError.unexpectedResponse
    }

    /// Uploads files in order, then types their remote paths without submitting.
    /// Throws if an upload fails or the paths cannot be typed.
    static func uploadAndType(
        _ files: [(data: Data, name: String)], via client: DaemonClient, session: DaemonAttachSession?
    ) async throws {
        var paths: [String] = []
        for file in files {
            paths.append(try await upload(file.data, name: file.name, via: client))
        }
        try await typePaths(paths, into: session)
    }

    /// Reads and sends `items` one at a time: each is read only when its turn comes
    /// and released once sent, so a batch holds one file's bytes at a time. Returns
    /// the remote paths in order; stops at the first failure.
    static func uploadEach<Item>(
        _ items: [Item],
        read: (Item) async throws -> (data: Data, name: String),
        send: (Data, String) async throws -> String
    ) async throws -> [String] {
        var paths: [String] = []
        for item in items {
            let file = try await read(item)
            paths.append(try await send(file.data, file.name))
        }
        return paths
    }

    /// Types uploaded paths at the agent's prompt without submitting. Throws if
    /// the agent's terminal is not connected.
    static func typePaths(_ paths: [String], into session: DaemonAttachSession?) async throws {
        // The upload uses its own connections, so it can finish while the
        // attach connection is reconnecting.
        guard await session?.deliverInput(Data(typedLine(paths).utf8)) == true else { throw UploadError.notTyped }
    }

    /// The paths as typed: shell-escaped, with a space on each side, so they stay
    /// apart from text already at the prompt and from what the user types next.
    static func typedLine(_ paths: [String]) -> String {
        " " + paths.map(shellEscape).joined(separator: " ") + " "
    }

    /// Long edge of a photo sent to an agent: sharp enough to read, small enough to send.
    static let photoMaxPixels = 2048

    /// A photo as JPEG with its long edge at most `photoMaxPixels`, so a HEIC or a
    /// large PNG from Photos reaches the agent in a format and size it reads.
    static func photoJPEG(_ data: Data, name: String) throws -> Data {
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: photoMaxPixels,
        ]
        let output = NSMutableData()
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
            let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary),
            let destination = CGImageDestinationCreateWithData(output, UTType.jpeg.identifier as CFString, 1, nil)
        else { throw UploadError.notAnImage(name: name) }
        CGImageDestinationAddImage(
            destination, image, [kCGImageDestinationLossyCompressionQuality: 0.85] as CFDictionary)
        guard CGImageDestinationFinalize(destination) else { throw UploadError.notAnImage(name: name) }
        return output as Data
    }

    /// "Photo 2026-10-23 at 14.05.09.jpg", numbered when several are added together.
    static func photoName(at date: Date = Date(), index: Int? = nil) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = "yyyy-MM-dd 'at' HH.mm.ss"
        return "Photo \(formatter.string(from: date))\(index.map { " \($0)" } ?? "").jpg"
    }

    /// Reads a dropped file for upload. Checks it is a regular file within
    /// `maxBytes` before reading, so a folder or an oversized file is rejected
    /// without loading it. Blocking: call it off the main thread.
    static func readFile(at url: URL) throws -> Data {
        let name = url.lastPathComponent
        let values = try url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey])
        guard values.isRegularFile == true else { throw UploadError.notAFile(name: name) }
        guard (values.fileSize ?? 0) <= maxBytes else { throw UploadError.tooLarge(name: name) }
        return try Data(contentsOf: url, options: .mappedIfSafe)
    }

    #if os(macOS)
    /// Whether a key event's modifiers are Command alone. Caps Lock, Fn and
    /// other non-shortcut flags are ignored.
    static func isCommandOnly(_ flags: NSEvent.ModifierFlags) -> Bool {
        flags.intersection([.command, .shift, .option, .control]) == .command
    }

    /// A pasted image as PNG, when the pasteboard holds an image and no text
    /// (a screenshot copied to the clipboard, or "Copy Image").
    static func pastedImage(from pasteboard: NSPasteboard) -> Data? {
        guard pasteboard.string(forType: .string) == nil else { return nil }
        if let png = pasteboard.data(forType: .png) { return png }
        guard let image = NSImage(pasteboard: pasteboard),
            let tiff = image.tiffRepresentation,
            let bitmap = NSBitmapImageRep(data: tiff)
        else { return nil }
        return bitmap.representation(using: .png, properties: [:])
    }
    #endif

    /// A readable, unique-enough name for a pasted image.
    static func pastedImageName(at date: Date = Date()) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = "yyyy-MM-dd 'at' HH.mm.ss"
        return "Pasted Image \(formatter.string(from: date)).png"
    }
}
