#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The two keys of an SSH gateway."""

from __future__ import annotations

import os
from pathlib import Path
from typing import Any

import asyncssh
import pytest
from cryptography.hazmat.primitives.asymmetric import ec, ed25519
from cryptography.hazmat.primitives.serialization import BestAvailableEncryption, Encoding, NoEncryption, PrivateFormat

from provide.uterm.gateway import key_files
from provide.uterm.gateway.key_files import HOST_KEY_FILE, PASS_KEY_FILE, create_keys, load_keys
from provide.uterm.server.gateway_pass import load_gateway_key


def _pem(key: Any, form: PrivateFormat = PrivateFormat.PKCS8, passphrase: bytes | None = None) -> bytes:
    pem: bytes = key.private_bytes(
        Encoding.PEM, form, BestAvailableEncryption(passphrase) if passphrase else NoEncryption()
    )
    return pem


def test_what_is_made_can_be_read_and_nobody_else_can_read_it(tmp_path: Path) -> None:
    directory = tmp_path / "a" / "office"
    made = create_keys(directory)
    assert directory.stat().st_mode & 0o777 == 0o700
    assert sorted(file.name for file in directory.iterdir()) == [PASS_KEY_FILE, HOST_KEY_FILE]
    assert {file.stat().st_mode & 0o777 for file in directory.iterdir()} == {0o600}
    read = load_keys(directory)
    assert (read.public_pem, read.host_key_line) == (made.public_pem, made.host_key_line)
    # The server takes the one, an SSH client knows the other.
    assert load_gateway_key(read.public_pem).public_numbers() == read.pass_key.public_key().public_numbers()
    host = asyncssh.import_private_key(read.host_key_pem)
    assert read.host_key_fingerprint == host.get_fingerprint()
    assert read.host_key_line == host.export_public_key().decode().strip()


def test_no_two_gateways_have_the_same_keys(tmp_path: Path) -> None:
    one, other = create_keys(tmp_path / "one"), create_keys(tmp_path / "other")
    assert one.public_pem != other.public_pem
    assert one.host_key_line != other.host_key_line


@pytest.mark.parametrize("there", [PASS_KEY_FILE, HOST_KEY_FILE])
def test_nothing_is_overwritten(tmp_path: Path, there: str) -> None:
    (tmp_path / there).write_text("mine")
    with pytest.raises(FileExistsError) as said:
        create_keys(tmp_path)
    assert said.value.filename == str(tmp_path / there)
    # Nor is half a gateway left behind.
    assert [(file.name, file.read_text()) for file in tmp_path.iterdir()] == [(there, "mine")]


@pytest.mark.skipif(os.name != "posix", reason="links need rights elsewhere")
def test_a_link_is_not_followed(tmp_path: Path) -> None:
    (tmp_path / PASS_KEY_FILE).symlink_to(tmp_path / "elsewhere")
    with pytest.raises(FileExistsError):
        create_keys(tmp_path)
    assert not (tmp_path / "elsewhere").exists()


@pytest.mark.skipif(os.name != "posix", reason="modes are POSIX")
@pytest.mark.parametrize("mode", [0o640, 0o620, 0o610, 0o604, 0o602, 0o601])
@pytest.mark.parametrize("name", [PASS_KEY_FILE, HOST_KEY_FILE])
def test_a_key_that_others_can_reach_is_refused(tmp_path: Path, name: str, mode: int) -> None:
    create_keys(tmp_path)
    (tmp_path / name).chmod(mode)
    with pytest.raises(ValueError, match="can be read by others") as said:
        load_keys(tmp_path)
    assert str(tmp_path / name) in str(said.value)
    with pytest.MonkeyPatch.context() as patch:
        # The mode says nothing where the system has another way to protect a file.
        patch.setattr(key_files.os, "name", "nt")
        assert key_files._read_private(tmp_path / name)


@pytest.mark.parametrize(
    ("name", "content", "said"),
    [
        (PASS_KEY_FILE, b"", "no private key without a passphrase"),
        (PASS_KEY_FILE, _pem(ec.generate_private_key(ec.SECP256R1()), passphrase=b"x"), "without a passphrase"),
        (PASS_KEY_FILE, _pem(ec.generate_private_key(ec.SECP384R1())), "must hold a P-256 key"),
        (PASS_KEY_FILE, _pem(ed25519.Ed25519PrivateKey.generate()), "must hold a P-256 key"),
        (PASS_KEY_FILE, b"x" * (64 * 1024 + 1), "too large"),
        (PASS_KEY_FILE, b"x" * (64 * 1024), "no private key without a passphrase"),
        (HOST_KEY_FILE, b"", "no OpenSSH private key"),
        (HOST_KEY_FILE, _pem(ec.generate_private_key(ec.SECP256R1()), PrivateFormat.OpenSSH), "an Ed25519 key"),
    ],
    ids=["empty", "passphrase", "p384", "ed25519", "large", "not too large", "no host key", "p256 host key"],
)
def test_a_file_that_holds_something_else_is_refused(tmp_path: Path, name: str, content: bytes, said: str) -> None:
    create_keys(tmp_path)
    (tmp_path / name).write_bytes(content)
    with pytest.raises(ValueError, match=said) as refused:
        load_keys(tmp_path)
    assert str(tmp_path / name) in str(refused.value)


def test_what_is_no_file_is_refused(tmp_path: Path) -> None:
    create_keys(tmp_path)
    (tmp_path / HOST_KEY_FILE).unlink()
    with pytest.raises(FileNotFoundError):
        load_keys(tmp_path)
    if not Path("/dev/zero").exists():
        return
    (tmp_path / HOST_KEY_FILE).symlink_to("/dev/zero")
    with pytest.raises(ValueError, match="is not a file"):
        load_keys(tmp_path)
