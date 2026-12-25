//! Cutting one element out of a screenshot.

use std::io::{BufReader, BufWriter, Write};
use std::path::Path;

use image::codecs::png::{PngDecoder, PngEncoder};
use image::{DynamicImage, ImageDecoder, ImageEncoder};

use super::seams::Rect;
use super::{SimError, SimResult};

fn failed(what: impl std::fmt::Display) -> SimError {
    SimError::new(
        "SIM_FAILED",
        format!("its picture could not be made: {what}"),
    )
}

/// Replaces the PNG of a whole upright screen at `png` by the part of it that shows `part`.
/// `part` and `screen`, the screen's width and height, are in points.
pub fn cut(png: &Path, part: Rect, screen: (f64, f64)) -> SimResult<()> {
    let file = std::fs::File::open(png).map_err(failed)?;
    let mut decoder = PngDecoder::new(BufReader::new(file)).map_err(failed)?;
    // Phones have more colours than a picture without a profile is taken to mean.
    let colours = decoder.icc_profile().ok().flatten();
    let whole = DynamicImage::from_decoder(decoder).map_err(failed)?;
    let (width, height) = (f64::from(whole.width()), f64::from(whole.height()));
    if (width > height) != (screen.0 > screen.1) {
        return Err(failed("the phone was turned meanwhile; try again"));
    }
    let (across, down) = (width / screen.0, height / screen.1);
    // Whole pixels: all those the part touches.
    let left = (part.x * across).floor().clamp(0.0, width - 1.0);
    let top = (part.y * down).floor().clamp(0.0, height - 1.0);
    let right = ((part.x + part.width) * across)
        .ceil()
        .clamp(left + 1.0, width);
    let bottom = ((part.y + part.height) * down)
        .ceil()
        .clamp(top + 1.0, height);
    let cut = whole.crop_imm(
        left as u32,
        top as u32,
        (right - left) as u32,
        (bottom - top) as u32,
    );
    let mut out = BufWriter::new(std::fs::File::create(png).map_err(failed)?);
    let mut encoder = PngEncoder::new(&mut out);
    if let Some(colours) = colours {
        let _ = encoder.set_icc_profile(colours);
    }
    cut.write_with_encoder(encoder).map_err(failed)?;
    out.flush().map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    /// A screen of 100×200 points at two pixels a point, red where `part` is.
    fn screen(png: &Path, part: Rect) {
        let red = |x: u32, y: u32| {
            let (x, y) = (f64::from(x) / 2.0, f64::from(y) / 2.0);
            (part.x..part.x + part.width).contains(&x)
                && (part.y..part.y + part.height).contains(&y)
        };
        let picture = RgbImage::from_fn(200, 400, |x, y| match red(x, y) {
            true => Rgb([255, 0, 0]),
            false => Rgb([0, 0, 255]),
        });
        picture.save(png).unwrap();
    }

    #[test]
    fn given_a_part_should_keep_exactly_its_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("a.png");
        let part = Rect {
            x: 20.0,
            y: 50.0,
            width: 30.0,
            height: 10.0,
        };
        screen(&png, part);
        cut(&png, part, (100.0, 200.0)).unwrap();
        let cut = image::open(&png).unwrap().to_rgb8();
        assert_eq!(cut.dimensions(), (60, 20));
        assert!(cut.pixels().all(|pixel| *pixel == Rgb([255, 0, 0])));
    }

    #[test]
    fn given_a_part_over_the_edge_or_a_turned_screen_should_stay_inside_or_refuse() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("a.png");
        let part = Rect {
            x: -10.0,
            y: 190.0,
            width: 500.0,
            height: 50.0,
        };
        screen(&png, part);
        assert!(cut(&png, part, (200.0, 100.0)).is_err());
        cut(&png, part, (100.0, 200.0)).unwrap();
        assert_eq!(image::open(&png).unwrap().to_rgb8().dimensions(), (200, 20));
    }
}
