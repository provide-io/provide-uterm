// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a page of a TIFF says of itself, and how much of it is unpacked.

use ::image::RgbaImage;

use crate::render::tiff::each_page;
use crate::render::ImageError;

const BYTE: u16 = 1;
const SHORT: u16 = 3;
const LONG: u16 = 4;

/// What a page says, by its tags.
type Tags = Vec<(u16, u16, Vec<u32>)>;
/// One of them, for a page.
type Said<'a> = (u16, u16, &'a [u32]);

/// A page of 2 x 2 grey pixels with a byte each, in one strip, but for `other`.
fn grey_but(other: &[Said<'_>]) -> Tags {
    let mut tags: Tags = [
        (256, SHORT, 2),
        (257, SHORT, 2),
        (258, SHORT, 8),
        (262, SHORT, 1),
        (273, LONG, 0),
        (278, SHORT, 2),
        (279, LONG, 4),
    ]
    .map(|(tag, kind, value)| (tag, kind, vec![value]))
    .to_vec();
    for (tag, kind, values) in other {
        tags.retain(|(known, ..)| known != tag);
        if !values.is_empty() {
            tags.push((*tag, *kind, values.to_vec()));
        }
    }
    tags
}

/// The file of these pages, each with `strips` behind it.
fn file(pages: &[Tags], strips: &[u8]) -> Vec<u8> {
    let mut data = b"II*\0\x08\0\0\0".to_vec();
    for (number, tags) in pages.iter().enumerate() {
        let bytes = |kind: u16, values: &[u32]| -> Vec<u8> {
            let size = if kind == LONG { 4 } else { 2 };
            let whole = values.iter().map(|value| value.to_le_bytes());
            whole.flat_map(|value| value[..size].to_vec()).collect()
        };
        let mut free = data.len() + 2 + 12 * tags.len() + 4;
        let far = |(_, kind, values): &(u16, u16, Vec<u32>)| {
            Some(bytes(*kind, values).len()).filter(|length| *length > 4)
        };
        let first_strip = free + tags.iter().filter_map(far).sum::<usize>();
        let mut behind = Vec::new();
        data.extend(u16::try_from(tags.len()).unwrap().to_le_bytes());
        for (tag, kind, values) in tags {
            let mut values = values.clone();
            if [273, 324].contains(tag) {
                for value in &mut values {
                    *value += u32::try_from(first_strip).unwrap();
                }
            }
            data.extend(tag.to_le_bytes());
            data.extend(kind.to_le_bytes());
            data.extend(u32::try_from(values.len()).unwrap().to_le_bytes());
            let mut written = bytes(*kind, &values);
            if written.len() > 4 {
                data.extend(u32::try_from(free).unwrap().to_le_bytes());
                free += written.len();
                behind.extend(written);
            } else {
                written.resize(4, 0);
                data.extend(written);
            }
        }
        let end = first_strip + strips.len();
        let next = if number + 1 < pages.len() { end } else { 0 };
        data.extend(u32::try_from(next).unwrap().to_le_bytes());
        data.extend(behind);
        data.extend(strips);
    }
    data
}

fn read(data: &[u8]) -> Result<Vec<Vec<u8>>, ImageError> {
    let mut pages = Vec::new();
    each_page(data, |page: &RgbaImage| {
        pages.push(page.as_raw().clone());
        Ok(())
    })?;
    Ok(pages)
}

fn page(tags: Tags, strips: &[u8]) -> Result<Vec<Vec<u8>>, ImageError> {
    read(&file(&[tags], strips))
}

fn grey(values: &[u8]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| [*value, *value, *value, 255])
        .collect()
}

/// Three numbers for a pixel, each in a strip of its own.
const PLANES: [Said<'static>; 3] = [(262, SHORT, &[2]), (277, SHORT, &[3]), (284, SHORT, &[2])];

#[test]
fn what_a_page_says_of_itself() {
    let read = |other: &[Said<'_>], strips: &[u8]| page(grey_but(other), strips).unwrap().concat();
    let four = [1, 2, 3, 4];
    assert_eq!(read(&[], &four), grey(&four));
    // Beyond the numbers of a pixel nothing counts, and neither do differences that
    // are not packed.
    assert_eq!(read(&[(258, SHORT, &[8, 1])], &four), grey(&four));
    assert_eq!(read(&[(317, SHORT, &[2])], &four), grey(&four));
    let packed: [Said<'_>; 3] = [
        (259, SHORT, &[32773]),
        (279, LONG, &[5]),
        (317, SHORT, &[2]),
    ];
    assert_eq!(read(&packed, &[3, 1, 2, 3, 4]), grey(&four));
    // How long the strips are may be left out, and what is in a strip is read as far
    // as it is seen.
    assert_eq!(
        read(
            &[(259, SHORT, &[32773]), (279, LONG, &[])],
            &[3, 9, 8, 7, 6]
        ),
        grey(&[9, 8, 7, 6])
    );
    assert_eq!(read(&[(278, SHORT, &[9])], &four), grey(&four));
    // A number of one byte is the first of the four that there is room for.
    assert_eq!(read(&[(257, BYTE, &[2 + 9 * 256])], &four), grey(&four));
    // Black for a color that the palette lacks.
    let palette: [Said<'_>; 2] = [(262, SHORT, &[3]), (320, SHORT, &[0x1200, 0x3400])];
    let red = [0x12, 0, 0, 255, 0x34, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255];
    assert_eq!(read(&palette, &[0, 1, 2, 255]), red);
    // Colors multiplied by their opacity; those of a pixel that is not seen are kept.
    let multiplied: [Said<'_>; 5] = [
        (258, SHORT, &[8, 8, 8, 8]),
        (262, SHORT, &[2]),
        (277, SHORT, &[4]),
        (279, LONG, &[16]),
        (338, SHORT, &[1]),
    ];
    let strips = [
        10, 20, 30, 0, 10, 20, 30, 255, 10, 20, 30, 100, 10, 200, 30, 100,
    ];
    let whole = [
        10, 20, 30, 0, 10, 20, 30, 255, 25, 51, 76, 100, 25, 255, 76, 100,
    ];
    assert_eq!(read(&multiplied, &strips), whole);
}

#[test]
fn pages_that_are_refused() {
    let planes = |depths: &'static [u32]| [&PLANES[..], &[(258, SHORT, depths)]].concat();
    let cases: [(&str, Vec<Said<'_>>); 16] = [
        ("strips without a row", vec![(278, SHORT, &[0])]),
        ("a strip too few", vec![(278, SHORT, &[1])]),
        (
            "tiles without a width",
            vec![(323, SHORT, &[2]), (324, LONG, &[0]), (325, LONG, &[4])],
        ),
        (
            "tiles without a height",
            vec![(322, SHORT, &[2]), (324, LONG, &[0]), (325, LONG, &[4])],
        ),
        ("a strip too few for its planes", planes(&[8, 8, 8])),
        ("numbers of different sizes", planes(&[8, 8, 4])),
        (
            "four numbers of a grey pixel, unsaid",
            vec![(277, SHORT, &[4])],
        ),
        ("no width", vec![(256, SHORT, &[0])]),
        ("no strips", vec![(273, LONG, &[])]),
        ("a width of an unknown type", vec![(256, 12, &[2])]),
        ("a compression that nobody knows", vec![(259, SHORT, &[9])]),
        (
            "seven numbers for a pixel",
            vec![(277, SHORT, &[7]), (338, SHORT, &[0; 6])],
        ),
        (
            "grey multiplied by its opacity",
            vec![(277, SHORT, &[2]), (338, SHORT, &[1])],
        ),
        (
            "inks with opacity",
            vec![
                (262, SHORT, &[5]),
                (277, SHORT, &[5]),
                (258, SHORT, &[8; 5]),
                (338, SHORT, &[2]),
            ],
        ),
        (
            "differences of less than a byte",
            vec![
                (258, SHORT, &[4]),
                (259, SHORT, &[8]),
                (279, LONG, &[]),
                (317, SHORT, &[2]),
            ],
        ),
        (
            "numbers that are no whole ones",
            vec![(258, SHORT, &[16]), (339, SHORT, &[3])],
        ),
    ];
    // Two bytes of zero, deflated.
    let strips = [0x78, 0x9c, 0x63, 0x60, 0, 0, 0, 2, 0, 1];
    for (name, other) in cases {
        let read = page(grey_but(&other), &strips);
        assert!(matches!(read, Err(ImageError::Damaged)), "{name}: {read:?}");
    }
    let past_the_end = page(grey_but(&[(273, LONG, &[1])]), &[1, 2, 3, 4]);
    assert!(
        matches!(past_the_end, Err(ImageError::CutOff)),
        "{past_the_end:?}"
    );
}

#[test]
fn numbers_of_sixteen_bits_and_in_planes() {
    let tags = grey_but(
        &[
            &PLANES[..],
            &[
                (258, SHORT, &[16; 3]),
                (273, LONG, &[0, 8, 16]),
                (279, LONG, &[8, 8, 8]),
            ],
        ]
        .concat(),
    );
    let strips: Vec<u8> = (1..=3)
        .flat_map(|plane| [0, 16 * plane, 0, plane, 0, 0, 0, 255])
        .collect();
    let want = [
        16, 32, 48, 255, 1, 2, 3, 255, 0, 0, 0, 255, 255, 255, 255, 255,
    ];
    assert_eq!(page(tags, &strips).unwrap(), [want]);
}

/// All tiles of the first plane come before those of the next. A tile may be higher
/// than the page, and is read as far as it is seen unless it is packed.
#[test]
fn tiles() {
    let tiles: [Said<'_>; 6] = [
        (257, SHORT, &[1]),
        (258, SHORT, &[8, 8, 8]),
        (322, SHORT, &[1]),
        (323, SHORT, &[1]),
        (324, LONG, &[0, 1, 2, 3, 4, 5]),
        (325, LONG, &[1; 6]),
    ];
    let tags = grey_but(&[&PLANES[..], &tiles].concat());
    assert_eq!(
        page(tags, &[1, 2, 3, 4, 5, 6]).unwrap(),
        [[1, 3, 5, 255, 2, 4, 6, 255]]
    );

    let tile = |other: &[Said<'_>]| {
        let tile: [Said<'_>; 4] = [
            (322, SHORT, &[2]),
            (323, SHORT, &[3]),
            (324, LONG, &[0]),
            (325, LONG, &[7]),
        ];
        grey_but(&[&tile[..], other].concat())
    };
    let turned = page(tile(&[(274, SHORT, &[5])]), &[1, 2, 3, 4, 5, 6]);
    assert_eq!(turned.unwrap(), [grey(&[1, 3, 2, 4])]);
    assert_eq!(
        page(tile(&[]), &[1, 2, 3, 4]).unwrap(),
        [grey(&[1, 2, 3, 4])]
    );
    let packed = |strips: &[u8]| page(tile(&[(259, SHORT, &[32773])]), strips);
    assert_eq!(
        packed(&[5, 1, 2, 3, 4, 5, 6]).unwrap(),
        [grey(&[1, 2, 3, 4])]
    );
    assert!(matches!(packed(&[3, 1, 2, 3, 4]), Err(ImageError::CutOff)));
    assert!(matches!(
        page(tile(&[]), &[1, 2, 3]),
        Err(ImageError::CutOff)
    ));
}

#[test]
fn pages_that_follow() {
    let two = file(
        &[grey_but(&[(274, SHORT, &[3])]), grey_but(&[])],
        &[1, 2, 3, 4],
    );
    assert_eq!(
        read(&two).unwrap(),
        [grey(&[4, 3, 2, 1]), grey(&[1, 2, 3, 4])]
    );
    // One that comes a second time is the end, too.
    let mut again = file(&[grey_but(&[])], &[1, 2, 3, 4]);
    let next = 8 + 2 + 12 * 7;
    again[next] = 8;
    assert_eq!(read(&again).unwrap().len(), 1);
}

/// What pages say is read as often as the file is large, whoever shares it.
#[test]
fn no_more_is_read_than_the_file_has() {
    let colors: Vec<u32> = (0..200).collect();
    let mut tags = grey_but(&[]);
    tags.push((320, SHORT, colors));
    let mut data = file(&[tags], &[1, 2, 3, 4]);
    let entry = 8 + 2 + 12 * 7;
    let left = u32::try_from((data.len() - 12 * 8) / 2).unwrap();
    data[entry + 8..entry + 12].fill(0);
    data[entry + 4..entry + 8].copy_from_slice(&left.to_le_bytes());
    assert_eq!(read(&data).unwrap().len(), 1);
    data[entry + 4..entry + 8].copy_from_slice(&(left + 1).to_le_bytes());
    assert!(matches!(read(&data), Err(ImageError::Damaged)));
}

/// Refused by what it says, before anything is unpacked.
#[test]
fn what_takes_too_much() {
    const SIDE: u32 = 1 << 13;
    let large = |channels: &'static [u32], sizes: [&'static [u32]; 2]| {
        let mut tags = grey_but(&[
            (256, LONG, sizes[0]),
            (257, LONG, sizes[1]),
            (278, LONG, &[SIDE]),
        ]);
        if channels.len() > 1 {
            tags.retain(|(tag, ..)| ![258, 262].contains(tag));
            tags.push((258, SHORT, vec![8; channels.len()]));
            tags.push((262, SHORT, vec![2]));
            tags.push((277, SHORT, vec![4]));
        }
        tags
    };
    let is_too_large = |pages: &[Tags]| match read(&file(pages, &[1, 2, 3, 4])).unwrap_err() {
        ImageError::TooLarge => true,
        ImageError::CutOff => false, // then it was decoded
        other => panic!("{other}"),
    };
    let whole = large(&[8; 4], [&[SIDE], &[SIDE]]);
    assert!(!is_too_large(std::slice::from_ref(&whole)));
    assert!(is_too_large(&[
        grey_but(&[]),
        large(&[8], [&[SIDE + 1], &[1]])
    ]));
    assert!(is_too_large(&[large(&[8], [&[1], &[SIDE + 1]])]));
    let four = vec![whole; 4];
    assert!(!is_too_large(&four));
    assert!(is_too_large(&[&four[..], &[grey_but(&[])]].concat()));
    let tile = |width: &'static [u32]| {
        grey_but(&[
            (322, LONG, width),
            (323, LONG, &[4]),
            (324, LONG, &[0]),
            (325, LONG, &[4]),
        ])
    };
    assert!(is_too_large(&[tile(&[(1 << 26) + 1])]));
    let many = vec![grey_but(&[]); 2001];
    assert!(is_too_large(&many));
    assert_eq!(
        read(&file(&many[..2000], &[1, 2, 3, 4])).unwrap().len(),
        2000
    );
}

/// A row of `size` pixels, packed.
fn row(
    compression: &'static [u32],
    size: &'static [u32],
    packed: &[u8],
) -> Result<Vec<Vec<u8>>, ImageError> {
    let tags = grey_but(&[
        (256, SHORT, size),
        (257, SHORT, &[1]),
        (259, SHORT, compression),
        (278, SHORT, &[1]),
        (279, LONG, &[]),
    ]);
    page(tags, packed)
}

/// Codes of LZW, each as long as it is at its place.
fn lzw(codes: &[u32]) -> Vec<u8> {
    let (mut bits, mut known, mut size) = (Vec::new(), 257, 9);
    for code in codes {
        bits.push(format!("{code:0size$b}"));
        (known, size) = if *code == 256 {
            (257, 9)
        } else {
            (known + 1, size)
        };
        if known >= (1 << size) - 1 && size < 12 {
            size += 1;
        }
    }
    let bits = bits.concat();
    let bytes = bits.as_bytes().chunks(8).map(|byte| {
        let byte = std::str::from_utf8(byte).unwrap();
        u8::from_str_radix(&format!("{byte:0<8}"), 2).unwrap()
    });
    bytes.collect()
}

/// As much as is asked for, though there is more in it.
#[test]
fn packed_rows() {
    const LZW: &[u32] = &[5];
    const PACK_BITS: &[u32] = &[32773];
    let four = |compression, packed: &[u8]| row(compression, &[4], packed).unwrap();
    assert_eq!(
        four(PACK_BITS, &[1, 5, 6, 5, 1, 2, 3, 4, 5, 6]),
        [grey(&[5, 6, 1, 2])]
    );
    assert_eq!(
        four(PACK_BITS, &[1, 5, 6, 128, 251, 9]),
        [grey(&[5, 6, 9, 9])]
    );
    assert_eq!(
        four(LZW, &lzw(&[256, 1, 2, 258, 260])),
        [grey(&[1, 2, 1, 2])]
    );
    assert_eq!(
        row(LZW, &[5], &lzw(&[256, 1, 258, 259])).unwrap(),
        [grey(&[1; 5])]
    );
    // Without a word at its beginning, and with a last code that ends with its byte.
    assert_eq!(four(LZW, &lzw(&[7, 8, 258])), [grey(&[7, 8, 7, 8])]);
    let codes = lzw(&[256, 1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(codes.len(), 9);
    assert_eq!(
        row(LZW, &[7], &codes).unwrap(),
        [grey(&[1, 2, 3, 4, 5, 6, 7])]
    );
    // Its codes become no longer than twelve bits.
    let codes: Vec<u32> = [256].into_iter().chain(vec![7; 6000]).collect();
    assert_eq!(row(LZW, &[6000], &lzw(&codes)).unwrap(), [grey(&[7; 6000])]);

    for (compression, packed) in [
        (PACK_BITS, &[129][..]),
        (PACK_BITS, &[9, 1, 2]),
        (PACK_BITS, &[253]),
        (LZW, &[0x80]),
        (LZW, &[0x80, 0x40, 0x40]),
        (LZW, &[0x80, 0x40, 0x80]),
        (LZW, &[0x80, 0x00, 0x60, 0x60]),
        (&[8], &[1, 2, 3]),
    ] {
        let read = row(compression, &[4], packed);
        assert!(
            matches!(read, Err(ImageError::CutOff)),
            "{compression:?} {packed:?}: {read:?}"
        );
    }
}
