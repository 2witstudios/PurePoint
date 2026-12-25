import CoreGraphics
import Foundation
import ImageIO

/// A decoded frame of a page or a simulator, handed back from the task that decoded it; a
/// CGImage is immutable.
nonisolated struct ViewerFrame: @unchecked Sendable {
    let image: CGImage?

    /// Decodes off the caller's actor. `turned` is the clockwise turn, in degrees, that shows
    /// the picture upright.
    @concurrent
    static func decoded(_ base64: String, turned: Int = 0) async -> ViewerFrame {
        ViewerFrame(image: decode(base64, turned: turned))
    }

    static func decode(_ base64: String, turned: Int = 0) -> CGImage? {
        // Decoded here rather than when the main thread first draws it.
        let options = [kCGImageSourceShouldCacheImmediately: true] as CFDictionary
        guard let data = Data(base64Encoded: base64),
            let source = CGImageSourceCreateWithData(data as CFData, nil),
            let image = CGImageSourceCreateImageAtIndex(source, 0, options)
        else { return nil }
        return turned == 0 ? image : turn(image, by: turned)
    }

    /// `image` turned clockwise by 90, 180 or 270 degrees.
    static func turn(_ image: CGImage, by degrees: Int) -> CGImage? {
        let (w, h) = (image.width, image.height)
        let sideways = degrees == 90 || degrees == 270
        guard let space = image.colorSpace ?? CGColorSpace(name: CGColorSpace.sRGB),
            let context = CGContext(
                data: nil, width: sideways ? h : w, height: sideways ? w : h, bitsPerComponent: 8, bytesPerRow: 0,
                space: space.model == .rgb ? space : CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGImageAlphaInfo.noneSkipFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)
        else { return nil }
        // The context's origin is at the bottom left.
        switch degrees {
        case 90:
            context.translateBy(x: 0, y: CGFloat(w))
            context.rotate(by: -.pi / 2)
        case 180:
            context.translateBy(x: CGFloat(w), y: CGFloat(h))
            context.rotate(by: .pi)
        case 270:
            context.translateBy(x: CGFloat(h), y: 0)
            context.rotate(by: .pi / 2)
        default:
            return image
        }
        context.draw(image, in: CGRect(x: 0, y: 0, width: w, height: h))
        return context.makeImage()
    }
}
