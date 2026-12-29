// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading the pages of a TIFF, with what Pillow reads of it and what it refuses.
//!
//! The kinds that scanners and picture programs write: grey, colors, CMYK and a
//! palette, with and without opacity, of 1 to 16 bits, in strips or tiles, as they
//! are or packed by LZW, deflate or `PackBits`. What a page says of itself is read
//! first, and no more is unpacked than its size asks for. A fax or a JPEG in a TIFF
//! is left to the decoder of the `image` crate, which does not know most of the
//! others.

use std::collections::HashMap;
use std::io::Read as _;

use flate2::read::ZlibDecoder;
use image::{Rgba, RgbaImage};
use weezl::{decode::Decoder, BitOrder};

use super::image::{
    ImageError, MAX_IMAGE_ALLOC_BYTES, MAX_IMAGE_DIMENSION, MAX_IMAGE_FRAMES, MAX_IMAGE_PIXELS,
};
use super::packed::{eight, sample, Numbers};
use super::resample::weakened;

/// The numbers of what a page says of itself.
mod tag {
    pub(super) const WIDTH: usize = 256;
    pub(super) const HEIGHT: usize = 257;
    pub(super) const DEPTHS: usize = 258;
    pub(super) const COMPRESSION: usize = 259;
    pub(super) const KIND: usize = 262;
    pub(super) const FILL_ORDER: usize = 266;
    pub(super) const STRIPS: usize = 273;
    pub(super) const ORIENTATION: usize = 274;
    pub(super) const CHANNELS: usize = 277;
    pub(super) const ROWS_PER_STRIP: usize = 278;
    pub(super) const STRIP_LENGTHS: usize = 279;
    pub(super) const PLANES: usize = 284;
    pub(super) const PREDICTOR: usize = 317;
    pub(super) const COLORS: usize = 320;
    pub(super) const TILE_WIDTH: usize = 322;
    pub(super) const TILE_HEIGHT: usize = 323;
    pub(super) const TILES: usize = 324;
    pub(super) const TILE_LENGTHS: usize = 325;
    pub(super) const EXTRAS: usize = 338;
    pub(super) const FORMATS: usize = 339;
}

const AS_IT_IS: usize = 1;
const LZW: usize = 5;
const DEFLATE: [usize; 2] = [8, 32946];
const PACK_BITS: usize = 32773;
/// Three kinds of fax, and two of JPEG.
const PACKED_OTHERWISE: [usize; 5] = [2, 3, 4, 6, 7];

const WHITE_IS_ZERO: usize = 0;
const BLACK_IS_ZERO: usize = 1;
const RGB: usize = 2;
const PALETTE: usize = 3;
const CMYK: usize = 5;

/// What a number besides the colors is: nothing known, or opacity by which they are
/// multiplied, or are not.
const NOTHING: usize = 0;
const MULTIPLIED: usize = 1;
const OPACITY: usize = 2;

/// The most numbers of a pixel: three colors, and three others.
const MOST_CHANNELS: usize = 6;
const ENTRY: usize = 12;
/// The most bytes unpacked for all pages: four for each pixel that is drawn.
const MAX_UNPACKED_BYTES: u64 = 4 * MAX_IMAGE_PIXELS;

/// Reads what a file says of its pages, and no more in all than the file is large:
/// pages may share what they say.
struct Fields<'a> {
    file: Numbers<'a>,
    entries: HashMap<usize, usize>,
    left: usize,
}

impl<'a> Fields<'a> {
    fn new(data: &'a [u8]) -> Self {
        let is_little = data.first() == Some(&b'I');
        Self {
            file: Numbers { data, is_little },
            entries: HashMap::new(),
            left: data.len(),
        }
    }

    /// Goes to the page at `at`, and says where the next one is.
    fn open(&mut self, at: usize) -> Result<usize, ImageError> {
        let count = self.file.short(at)?;
        self.take(ENTRY * count)?;
        self.entries.clear();
        for entry in (at + 2..).step_by(ENTRY).take(count) {
            self.entries.insert(self.file.short(entry)?, entry);
        }
        self.file.long(at + 2 + ENTRY * count)
    }

    /// The numbers that the page has under `tag`.
    fn read(&mut self, tag: usize) -> Result<Option<Vec<usize>>, ImageError> {
        let Some(entry) = self.entries.get(&tag).copied() else {
            return Ok(None);
        };
        let size = match self.file.short(entry + 2)? {
            1 => 1,
            3 => 2,
            4 => 4,
            _ => return Err(ImageError::Damaged), // no other has a meaning here
        };
        let length = self.file.long(entry + 4)?;
        let bytes = length.saturating_mul(size);
        let from = if bytes > 4 {
            self.take(bytes)?;
            self.file.long(entry + 8)?
        } else {
            entry + 8
        };
        let places = (0..length).map(|i| from + i * size);
        let numbers = places.map(|place| self.file.read(place, size));
        numbers.collect::<Result<_, _>>().map(Some)
    }

    /// The first number that the page has under `tag`.
    fn one(&mut self, tag: usize, unsaid: usize) -> Result<usize, ImageError> {
        let numbers = self.read(tag)?;
        Ok(numbers
            .and_then(|all| all.first().copied())
            .unwrap_or(unsaid))
    }

    fn take(&mut self, bytes: usize) -> Result<(), ImageError> {
        self.left = self.left.checked_sub(bytes).ok_or(ImageError::Damaged)?;
        Ok(())
    }
}

/// One page, not decoded yet.
struct Page {
    /// How wide and high it is stored.
    across: usize,
    down: usize,
    /// Which of its corners is the first one.
    orientation: usize,
    depth: usize,
    channels: usize,
    kind: usize,
    /// What the first number after the colors is, if there is one.
    extra: Option<usize>,
    /// Red, green and blue of each numbered color, all the red ones first.
    colors: Vec<usize>,
    compression: usize,
    /// Whether each number is written as its difference to the one before.
    differences: bool,
    /// Whether the bits of a byte begin with the least one.
    backwards: bool,
    is_little: bool,
    /// Whether each number of the pixels has parts of its own.
    planes: bool,
    /// Whether the parts are tiles, and not strips.
    tiled: bool,
    part_width: usize,
    part_height: usize,
    /// Where each part begins in the file, and how many bytes it has.
    places: Vec<usize>,
    lengths: Vec<usize>,
}

/// How many numbers are the color of a pixel.
const fn colors_of(kind: usize) -> usize {
    match kind {
        RGB => 3,
        CMYK => 4,
        _ => 1,
    }
}

impl Page {
    fn of(fields: &mut Fields<'_>) -> Result<Self, ImageError> {
        let (across, down) = (fields.one(tag::WIDTH, 0)?, fields.one(tag::HEIGHT, 0)?);
        let kind = fields.one(tag::KIND, WHITE_IS_ZERO)?;
        let compression = fields.one(tag::COMPRESSION, AS_IT_IS)?;
        let is_packed = compression == LZW || DEFLATE.contains(&compression);
        if !is_packed && ![AS_IT_IS, PACK_BITS].contains(&compression) {
            return Err(ImageError::Damaged);
        }
        let channels = fields.one(tag::CHANNELS, 1)?;
        let depths = fields.read(tag::DEPTHS)?.unwrap_or_else(|| vec![1]);
        let depth = depths.first().copied().unwrap_or_default();
        let extras = fields.read(tag::EXTRAS)?.unwrap_or_default();
        let known: &[usize] = match kind {
            RGB | CMYK => &[8, 16],
            PALETTE => &[1, 2, 4, 8],
            WHITE_IS_ZERO | BLACK_IS_ZERO => &[1, 2, 4, 8, 16],
            _ => &[],
        };
        let is_even = depths.iter().take(channels).all(|other| *other == depth)
            && fields.one(tag::FORMATS, 1)? == 1;
        // Opacity is sometimes there without a word on what it is.
        let is_said = channels == colors_of(kind) + extras.len();
        let is_unsaid = !is_said && kind == RGB && channels == 4;
        let extra = if is_said {
            extras.first().copied()
        } else {
            is_unsaid.then_some(OPACITY)
        };
        if !(is_even && known.contains(&depth) && channels <= MOST_CHANNELS)
            || !(is_said || is_unsaid)
            || (extra == Some(MULTIPLIED) && kind != RGB)
            || (extra.unwrap_or(NOTHING) != NOTHING && kind == CMYK)
        {
            return Err(ImageError::Damaged);
        }

        let tiles = fields.read(tag::TILES)?;
        let tiled = tiles.is_some();
        let (part_width, part_height) = if tiled {
            let width = fields.one(tag::TILE_WIDTH, 0)?;
            (width, fields.one(tag::TILE_HEIGHT, 0)?)
        } else {
            (across, fields.one(tag::ROWS_PER_STRIP, down)?.min(down))
        };
        // Parts of no size are endlessly many, or no number at all.
        if [across, down, part_width, part_height].contains(&0) {
            return Err(ImageError::Damaged);
        }
        if across.max(down) > usize::try_from(MAX_IMAGE_DIMENSION).unwrap_or(usize::MAX) {
            return Err(ImageError::TooLarge);
        }
        let planes = fields.one(tag::PLANES, 1)? == 2;
        let places = match tiles {
            Some(tiles) => tiles,
            None => fields.read(tag::STRIPS)?.unwrap_or_default(),
        };
        let lengths = if tiled {
            tag::TILE_LENGTHS
        } else {
            tag::STRIP_LENGTHS
        };
        let page = Self {
            across,
            down,
            orientation: fields.one(tag::ORIENTATION, 1)?,
            depth,
            channels,
            kind,
            extra,
            colors: fields.read(tag::COLORS)?.unwrap_or_default(),
            compression,
            differences: is_packed && fields.one(tag::PREDICTOR, 1)? == 2,
            backwards: fields.one(tag::FILL_ORDER, 1)? == 2,
            is_little: fields.file.is_little,
            planes,
            tiled,
            part_width,
            part_height,
            places,
            lengths: fields.read(lengths)?.unwrap_or_default(),
        };
        if page.places.len() < page.parts() * page.layers() {
            return Err(ImageError::Damaged);
        }
        if page.part_cost() > MAX_IMAGE_ALLOC_BYTES {
            return Err(ImageError::TooLarge);
        }
        Ok(page)
    }

    /// The bytes of a part, unpacked. A tile may be larger than the page.
    fn part_cost(&self) -> u64 {
        let bytes = self.row_length().saturating_mul(self.part_height);
        u64::try_from(bytes.saturating_mul(self.layers())).unwrap_or(u64::MAX)
    }

    /// How many parts are beside each other.
    const fn columns(&self) -> usize {
        self.across.div_ceil(self.part_width)
    }

    /// How many parts the page has.
    const fn parts(&self) -> usize {
        self.columns() * self.down.div_ceil(self.part_height)
    }

    /// How many times it has them.
    const fn layers(&self) -> usize {
        if self.planes {
            self.channels
        } else {
            1
        }
    }

    /// How many numbers a row of a part has for each pixel.
    const fn step(&self) -> usize {
        if self.planes {
            1
        } else {
            self.channels
        }
    }

    /// The bytes of a row of a part.
    const fn row_length(&self) -> usize {
        let numbers = self.part_width.saturating_mul(self.step());
        numbers.saturating_mul(self.depth).div_ceil(8)
    }

    /// How large it is once it is turned the right way.
    const fn size(&self) -> (usize, usize) {
        match self.orientation {
            5..=8 => (self.down, self.across),
            _ => (self.across, self.down),
        }
    }

    /// Where the pixel that is stored at `x` and `y` is seen.
    const fn seen_at(&self, x: usize, y: usize) -> (usize, usize) {
        let (right, bottom) = (self.across - 1 - x, self.down - 1 - y);
        match self.orientation {
            2 => (right, y),
            3 => (right, bottom),
            4 => (x, bottom),
            5 => (y, x),
            6 => (bottom, x),
            7 => (bottom, right),
            8 => (y, right),
            _ => (x, y),
        }
    }

    /// The first `length` bytes that a part of the file holds.
    fn unpack(&self, packed: &[u8], length: usize) -> Result<Vec<u8>, ImageError> {
        let turned: Vec<u8>;
        let packed = if self.backwards {
            turned = packed.iter().map(|byte| byte.reverse_bits()).collect();
            &turned
        } else {
            packed
        };
        let mut out = vec![0; length];
        match self.compression {
            AS_IT_IS => out.copy_from_slice(packed.get(..length).ok_or(ImageError::CutOff)?),
            PACK_BITS => unpack_bits(packed, &mut out)?,
            LZW => {
                let mut decoder = Decoder::with_tiff_size_switch(BitOrder::Msb, 8);
                let (mut read, mut written) = (0, 0);
                while written < length {
                    let packed = packed.get(read..).unwrap_or_default();
                    let done = decoder.decode_bytes(packed, &mut out[written..]);
                    let is_going_on = matches!(done.status, Ok(weezl::LzwStatus::Ok));
                    read += done.consumed_in;
                    written += done.consumed_out;
                    let is_stuck = done.consumed_in + done.consumed_out == 0;
                    if written < length && (is_stuck || !is_going_on) {
                        return Err(ImageError::CutOff);
                    }
                }
            }
            _ => {
                let read = ZlibDecoder::new(packed).read_exact(&mut out);
                read.map_err(|_| ImageError::CutOff)?;
            }
        }
        Ok(out)
    }

    /// Turns the numbers of a row the way [`sample`] reads them, and what is written
    /// as differences into sums.
    fn restore(&self, row: &mut [u8]) -> Result<(), ImageError> {
        let is_wide = self.depth == 16;
        if is_wide && self.is_little {
            for pair in row.as_chunks_mut::<2>().0 {
                pair.reverse();
            }
        }
        if !self.differences {
            return Ok(());
        }
        if self.depth < 8 {
            return Err(ImageError::Damaged);
        }
        for i in self.step()..row.len() * 8 / self.depth {
            let sum = sample(row, i, self.depth) + sample(row, i - self.step(), self.depth);
            let [.., high, low] = sum.to_be_bytes();
            if is_wide {
                (row[2 * i], row[2 * i + 1]) = (high, low);
            } else {
                row[i] = low;
            }
        }
        Ok(())
    }

    /// The pixel whose first number is number `first` of a row of each layer.
    fn pixel(&self, rows: &[&[u8]], first: usize) -> Rgba<u8> {
        let most = (1 << self.depth) - 1;
        let number = |channel: usize| {
            let (layer, index) = if self.planes {
                (channel, first)
            } else {
                (0, first + channel)
            };
            let row = rows.get(layer).copied().unwrap_or_default();
            sample(row, index, self.depth)
        };
        // Of a number of sixteen bits it is the greater half.
        let of_eight = |number: usize| match self.depth {
            16 => u8::try_from(number >> 8).unwrap_or(u8::MAX),
            _ => eight(number, most),
        };
        let opacity = match self.extra {
            None | Some(NOTHING) => u8::MAX,
            Some(_) => of_eight(number(colors_of(self.kind))),
        };
        let mut color = match self.kind {
            RGB => [0, 1, 2].map(|channel| of_eight(number(channel))),
            PALETTE => [0, 1, 2].map(|part| {
                let color = self.colors.get(number(0) + (part << self.depth));
                color.map_or(0, |color| u8::try_from(color >> 8).unwrap_or(u8::MAX))
            }),
            CMYK => {
                let white = u8::MAX - of_eight(number(3));
                [0, 1, 2].map(|channel| {
                    let ink = weakened(of_eight(number(channel)).into(), white.into());
                    white.saturating_sub(u8::try_from(ink).unwrap_or(u8::MAX))
                })
            }
            WHITE_IS_ZERO => [of_eight(most - number(0)); 3],
            _ => [of_eight(number(0)); 3],
        };
        if self.extra == Some(MULTIPLIED) && opacity != 0 {
            let whole = |number: u8| 255 * u16::from(number) / u16::from(opacity);
            color = color.map(|number| u8::try_from(whole(number)).unwrap_or(u8::MAX));
        }
        let [red, green, blue] = color;
        Rgba([red, green, blue, opacity])
    }

    fn decode(&self, file: &[u8]) -> Result<RgbaImage, ImageError> {
        let side = |n: usize| u32::try_from(n).map_err(|_| ImageError::TooLarge);
        let (width, height) = self.size();
        let mut out = RgbaImage::new(side(width)?, side(height)?);
        let length = self.row_length();
        for part in 0..self.parts() {
            let left = part % self.columns() * self.part_width;
            let top = part / self.columns() * self.part_height;
            // The last strip has only the rows that are left. A tile that is packed is
            // always whole.
            let is_whole = self.tiled && self.compression != AS_IT_IS;
            let seen = self.part_height.min(self.down - top);
            let rows = if is_whole { self.part_height } else { seen };
            let mut layers = Vec::new();
            for number in (part..).step_by(self.parts()).take(self.layers()) {
                let start = self.places.get(number).copied().unwrap_or(usize::MAX);
                let packed = file.get(start..).unwrap_or_default();
                // What is not packed is as long as it has to be, whatever is said of it.
                let said = self.lengths.get(number).copied();
                let said = said.filter(|_| self.compression != AS_IT_IS);
                let packed = said.and_then(|said| packed.get(..said)).unwrap_or(packed);
                let mut layer = self.unpack(packed, length * rows)?;
                for row in layer.chunks_exact_mut(length).take(seen) {
                    self.restore(row)?;
                }
                layers.push(layer);
            }
            for y in 0..seen {
                let rows: Vec<&[u8]> = layers
                    .iter()
                    .filter_map(|layer| layer.get(y * length..(y + 1) * length))
                    .collect();
                for x in 0..self.part_width.min(self.across - left) {
                    let (right, below) = self.seen_at(left + x, top + y);
                    let pixel = self.pixel(&rows, x * self.step());
                    out.put_pixel(side(right)?, side(below)?, pixel);
                }
            }
        }
        Ok(out)
    }
}

/// Undoes `PackBits`, until `out` is full.
fn unpack_bits(packed: &[u8], out: &mut [u8]) -> Result<(), ImageError> {
    let (mut packed, mut written) = (packed.iter(), 0);
    while written < out.len() {
        let head = *packed.next().ok_or(ImageError::CutOff)?;
        let left = out.len() - written;
        match usize::from(head) {
            head @ 0..=127 => {
                let length = left.min(head + 1);
                for to in &mut out[written..written + length] {
                    *to = *packed.next().ok_or(ImageError::CutOff)?;
                }
                written += length;
            }
            128 => {}
            head => {
                let length = left.min(257 - head);
                let same = *packed.next().ok_or(ImageError::CutOff)?;
                out[written..written + length].fill(same);
                written += length;
            }
        }
    }
    Ok(())
}

/// Whether the first page of a file is a fax or a JPEG.
pub(super) fn is_packed_otherwise(data: &[u8]) -> bool {
    let mut fields = Fields::new(data);
    let first = fields.file.long(4);
    let opened = first.and_then(|first| fields.open(first));
    let packed = opened.and_then(|_| fields.one(tag::COMPRESSION, AS_IT_IS));
    packed.is_ok_and(|packed| PACKED_OTHERWISE.contains(&packed))
}

/// Gives `show` each page. All of them are looked at before the first is decoded.
pub(super) fn each_page(
    data: &[u8],
    mut show: impl FnMut(&RgbaImage) -> Result<(), ImageError>,
) -> Result<(), ImageError> {
    let mut fields = Fields::new(data);
    let (mut seen, mut pages) = (Vec::new(), Vec::new());
    let mut at = fields.file.long(4)?;
    let mut cost = 0_u64;
    // A page that comes a second time is the end, too.
    while at != 0 && !seen.contains(&at) {
        if seen.len() >= MAX_IMAGE_FRAMES {
            return Err(ImageError::TooLarge);
        }
        seen.push(at);
        let next = fields.open(at)?;
        let page = Page::of(&mut fields)?;
        let parts = u64::try_from(page.parts()).unwrap_or(u64::MAX);
        cost = cost.saturating_add(page.part_cost().saturating_mul(parts));
        if cost > MAX_UNPACKED_BYTES {
            return Err(ImageError::TooLarge);
        }
        pages.push(page);
        at = next;
    }
    pages.iter().try_for_each(|page| show(&page.decode(data)?))
}
