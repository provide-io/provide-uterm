// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Port of `fileio_test.go`.

use tempfile::TempDir;

use super::*;

fn temp() -> TempDir {
    tempfile::tempdir().expect("tempdir")
}

#[cfg(unix)]
mod sink {
    use std::io::Write as _;
    use std::os::unix::fs::{symlink, OpenOptionsExt, PermissionsExt};
    use std::process::Command;

    use super::*;

    fn perm(path: &Path) -> u32 {
        fs::metadata(path).expect("metadata").permissions().mode() & 0o777
    }

    fn set_perm(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
    }

    /// Nothing to put right is no reason to stop, nor is what cannot be.
    #[test]
    fn a_file_is_kept_to_its_owner() {
        let dir = temp();
        let file = dir.path().join("secrets");
        keep_to_owner(&file);
        assert!(!file.exists());
        keep_to_owner(&file.join("below"));
        for (loose, kept) in [(0o644, 0o600), (0o660, 0o600), (0o400, 0o400)] {
            fs::write(&file, "x").expect("write");
            set_perm(&file, loose);
            keep_to_owner(&file);
            assert_eq!(perm(&file), kept);
            set_perm(&file, 0o600);
        }
        keep_to_owner(&file.join("below"));
    }

    #[test]
    fn creates_owner_only() {
        let dir = temp();
        let parent = dir.path().join("nested").join("rec");
        let path = parent.join("s.jsonl");
        let mut file = secure_open_append(&path).expect("open");
        file.write_all(b"x\n").expect("write");
        assert_eq!(perm(&path), 0o600);
        assert_eq!(perm(&parent), 0o700);
    }

    #[test]
    fn retightens_existing_and_appends() {
        let dir = temp();
        set_perm(dir.path(), 0o755);
        let path = dir.path().join("loose.jsonl");
        fs::write(&path, "old\n").expect("seed");
        set_perm(&path, 0o644);
        let mut file = secure_open_append(&path).expect("open");
        file.write_all(b"new\n").expect("write");
        assert_eq!(perm(&path), 0o600);
        assert_eq!(perm(dir.path()), 0o700);
        assert_eq!(fs::read_to_string(&path).expect("read"), "old\nnew\n");
    }

    #[test]
    fn honours_explicit_modes() {
        let dir = temp();
        let parent = dir.path().join("d");
        let path = parent.join("s");
        secure_open_append_mode(&path, 0o640, 0o750).expect("open");
        assert_eq!((perm(&path), perm(&parent)), (0o640, 0o750));
    }

    #[test]
    fn refuses_symlink() {
        let dir = temp();
        let target = dir.path().join("target");
        fs::write(&target, "").expect("seed");
        let link = dir.path().join("link.jsonl");
        symlink(&target, &link).expect("symlink");
        assert!(secure_open_append(&link).is_err());
    }

    #[test]
    fn refuses_fifo_without_reader_instead_of_hanging() {
        let dir = temp();
        let fifo = dir.path().join("pipe.jsonl");
        let status = Command::new("mkfifo").arg(&fifo).status().expect("mkfifo");
        assert!(status.success());
        assert!(secure_open_append(&fifo).is_err());
        for err in [
            load_ans(&fifo).map(drop),
            load_txt(&fifo).map(drop),
            load_palette(Some(&fifo)).map(drop),
        ] {
            assert!(matches!(err, Err(FileIoError::NotAFile(_))), "{err:?}");
        }
    }

    #[test]
    fn refuses_dangling_symlink_without_creating_the_target() {
        let dir = temp();
        let target = dir.path().join("target");
        let link = dir.path().join("link.jsonl");
        symlink(&target, &link).expect("symlink");
        assert!(secure_open_append(&link).is_err());
        assert!(!target.exists());
    }

    #[test]
    fn refuses_non_regular() {
        let dir = temp();
        let fifo = dir.path().join("pipe.jsonl");
        let status = Command::new("mkfifo").arg(&fifo).status().expect("mkfifo");
        assert!(status.success());
        // A write-only fifo open blocks without a reader, so hold one.
        let _reader = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo)
            .expect("reader");
        let err = secure_open_append(&fifo).expect_err("fifo");
        assert!(matches!(err, FileIoError::NotRegular(_)), "{err}");
    }
}

#[test]
fn fd_error_paths() {
    let dir = temp();
    let path = dir.path().join("s.jsonl");
    let err = open_checked(
        &path,
        0o600,
        0o700,
        |_| Err(io::Error::other("stat failed")),
        chmod_file,
    )
    .expect_err("stat");
    assert_eq!(err.to_string(), "stat failed");
    let err = open_checked(&path, 0o600, 0o700, File::metadata, |_, _| {
        Err(io::Error::other("chmod failed"))
    })
    .expect_err("chmod");
    assert_eq!(err.to_string(), "chmod failed");
}

#[test]
fn directory_create_error() {
    let dir = temp();
    let blocker = dir.path().join("file");
    fs::write(&blocker, "").expect("seed");
    assert!(secure_open_append(blocker.join("x.jsonl")).is_err());
}

#[test]
fn ans_is_latin1() {
    let dir = temp();
    let path = dir.path().join("art.ans");
    fs::write(&path, b"\x1b[31m\xc9\xcd\xbb\r\n").expect("seed");
    assert_eq!(load_ans(&path).expect("load"), "\x1b[31mÉÍ»\r\n");
    assert!(load_ans(dir.path().join("missing.ans")).is_err());
}

#[test]
fn txt_is_utf8_with_universal_newlines() {
    let dir = temp();
    let path = dir.path().join("f.txt");
    fs::write(&path, "héllo\n").expect("seed");
    assert_eq!(load_txt(&path).expect("load"), "héllo\n");
    fs::write(&path, "a\r\nb\rc\n").expect("seed");
    assert_eq!(load_txt(&path).expect("load"), "a\nb\nc\n");
    fs::write(&path, b"\xff").expect("seed");
    assert!(load_txt(&path).is_err());
    assert!(load_txt(dir.path().join("missing.txt")).is_err());
}

#[test]
fn palette_default_and_from_file() {
    assert_eq!(load_palette(None).expect("default"), DEFAULT_PALETTE);
    let dir = temp();
    let path = dir.path().join("pal.json");
    fs::write(&path, "[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,255]").expect("seed");
    let got = load_palette(Some(&path)).expect("load");
    assert_eq!((got[3], got[15]), (3, 255));
    // Python accepts booleans (bool is int) and "-0".
    fs::write(&path, "[true,false,-0,3,4,5,6,7,8,9,10,11,12,13,14,15]").expect("seed");
    let got = load_palette(Some(&path)).expect("load");
    assert_eq!(got[..3], [1, 0, 0]);
}

#[test]
fn palette_errors() {
    let dir = temp();
    let rest = "1,2,3,4,5,6,7,8,9,10,11,12,13,14,15";
    let path = dir.path().join("pal.json");
    for content in ["[1,2,3]", r#"{"a":1}"#, "{", "null"] {
        fs::write(&path, content).expect("seed");
        let err = load_palette(Some(&path)).expect_err(content);
        assert!(matches!(err, FileIoError::PaletteShape), "{content}: {err}");
    }
    for first in ["0.5", "1.0", "999", "256", "-1", r#""a""#, "null"] {
        fs::write(&path, format!("[{first},{rest}]")).expect("seed");
        let err = load_palette(Some(&path)).expect_err(first);
        assert!(matches!(err, FileIoError::PaletteValue), "{first}: {err}");
    }
    let missing = load_palette(Some(&dir.path().join("missing.json")));
    assert!(matches!(missing, Err(FileIoError::Io(_))));
}

#[test]
fn rejects_modes_outside_the_permission_bits() {
    let dir = temp();
    let path = dir.path().join("s");
    for (mode, dir_mode) in [(0o4600, 0o700), (0o600, 0o1700)] {
        let err = secure_open_append_mode(&path, mode, dir_mode).expect_err("mode");
        assert!(matches!(err, FileIoError::InvalidMode(_)), "{err}");
    }
    assert!(!path.exists());
}

#[test]
fn loaders_are_size_capped() {
    let dir = temp();
    let path = dir.path().join("big");
    let file = File::create(&path).expect("create");
    let max = u64::try_from(MAX_TEXT_FILE_BYTES).expect("u64");
    file.set_len(max).expect("grow");
    assert_eq!(load_ans(&path).expect("at cap").len(), MAX_TEXT_FILE_BYTES);
    file.set_len(max + 1).expect("grow");
    for err in [
        load_ans(&path).map(drop),
        load_txt(&path).map(drop),
        load_palette(Some(&path)).map(drop),
    ] {
        assert!(matches!(err, Err(FileIoError::TooLarge(_))), "{err:?}");
    }
    let big = vec![b' '; MAX_TEXT_FILE_BYTES + 1];
    assert!(matches!(parse_ans(&big), Err(FileIoError::TooLarge(_))));
    assert!(matches!(parse_txt(&big), Err(FileIoError::TooLarge(_))));
    let big = vec![b' '; MAX_PALETTE_FILE_BYTES + 1];
    assert!(matches!(parse_palette(&big), Err(FileIoError::TooLarge(_))));
}

#[test]
fn deeply_nested_palette_is_an_error() {
    let nested = "[".repeat(10_000);
    let err = parse_palette(nested.as_bytes()).expect_err("nested");
    assert!(matches!(err, FileIoError::PaletteShape), "{err}");
}
