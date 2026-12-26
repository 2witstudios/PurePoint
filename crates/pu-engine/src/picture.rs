//! Pictures for a model: what a page or a phone's screen looks like, in the
//! answer itself.
//!
//! Models scale a picture down to about [`EDGE`] pixels, so more only costs
//! time. A long page would become unreadable that way: it comes in pieces.

use std::io::Cursor;

use base64::Engine as _;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{PngDecoder, PngEncoder};
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageError};
use pu_core::protocol::Picture;

/// The longest side.
const EDGE: u32 = 1568;
/// The widest a long page's pieces are.
const PAGE_WIDTH: u32 = 1280;
/// The most pieces of one page.
const PIECES: u32 = 4;
/// A PNG over this is sent as a JPEG: photos take far less that way, and text
/// stays sharp in a PNG.
const LARGE_PNG: usize = 1024 * 1024;
const JPEG_QUALITY: u8 = 85;

/// The PNG `png` as one picture, or a `whole_page` as its pieces from top to
/// bottom, and whether it goes on below them. It takes a while: not for an
/// async thread.
pub fn pictures(png: &[u8], whole_page: bool) -> Result<(Vec<Picture>, bool), ImageError> {
    let mut decoder = PngDecoder::new(Cursor::new(png))?;
    // Phones have more colours than a picture without a profile is taken to mean.
    let colours = decoder.icc_profile().ok().flatten();
    let whole = DynamicImage::from_decoder(decoder)?;
    let encode = |picture: DynamicImage| encode(picture, colours.as_deref());
    if !whole_page || whole.height() <= whole.width() {
        let fits = whole.width() <= EDGE && whole.height() <= EDGE;
        let whole = if fits {
            whole
        } else {
            whole.resize(EDGE, EDGE, FilterType::Triangle)
        };
        return Ok((vec![encode(whole)?], false));
    }
    // Only what is sent is scaled: a page may be very long.
    let width = whole.width().min(PAGE_WIDTH);
    let scale = f64::from(whole.width()) / f64::from(width);
    let piece = (f64::from(EDGE) * scale) as u32;
    let mut pieces = Vec::new();
    let mut top = 0;
    while top < whole.height() && pieces.len() < PIECES as usize {
        let height = piece.min(whole.height() - top);
        let part = whole.crop_imm(0, top, whole.width(), height);
        let to = ((f64::from(height) / scale).round() as u32).max(1);
        pieces.push(encode(if scale > 1.0 {
            part.resize_exact(width, to, FilterType::Triangle)
        } else {
            part
        })?);
        top += height;
    }
    Ok((pieces, top < whole.height()))
}

fn encode(picture: DynamicImage, colours: Option<&[u8]>) -> Result<Picture, ImageError> {
    let picture = DynamicImage::ImageRgb8(picture.into_rgb8());
    let mut png = Vec::new();
    let mut encoder = PngEncoder::new(&mut png);
    if let Some(colours) = colours {
        let _ = encoder.set_icc_profile(colours.to_vec());
    }
    picture.write_with_encoder(encoder)?;
    let (mime_type, bytes) = if png.len() <= LARGE_PNG {
        ("image/png", png)
    } else {
        let mut jpeg = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY);
        if let Some(colours) = colours {
            let _ = encoder.set_icc_profile(colours.to_vec());
        }
        picture.write_with_encoder(encoder)?;
        ("image/jpeg", jpeg)
    };
    Ok(Picture {
        mime_type: mime_type.into(),
        data: base64::engine::general_purpose::STANDARD.encode(bytes),
        width: picture.width(),
        height: picture.height(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let picture = image::RgbImage::from_fn(width, height, |_, y| {
            image::Rgb([(y / 256) as u8, (y % 256) as u8, 0])
        });
        let mut png = Cursor::new(Vec::new());
        picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
        png.into_inner()
    }

    fn sizes(png: &[u8], whole_page: bool) -> (Vec<(u32, u32)>, bool) {
        let (pictures, goes_on) = pictures(png, whole_page).unwrap();
        let sizes = pictures.iter().map(|picture| {
            let bytes = base64::engine::general_purpose::STANDARD.decode(&picture.data);
            let real = image::load_from_memory(&bytes.unwrap()).unwrap();
            assert_eq!(
                (real.width(), real.height()),
                (picture.width, picture.height)
            );
            (picture.width, picture.height)
        });
        (sizes.collect(), goes_on)
    }

    #[test]
    fn given_a_screen_should_be_one_picture_no_larger_than_models_see() {
        assert_eq!(sizes(&png(1280, 720), false), (vec![(1280, 720)], false));
        assert_eq!(sizes(&png(1206, 2622), false), (vec![(721, 1568)], false));
    }

    #[test]
    fn given_a_long_page_should_come_in_readable_pieces() {
        let (pieces, goes_on) = sizes(&png(1280, 3500), true);
        assert_eq!(pieces, [(1280, 1568), (1280, 1568), (1280, 364)]);
        assert!(!goes_on);
        // Twice the pixels, and longer than it is ever sent.
        let (pieces, goes_on) = sizes(&png(2560, 20_000), true);
        assert_eq!(pieces, [(1280, 1568); 4]);
        assert!(goes_on);
        assert_eq!(sizes(&png(1280, 720), true), (vec![(1280, 720)], false));
    }

    #[test]
    fn given_a_photo_should_send_the_smaller_jpeg() {
        let mut seed = 1_u32;
        let noise = image::RgbImage::from_fn(1000, 1000, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            image::Rgb([(seed >> 24) as u8, (seed >> 16) as u8, (seed >> 8) as u8])
        });
        let mut png = Cursor::new(Vec::new());
        noise.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let (pictures, _) = pictures(&png.into_inner(), false).unwrap();
        assert_eq!(pictures[0].mime_type, "image/jpeg");
    }
}
