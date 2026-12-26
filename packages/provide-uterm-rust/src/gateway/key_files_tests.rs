// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

#![cfg(unix)]

use std::os::unix::fs::{symlink, PermissionsExt as _};

use super::*;
use crate::serverauth::gateway_pass::GatewayKey;
use crate::serverauth::ssh_key_text::parse_public_key;

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn files(directory: &Path) -> Vec<String> {
    let mut files: Vec<_> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    files
}

fn shown(result: Result<GatewayKeys, KeyFileError>) -> String {
    result.unwrap_err().to_string()
}

#[test]
fn what_is_made_can_be_read_and_nobody_else_can_read_it() {
    let home = tempfile::tempdir().unwrap();
    let directory = home.path().join("a/office");
    let made = GatewayKeys::create(&directory).unwrap();
    assert_eq!(mode(&directory), 0o700);
    assert_eq!(files(&directory), [PASS_KEY_FILE, HOST_KEY_FILE]);
    for file in [PASS_KEY_FILE, HOST_KEY_FILE] {
        assert_eq!(mode(&directory.join(file)), 0o600);
    }
    let read = GatewayKeys::load(&directory).unwrap();
    assert_eq!(read.public_pem().unwrap(), made.public_pem().unwrap());
    let line = read.host_key_line().unwrap();
    assert_eq!(line, made.host_key_line().unwrap());
    // The server takes the one, an SSH client knows the other.
    GatewayKey::from_pem(&read.public_pem().unwrap()).unwrap();
    let host = parse_public_key(&line).unwrap();
    assert_eq!(host.text, line);
    assert_eq!(host.fingerprint, read.host_key_fingerprint());
    // What is written about them holds neither.
    let debug = format!("{read:?}");
    assert!(debug.contains(&host.fingerprint));
    assert!(!debug.contains("PRIVATE"));

    let other = GatewayKeys::create(&home.path().join("other")).unwrap();
    assert_ne!(other.public_pem().unwrap(), made.public_pem().unwrap());
    assert_ne!(other.host_key_line().unwrap(), line);
}

#[test]
fn nothing_is_overwritten() {
    for there in [PASS_KEY_FILE, HOST_KEY_FILE] {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join(there);
        fs::write(&file, "mine").unwrap();
        let said = shown(GatewayKeys::create(directory.path()));
        let file_name = file.display();
        assert_eq!(
            said,
            format!("{file_name} is there already, and stays as it is")
        );
        // Nor is half a gateway left behind.
        assert_eq!(files(directory.path()), [there]);
        assert_eq!(fs::read_to_string(&file).unwrap(), "mine");
    }
}

#[test]
fn a_link_is_not_followed() {
    let directory = tempfile::tempdir().unwrap();
    let elsewhere = directory.path().join("elsewhere");
    symlink(&elsewhere, directory.path().join(PASS_KEY_FILE)).unwrap();
    assert!(shown(GatewayKeys::create(directory.path())).contains("is there already"));
    assert!(!elsewhere.exists());
}

#[test]
fn a_place_where_no_directory_can_be_says_so() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("file");
    fs::write(&file, "").unwrap();
    let said = shown(GatewayKeys::create(&file.join("x")));
    assert!(said.contains("Not a directory"), "{said}");
}

#[test]
fn a_key_that_others_can_reach_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    GatewayKeys::create(directory.path()).unwrap();
    for name in [PASS_KEY_FILE, HOST_KEY_FILE] {
        let file = directory.path().join(name);
        for mode in [0o640, 0o620, 0o610, 0o604, 0o602, 0o601] {
            fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
            let said = shown(GatewayKeys::load(directory.path()));
            let name = file.display();
            assert_eq!(
                said,
                format!("{name} can be read by others: chmod 600 {name}")
            );
        }
        fs::set_permissions(&file, fs::Permissions::from_mode(0o400)).unwrap();
        GatewayKeys::load(directory.path()).unwrap();
    }
}

#[test]
fn a_file_that_holds_something_else_is_refused() {
    let signer = GatewaySigner::generate().unwrap();
    let p256 = signer.to_pem().unwrap().to_string();
    let body: String = p256.lines().filter(|line| !line.starts_with('-')).collect();
    let block = |label: &str| format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n");
    let no_key = "holds no private key without a passphrase";
    let no_host_key = "holds no OpenSSH private key without a passphrase";
    let ecdsa = Algorithm::Ecdsa {
        curve: russh::keys::ssh_key::EcdsaCurve::NistP256,
    };
    let ecdsa = PrivateKey::random(&mut safe_rng(), ecdsa).unwrap();
    let ecdsa = ecdsa.to_openssh(LineEnding::LF).unwrap().to_string();
    let other = "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n"; // pragma: allowlist secret
    for (name, content, said) in [
        (PASS_KEY_FILE, String::new(), no_key),
        (PASS_KEY_FILE, block("ENCRYPTED PRIVATE KEY"), no_key),
        (PASS_KEY_FILE, other.to_owned(), "must hold a P-256 key"),
        (PASS_KEY_FILE, "x".repeat(64 * 1024), no_key),
        (
            PASS_KEY_FILE,
            "x".repeat(64 * 1024 + 1),
            "is too large for a key",
        ),
        (HOST_KEY_FILE, String::new(), no_host_key),
        (HOST_KEY_FILE, p256.clone(), no_host_key),
        (HOST_KEY_FILE, ecdsa, "must hold an Ed25519 key"),
    ] {
        let directory = tempfile::tempdir().unwrap();
        GatewayKeys::create(directory.path()).unwrap();
        let file = directory.path().join(name);
        fs::write(&file, content).unwrap();
        let refused = shown(GatewayKeys::load(directory.path()));
        assert_eq!(refused, format!("{} {said}", file.display()));
    }
}

#[test]
fn what_is_no_file_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    GatewayKeys::create(directory.path()).unwrap();
    let file = directory.path().join(HOST_KEY_FILE);
    fs::remove_file(&file).unwrap();
    assert!(shown(GatewayKeys::load(directory.path())).contains("No such file"));
    symlink("/dev/zero", &file).unwrap();
    assert!(shown(GatewayKeys::load(directory.path())).contains("is not a file"));
}
