import SwiftUI
import UniformTypeIdentifiers
#if os(macOS)
import AppKit
#else
import PhotosUI
#endif

/// The composer's attach control (CHAT-3.1): an open panel for images on macOS; on iPad and
/// iPhone a menu of the photo library and Files. Either way the host receives local file URLs
/// it may read (photos are written to a temporary file first). Shown only when the agent
/// accepts attachments (CONV-005: the host hides it otherwise).
struct ChatImagePickerButton<Label: View>: View {
    var allowedTypes: [UTType] = [.image]
    let onPick: ([URL]) -> Void
    @ViewBuilder let label: () -> Label

    #if os(macOS)
    var body: some View {
        Button {
            let panel = NSOpenPanel()
            panel.allowedContentTypes = allowedTypes
            panel.allowsMultipleSelection = true
            panel.canChooseDirectories = false
            guard panel.runModal() == .OK, !panel.urls.isEmpty else { return }
            onPick(panel.urls)
        } label: {
            label()
        }
    }
    #else
    @State private var photos: [PhotosPickerItem] = []
    @State private var showsPhotos = false
    @State private var showsFiles = false

    var body: some View {
        Menu {
            Button("Photos", systemImage: "photo.on.rectangle") { showsPhotos = true }
            Button("Files", systemImage: "folder") { showsFiles = true }
        } label: {
            label()
        }
        .photosPicker(isPresented: $showsPhotos, selection: $photos, matching: .images)
        .fileImporter(isPresented: $showsFiles, allowedContentTypes: allowedTypes, allowsMultipleSelection: true) {
            result in
            guard case .success(let urls) = result else { return }
            let readable = urls.compactMap(ChatImageImport.copyFromSecurityScope)
            if !readable.isEmpty { onPick(readable) }
        }
        .onChange(of: photos) { _, items in
            guard !items.isEmpty else { return }
            photos = []
            Task {
                var urls: [URL] = []
                for item in items {
                    if let url = await ChatImageImport.temporaryFile(for: item) { urls.append(url) }
                }
                if !urls.isEmpty { onPick(urls) }
            }
        }
    }
    #endif
}

#if os(iOS)
/// Turns picked photos and files into plain local files the composer can upload.
nonisolated enum ChatImageImport {
    /// A photo library item written to a temporary file named by its type.
    static func temporaryFile(for item: PhotosPickerItem) async -> URL? {
        guard let data = try? await item.loadTransferable(type: Data.self) else { return nil }
        let ext = item.supportedContentTypes.first?.preferredFilenameExtension ?? "jpg"
        return write(data, extension: ext)
    }

    /// A Files item copied out of its security scope, so it stays readable after the picker closes.
    static func copyFromSecurityScope(_ url: URL) -> URL? {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        guard let data = try? Data(contentsOf: url) else { return nil }
        return write(data, extension: url.pathExtension.isEmpty ? "png" : url.pathExtension, name: url.deletingPathExtension().lastPathComponent)
    }

    private static func write(_ data: Data, extension ext: String, name: String? = nil) -> URL? {
        let folder = FileManager.default.temporaryDirectory
            .appendingPathComponent("chat-attachments", isDirectory: true)
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        let url = folder.appendingPathComponent("\(name ?? "Image").\(ext)")
        do {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try data.write(to: url, options: .atomic)
            return url
        } catch {
            return nil
        }
    }
}
#endif
