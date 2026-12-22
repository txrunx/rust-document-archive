//! Opens and shrinks pictures that people upload.

use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, Rgb, RgbImage};
use std::io::Cursor;

/// JPG or PNG, turned the way it was taken. Clear parts become white.
pub fn open(bytes: &[u8]) -> Result<RgbImage, String> {
    let bad = "This picture can't be opened";
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|_| bad)?;
    let mut limits = Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(20_000), Some(20_000), Some(400 * 1024 * 1024));
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| bad)?;
    let turn = decoder.orientation().map_err(|_| bad)?;
    let mut picture = DynamicImage::from_decoder(decoder).map_err(|_| bad)?;
    picture.apply_orientation(turn);
    if !picture.color().has_alpha() {
        return Ok(picture.into_rgb8());
    }
    let clear = picture.into_rgba8();
    Ok(RgbImage::from_fn(clear.width(), clear.height(), |x, y| {
        let [r, g, b, a] = clear.get_pixel(x, y).0.map(u16::from);
        Rgb([r, g, b].map(|c| ((c * a + 255 * (255 - a)) / 255) as u8))
    }))
}

/// A small JPG for lists. Very long pictures are squeezed.
pub fn small(picture: &RgbImage, width: u32) -> Vec<u8> {
    let height = (u64::from(picture.height()) * u64::from(width) / u64::from(picture.width().max(1))).clamp(1, u64::from(width) * 3);
    jpg(&image::imageops::thumbnail(picture, width, height as u32), 80)
}

fn jpg(picture: &RgbImage, quality: u8) -> Vec<u8> {
    let mut out = Vec::new();
    // Writing to memory can't fail, and the sizes are checked before.
    let _ = JpegEncoder::new_with_quality(&mut out, quality).encode_image(picture);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_parts_become_white() {
        let mut png = Cursor::new(Vec::new());
        image::RgbaImage::new(2, 2).write_to(&mut png, image::ImageFormat::Png).unwrap();
        assert_eq!(open(&png.into_inner()).unwrap().get_pixel(0, 0).0, [255; 3]);
    }
}
