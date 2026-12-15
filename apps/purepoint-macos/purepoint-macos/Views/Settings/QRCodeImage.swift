#if os(macOS)
import AppKit
import CoreImage.CIFilterBuiltins

/// A payload as a QR code image (medium error correction, 8 px modules), for the pairing and
/// mesh invite sheets.
enum QRCodeImage {
    static func make(_ payload: String) -> NSImage? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(payload.utf8)
        filter.correctionLevel = "M"
        let scale = CGAffineTransform(scaleX: 8, y: 8)
        guard let output = filter.outputImage,
            let image = CIContext().createCGImage(output.transformed(by: scale), from: output.extent.applying(scale))
        else { return nil }
        return NSImage(cgImage: image, size: NSSize(width: image.width, height: image.height))
    }
}
#endif
