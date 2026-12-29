use crate::domain::Screenshot;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{DynamicImage, ImageEncoder, ImageFormat, ImageReader, RgbaImage};
use slint::{Image, SharedPixelBuffer};
use std::io::Cursor;
use std::path::Path;

const MAX_DIMENSION: u32 = 4096;
const PREVIEW_SIZE: u32 = 320;
pub(super) const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;

pub(super) struct DraftScreenshot {
    pub image: Screenshot,
    pub preview: Image,
}

pub(super) fn read_clipboard(
    clipboard: &mut arboard::Clipboard,
) -> Result<Option<DraftScreenshot>, &'static str> {
    match clipboard.get_image() {
        Ok(image) => encode(image).map(Some),
        Err(arboard::Error::ContentNotAvailable | arboard::Error::ClipboardNotSupported) => {
            Ok(None)
        }
        Err(_) => Err("Could not read the clipboard image."),
    }
}

fn encode(image: arboard::ImageData<'_>) -> Result<DraftScreenshot, &'static str> {
    let width = u32::try_from(image.width).map_err(|_| "The screenshot is too large.")?;
    let height = u32::try_from(image.height).map_err(|_| "The screenshot is too large.")?;
    let mut pixels = RgbaImage::from_raw(width, height, image.bytes.into_owned())
        .filter(|_| width > 0 && height > 0)
        .ok_or("The clipboard image has invalid dimensions.")?;
    if width.max(height) > MAX_DIMENSION {
        pixels = DynamicImage::ImageRgba8(pixels)
            .thumbnail(MAX_DIMENSION, MAX_DIMENSION)
            .into_rgba8();
    }
    loop {
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(
                &pixels,
                pixels.width(),
                pixels.height(),
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|_| "Could not encode the screenshot.")?;
        if png.len().div_ceil(3) * 4 <= Screenshot::MAX_ENCODED_LEN {
            return Ok(DraftScreenshot {
                image: Screenshot::from_png(&png),
                preview: thumbnail(&DynamicImage::ImageRgba8(pixels)),
            });
        }
        let side = pixels.width().max(pixels.height()) * 3 / 4;
        pixels = DynamicImage::ImageRgba8(pixels)
            .thumbnail(side, side)
            .into_rgba8();
    }
}

pub(super) fn preview(screenshot: &Screenshot) -> Option<Image> {
    decode(screenshot).map(|image| thumbnail(&image))
}

pub(super) fn display(screenshot: &Screenshot) -> Option<Image> {
    decode(screenshot).map(|image| full(&image))
}

pub(super) fn full(image: &DynamicImage) -> Image {
    let pixels = image.to_rgba8();
    Image::from_rgba8(SharedPixelBuffer::clone_from_slice(
        &pixels,
        pixels.width(),
        pixels.height(),
    ))
}

fn limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits
}

fn decode(screenshot: &Screenshot) -> Option<DynamicImage> {
    if screenshot.base64().len() > Screenshot::MAX_ENCODED_LEN {
        return None;
    }
    let png = STANDARD.decode(screenshot.base64()).ok()?;
    let mut reader = ImageReader::with_format(Cursor::new(png), ImageFormat::Png);
    reader.limits(limits());
    reader.decode().ok()
}

/// A small picture of an image file.
pub(super) fn file_preview(path: &Path) -> Option<Image> {
    read_image(path).map(|image| thumbnail(&image))
}

pub(super) fn file_display(path: &Path) -> Option<Image> {
    read_image(path).map(|image| full(&image))
}

pub(super) fn decode_file(bytes: &[u8]) -> Option<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    reader.limits(limits());
    reader.decode().ok()
}

fn read_image(path: &Path) -> Option<DynamicImage> {
    ImageFormat::from_path(path).ok()?;
    if crate::server_files::is_server_file(path) {
        let bytes = crate::server_files::read_shown(path, MAX_FILE_BYTES).ok()?;
        return decode_file(&bytes);
    }
    let found = std::fs::metadata(path).ok()?;
    if !found.is_file() || found.len() > MAX_FILE_BYTES {
        return None;
    }
    let mut reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    reader.limits(limits());
    reader.decode().ok()
}

pub(super) fn thumbnail(image: &DynamicImage) -> Image {
    let pixels = if image.width().max(image.height()) > PREVIEW_SIZE {
        image.thumbnail(PREVIEW_SIZE, PREVIEW_SIZE).into_rgba8()
    } else {
        image.to_rgba8()
    };
    Image::from_rgba8(SharedPixelBuffer::clone_from_slice(
        &pixels,
        pixels.width(),
        pixels.height(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_pixels_round_trip_through_a_stored_png() {
        let draft = encode(arboard::ImageData {
            width: 2,
            height: 1,
            bytes: vec![255, 0, 0, 255, 0, 255, 0, 255].into(),
        })
        .expect("encode clipboard pixels");
        let restored = preview(&draft.image).expect("decode stored screenshot");
        let expected = draft.preview.to_rgba8().expect("RGBA thumbnail");
        let actual = restored.to_rgba8().expect("RGBA thumbnail");
        assert_eq!(actual.as_bytes(), expected.as_bytes());
    }
}
