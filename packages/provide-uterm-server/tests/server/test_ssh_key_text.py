#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The line of a public SSH key: which are taken, and as what.

The corpus ``sshkeys_golden.json`` is what the ports are held to. It is replayed
here also, and OpenSSH itself is asked for the fingerprints.
"""

from __future__ import annotations

import base64
import json
import shutil
import subprocess
from pathlib import Path
from typing import Any

import pytest
from hypothesis import given
from hypothesis import strategies as st

from provide.uterm.server import ssh_key_text as skt

CORPUS = json.loads(
    (Path(__file__).parents[3] / "provide-uterm-ts" / "testdata" / "sshkeys_golden.json").read_text("utf-8")
)
TAKEN = [row for row in CORPUS["lines"] if "refused" not in row]
KEYGEN = shutil.which("ssh-keygen")


def _line(row: dict[str, Any]) -> str:
    return row["line"] if "line" in row else row["head"] + row["repeat"] * row["times"] + row["tail"]


@pytest.mark.parametrize("row", CORPUS["lines"], ids=lambda row: row["name"])
def test_a_line_is_read_as_recorded(row: dict[str, Any]) -> None:
    if "refused" in row:
        with pytest.raises(skt.SshKeyTextError) as refused:
            skt.parse_public_key(_line(row))
        assert (refused.value.reason, str(refused.value)) == (row["refused"], row["message"])
        return
    key = skt.parse_public_key(_line(row))
    assert (key.key_type, key.text, key.fingerprint) == (row["key_type"], row["text"], row["fingerprint"])
    # What is kept is read as the same key.
    assert skt.parse_public_key(key.text) == key


def test_every_type_and_every_reason_is_in_the_corpus() -> None:
    assert {row["key_type"] for row in TAKEN} == skt.KEY_TYPES
    assert {row["refused"] for row in CORPUS["lines"] if "refused" in row} == set(skt._MESSAGES)


def test_a_private_key_is_not_repeated() -> None:
    row = next(row for row in CORPUS["lines"] if row["name"] == "a private key")
    assert "b3BlbnNzaA" in row["line"]
    assert "b3BlbnNzaA" not in row["message"]


@pytest.mark.parametrize("row", CORPUS["names"], ids=lambda row: ascii(row["text"]))
def test_what_may_name_a_key(row: dict[str, Any]) -> None:
    assert skt.clean_name(row["text"]) == row["name"]
    assert skt.without_controls(row["text"]) == row["shown"]


def test_half_a_character_names_nothing() -> None:
    assert skt.clean_name(json.loads(CORPUS["broken_name"]["json"])) is CORPUS["broken_name"]["name"] is None


def test_the_limits_are_those_recorded() -> None:
    assert CORPUS["limits"] == {
        "max_line_bytes": 16384,
        "min_rsa_bits": 3072,
        "max_rsa_bits": 16384,
        "max_name_chars": 64,
    }


@pytest.mark.skipif(KEYGEN is None, reason="OpenSSH is not installed")
@pytest.mark.parametrize("kind", [("ed25519",), ("ecdsa", 256), ("ecdsa", 384), ("ecdsa", 521), ("rsa", 3072)], ids=str)
def test_openssh_gives_the_same_fingerprint(kind: tuple[Any, ...], tmp_path: Path) -> None:
    assert KEYGEN is not None
    path = tmp_path / "id"
    bits = ["-b", str(kind[1])] if len(kind) > 1 else []
    made = [KEYGEN, "-q", "-t", kind[0], *bits, "-N", "", "-C", "a comment", "-f", str(path)]
    subprocess.run(made, check=True, timeout=60, stdin=subprocess.DEVNULL)
    public = path.with_suffix(".pub")
    listed = subprocess.run([KEYGEN, "-lf", str(public)], check=True, timeout=60, capture_output=True, text=True)
    assert skt.parse_public_key(public.read_text()).fingerprint == listed.stdout.split()[1]


@given(st.text())
def test_no_text_is_an_error(text: str) -> None:
    for line in (text, f"ssh-ed25519 {text}", f"{TAKEN[0]['line']} {text}"):
        try:
            key = skt.parse_public_key(line)
        except skt.SshKeyTextError:
            continue
        assert key.text == TAKEN[0]["text"]


@given(st.sampled_from(TAKEN), st.binary(max_size=80), st.integers(0, 200))
def test_no_blob_is_an_error(row: dict[str, Any], junk: bytes, at: int) -> None:
    key_type, spelt = row["text"].split(" ")
    blob = base64.b64decode(spelt)
    changed = blob[:at] + junk + blob[at + len(junk) :]
    line = f"{key_type} {base64.b64encode(changed).decode()}"
    try:
        key = skt.parse_public_key(line)
    except skt.SshKeyTextError:
        return
    assert (key.fingerprint == row["fingerprint"]) is (changed == blob)


def test_single_letter_names_and_literal_spaces() -> None:
    assert skt.clean_name(" X ") == "X"
    assert skt.is_plain_text("X", 1)
    assert skt.is_plain_text("\u00a0name", 5)
    assert not skt.is_plain_text(" name", 5)
