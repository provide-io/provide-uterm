// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the `CPython` graphical-session corpus shared with the other ports.

#[cfg(test)]
mod cases {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use provide_uterm::gui::*;
    use serde_json::Value;
    use sha2::{Digest, Sha256};

    const GOLDEN: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/guisession_golden.json"
    );

    fn golden() -> Value {
        let blob = std::fs::read_to_string(GOLDEN).expect("corpus");
        serde_json::from_str(&blob).expect("json")
    }

    fn int(value: &Value) -> i64 {
        value.as_i64().expect("integer")
    }

    fn size(value: i64) -> usize {
        usize::try_from(value).expect("size")
    }

    fn bytes(value: &Value) -> Vec<u8> {
        STANDARD
            .decode(value.as_str().expect("base64"))
            .expect("decodes")
    }

    fn sha256(data: &[u8]) -> String {
        hex::encode(Sha256::digest(data))
    }

    /// The pixels of an 8-bit RGBA PNG whose rows all use filter 0.
    fn pixels_of(png: &[u8], width: usize) -> Vec<u8> {
        let mut offset = 8;
        while offset < png.len() {
            let length = u32::from_be_bytes(png[offset..offset + 4].try_into().expect("len"));
            let length = usize::try_from(length).expect("len");
            if &png[offset + 4..offset + 8] == b"IDAT" {
                let mut raw = Vec::new();
                let data = &png[offset + 8..offset + 8 + length];
                std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(data), &mut raw)
                    .expect("inflates");
                return raw
                    .chunks_exact(width * 4 + 1)
                    .flat_map(|row| row[1..].to_vec())
                    .collect();
            }
            offset += 12 + length;
        }
        panic!("no IDAT chunk");
    }

    #[test]
    fn encoder_matches_reference_corpus() {
        let golden = golden();
        let (mut streams, mut errors) = (0, 0);
        for record in golden["pngs"].as_array().expect("pngs") {
            let name = record["name"].as_str().expect("name");
            let (width, height) = (int(&record["width"]), int(&record["height"]));
            if let Some(error) = record["error"].as_str() {
                // The corpus stores no input pixels for these; supply what the
                // message says was there.
                let got = error
                    .rsplit_once("got ")
                    .map_or(0, |(_, n)| n.parse().expect("count"));
                let err = encode_rgba(width, height, &vec![0; got]).expect_err(name);
                assert_eq!(err.to_string(), error, "{name}");
                errors += 1;
                continue;
            }
            let expected = bytes(&record["value"]["png"]);
            let pixels = pixels_of(&expected, size(width));
            let actual = encode_rgba(width, height, &pixels).expect(name);
            assert_eq!(actual, expected, "{name}");
            assert_eq!(
                Some(sha256(&actual).as_str()),
                record["value"]["sha256"].as_str()
            );
            streams += 1;
        }
        assert_eq!((streams, errors), (9, 4));
    }

    /// 640x480 reaches a dynamic Huffman block, which the small images cannot.
    #[test]
    fn encoder_matches_reference_default_screen() {
        let golden = golden();
        let dims = &golden["default_size"];
        let session = MemoryGraphicalSession::new(int(&dims[0]), int(&dims[1]));
        let encoded = encode_image(&session.screenshot().expect("shot")).expect("encode");
        let want = &golden["default_png"];
        assert_eq!(encoded.len(), size(int(&want["length"])));
        assert_eq!(Some(sha256(&encoded).as_str()), want["sha256"].as_str());
    }

    #[test]
    fn memory_pointer_matches_reference() {
        let golden = golden();
        let cases = golden["pointers"].as_array().expect("pointers");
        assert_eq!(cases.len(), 14);
        for case in cases {
            let session = MemoryGraphicalSession::new(4, 3);
            for event in case["events"].as_array().expect("events") {
                let mask = u8::try_from(int(&event[2])).expect("mask");
                session
                    .inject_pointer(int(&event[0]), int(&event[1]), mask)
                    .expect("inject");
            }
            session.inject_key(0xFF0D, true).expect("down");
            session.inject_key(0xFF0D, false).expect("up");
            let shot = session.screenshot().expect("shot");
            assert_eq!(shot.pixels(), bytes(&case["pixels"]), "{}", case["name"]);
        }
    }

    #[test]
    fn framebuffer_matches_reference() {
        let golden = golden();
        let cases = golden["images"].as_array().expect("images");
        assert_eq!(cases.len(), 12);
        for case in cases {
            let name = &case["name"];
            let pixels = case["pixels"].as_array().map(|list| {
                list.iter()
                    .map(|v| u8::try_from(int(v)).expect("byte"))
                    .collect()
            });
            let got = RgbaImage::new(int(&case["width"]), int(&case["height"]), pixels);
            if let Some(error) = case["error"].as_str() {
                assert_eq!(got.expect_err("rejected").to_string(), error, "{name}");
            } else {
                let image = got.expect("accepted");
                assert_eq!(image.pixels(), bytes(&case["value"]["pixels"]), "{name}");
            }
        }
    }
}
