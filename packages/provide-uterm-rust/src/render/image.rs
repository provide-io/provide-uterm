// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Image-to-ANSI conversion with half-block characters.

use std::io::Cursor;

use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use image::{Rgba, RgbaImage};

use super::bmp::read_bmp;
use super::gif::each_screen;
use super::resample::resample;
use super::sgr::ColorMode;
use super::tiff::{each_page, is_packed_otherwise};
use crate::ansi::Rgb;

/// The reference's default width.
pub const DEFAULT_COLS: i64 = 80;
/// The reference's default height.
pub const DEFAULT_ROWS: i64 = 24;
/// Most terminal columns a frame is rendered to.
pub const MAX_RENDER_COLS: u32 = 1000;
/// Most terminal rows a frame is rendered to.
pub const MAX_RENDER_ROWS: u32 = 500;
/// Widest and tallest source image decoded, in pixels.
pub const MAX_IMAGE_DIMENSION: u32 = 8192;
/// Most bytes a decoder may allocate.
pub const MAX_IMAGE_ALLOC_BYTES: u64 = 256 * 1024 * 1024;
/// Most frames of an animation rendered.
pub const MAX_IMAGE_FRAMES: usize = 2000;
/// Most source pixels processed over all frames of an animation.
pub const MAX_IMAGE_PIXELS: u64 = 1 << 28;
/// Most characters of ANSI output over all frames.
pub const MAX_IMAGE_OUTPUT_CHARS: usize = 64 * 1024 * 1024;

/// Pixels under this alpha are drawn black: a terminal cell has no holes.
const OPAQUE_FROM: u8 = 128;

/// Errors from converting an image.
#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    /// The terminal size asked for is not one a frame is rendered to.
    #[error("size {cols}x{rows} is outside 1x1 to {MAX_RENDER_COLS}x{MAX_RENDER_ROWS}")]
    InvalidSize {
        /// Columns asked for.
        cols: i64,
        /// Rows asked for.
        rows: i64,
    },
    /// The data is no supported image, is damaged, or is too large.
    #[error(transparent)]
    Decode(#[from] image::ImageError),
    /// The file ends before the picture does.
    #[error("image is cut off")]
    CutOff,
    /// The file is not one of its kind, or of a kind that is not read.
    #[error("image is damaged")]
    Damaged,
    /// An animation without a frame.
    #[error("image has no frames")]
    NoFrames,
    /// The image passes [`MAX_IMAGE_FRAMES`], [`MAX_IMAGE_PIXELS`] or
    /// [`MAX_IMAGE_OUTPUT_CHARS`].
    #[error("image is too large")]
    TooLarge,
}

/// An image as terminal frames.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AnsiFrames {
    /// One ANSI string per image frame.
    pub frames: Vec<String>,
    /// The source's frames per second, 0 for a static image.
    pub fps: f64,
}

/// Renders one frame, two pixel rows per terminal row: a lower half block
/// (U+2584) with the bottom pixel as foreground and the top one as background.
///
/// An odd last pixel row is paired with black.
#[must_use]
pub fn render_frame(pixels: &RgbaImage, mode: ColorMode) -> String {
    let color = |x: u32, y: u32| match pixels.get_pixel_checked(x, y) {
        Some(&Rgba([r, g, b, a])) if a >= OPAQUE_FROM => Rgb { r, g, b },
        _ => Rgb { r: 0, g: 0, b: 0 },
    };
    let mut out = String::from("\x1b[H");
    for y in (0..pixels.height()).step_by(2) {
        let (mut colors, mut sgr) = (None, String::new());
        for x in 0..pixels.width() {
            let pair = (color(x, y + 1), color(x, y));
            if colors != Some(pair) {
                colors = Some(pair);
                // Distinct colors can quantize alike: only a new sequence is
                // written.
                let next = mode.sgr(pair.0, pair.1);
                if next != sgr {
                    out.push_str(&next);
                    sgr = next;
                }
            }
            out.push('\u{2584}');
        }
        out.push_str("\x1b[0m\r\n");
    }
    out
}

/// Accumulates frames within the output limits.
pub(super) struct Renderer {
    width: u32,
    height: u32,
    mode: ColorMode,
    frames: Vec<String>,
    pub(super) pixels: u64,
    pub(super) chars: usize,
}

impl Renderer {
    pub(super) const fn new(cols: u32, rows: u32, mode: ColorMode) -> Self {
        Self {
            width: cols,
            height: rows * 2,
            mode,
            frames: Vec::new(),
            pixels: 0,
            chars: 0,
        }
    }

    pub(super) fn push(&mut self, source: &RgbaImage) -> Result<(), ImageError> {
        self.pixels = self
            .pixels
            .saturating_add(u64::from(source.width()) * u64::from(source.height()));
        if self.frames.len() >= MAX_IMAGE_FRAMES || self.pixels > MAX_IMAGE_PIXELS {
            return Err(ImageError::TooLarge);
        }
        let frame = render_frame(&resample(source, self.width, self.height), self.mode);
        self.chars = self.chars.saturating_add(frame.chars().count());
        if self.chars > MAX_IMAGE_OUTPUT_CHARS {
            return Err(ImageError::TooLarge);
        }
        self.frames.push(frame);
        Ok(())
    }

    fn animation<'a>(
        mut self,
        decoder: impl AnimationDecoder<'a>,
    ) -> Result<AnsiFrames, ImageError> {
        let mut fps = 0.0;
        for frame in decoder.into_frames() {
            let frame = frame?;
            if self.frames.is_empty() {
                let (numerator, denominator) = frame.delay().numer_denom_ms();
                if numerator > 0 {
                    fps = 1000.0 * f64::from(denominator) / f64::from(numerator);
                }
            }
            self.push(frame.buffer())?;
        }
        self.finished(fps)
    }

    fn gif(mut self, data: &[u8]) -> Result<AnsiFrames, ImageError> {
        let delay = each_screen(data, |screen| self.push(screen))?;
        let fps = if delay > 0 {
            100.0 / f64::from(delay)
        } else {
            0.0
        };
        self.finished(fps)
    }

    fn finished(self, fps: f64) -> Result<AnsiFrames, ImageError> {
        if self.frames.is_empty() {
            return Err(ImageError::NoFrames);
        }
        Ok(AnsiFrames {
            frames: self.frames,
            fps,
        })
    }

    fn still(mut self, image: &RgbaImage) -> Result<AnsiFrames, ImageError> {
        self.push(image)?;
        Ok(AnsiFrames {
            frames: self.frames,
            fps: 0.0,
        })
    }
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC_BYTES);
    limits
}

/// Whether an animated PNG has a picture for whoever shows no animation. The
/// reference takes it for the first frame.
fn has_picture_of_its_own(data: &[u8]) -> bool {
    const SIGNATURE: usize = 8;
    const AROUND: usize = 12; // length, name and checksum
    let mut rest = data.get(SIGNATURE..).unwrap_or_default();
    while let [a, b, c, d, name @ ..] = rest {
        if name.starts_with(b"IDAT") || name.starts_with(b"fcTL") {
            return name.starts_with(b"I");
        }
        let length = usize::try_from(u32::from_be_bytes([*a, *b, *c, *d])).unwrap_or(usize::MAX);
        rest = rest
            .get(length.saturating_add(AROUND)..)
            .unwrap_or_default();
    }
    false
}

/// Whether the scans of a JPEG end where it says so. The decoder fills up what is
/// missing with grey.
fn is_whole_jpeg(data: &[u8]) -> bool {
    const START_OF_SCAN: u8 = 0xda;
    const END: [u8; 2] = [0xff, 0xd9];
    let mut rest = data.get(2..).unwrap_or_default();
    // Past what comes before the first scan: a small picture in it has an end too.
    while let [0xff, marker, after @ ..] = rest {
        rest = match (marker, after) {
            (0xff, _) => rest.get(1..).unwrap_or_default(),
            (&START_OF_SCAN, _) => return after.windows(END.len()).any(|pair| pair == END),
            (_, [high, low, ..]) => {
                let length = usize::from(u16::from_be_bytes([*high, *low]));
                after.get(length.max(2)..).unwrap_or_default()
            }
            _ => return false,
        };
    }
    // Nothing that is known here: the decoder has the word.
    true
}

/// Whether a WebP is as long as it says.
fn is_whole_webp(data: &[u8]) -> bool {
    const HEAD: usize = 8;
    let said = data.get(4..HEAD).and_then(|bytes| bytes.try_into().ok());
    let said = said.map(u32::from_le_bytes).map(usize::try_from);
    said.is_some_and(|said| said.is_ok_and(|said| data.len().saturating_sub(HEAD) >= said))
}

/// Converts PNG, APNG, JPEG, GIF, WebP, BMP or TIFF bytes to ANSI frames of
/// `cols` by `rows` terminal cells, two pixel rows to a cell. An animation
/// yields one frame per image frame.
///
/// PNG, GIF, BMP and TIFF come out as the reference has them, but for a TIFF in YCbCr
/// or Lab colors, which is refused. JPEG and WebP may differ by a rounding of their
/// decoders.
///
/// # Errors
///
/// [`ImageError`] for a size outside 1..=[`MAX_RENDER_COLS`] by
/// 1..=[`MAX_RENDER_ROWS`], for data that does not decode, and for an image or
/// animation past the limits of this module.
pub fn image_to_ansi_frames(
    data: &[u8],
    cols: i64,
    rows: i64,
    mode: ColorMode,
) -> Result<AnsiFrames, ImageError> {
    let within = |n: i64, max: u32| u32::try_from(n).ok().filter(|n| (1..=max).contains(n));
    let (Some(width), Some(height)) =
        (within(cols, MAX_RENDER_COLS), within(rows, MAX_RENDER_ROWS))
    else {
        return Err(ImageError::InvalidSize { cols, rows });
    };
    let mut renderer = Renderer::new(width, height, mode);

    let mut reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .map_err(image::ImageError::from)?;
    reader.limits(limits());
    match reader.format() {
        Some(ImageFormat::Gif) => renderer.gif(data),
        Some(ImageFormat::Png) => {
            let png = || PngDecoder::with_limits(Cursor::new(data), limits());
            let decoder = png()?;
            if decoder.is_apng()? {
                if has_picture_of_its_own(data) {
                    renderer.push(&DynamicImage::from_decoder(png()?)?.into_rgba8())?;
                }
                renderer.animation(decoder.apng()?)
            } else {
                renderer.still(&DynamicImage::from_decoder(decoder)?.into_rgba8())
            }
        }
        Some(ImageFormat::Bmp) => renderer.still(&read_bmp(data)?),
        Some(ImageFormat::Tiff) if !is_packed_otherwise(data) => {
            each_page(data, |page| renderer.push(page))?;
            renderer.finished(0.0)
        }
        Some(ImageFormat::Jpeg) if !is_whole_jpeg(data) => Err(ImageError::CutOff),
        Some(ImageFormat::WebP) if !is_whole_webp(data) => Err(ImageError::CutOff),
        Some(ImageFormat::WebP) => {
            let mut decoder = WebPDecoder::new(Cursor::new(data))?;
            decoder.set_limits(limits())?;
            if decoder.has_animation() {
                renderer.animation(decoder)
            } else {
                renderer.still(&DynamicImage::from_decoder(decoder)?.into_rgba8())
            }
        }
        _ => renderer.still(&reader.decode()?.into_rgba8()),
    }
}
