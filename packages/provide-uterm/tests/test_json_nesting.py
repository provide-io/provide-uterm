#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""How deep JSON from outside nests is checked before it is parsed."""

from __future__ import annotations

import base64
import io
import json
from pathlib import Path
from typing import Any

import pytest
from hypothesis import given
from hypothesis import strategies as st

from provide.uterm.control_channel import ControlFrameDecoder, ControlFrameProtocolError
from provide.uterm.json_nesting import MAX_NESTING, NestingCount, check_token, loads, nests_deeper
from provide.uterm.recording import LocalFileRecordingStore
from provide.uterm.replay.raw import rebuild_raw_stream
from provide.uterm.replay.viewer import replay_log
from provide.uterm.session_logger import SessionLogger
from provide.uterm.shell.commands.cast import CastError, _frames

CORPUS = json.loads(
    (Path(__file__).parents[2] / "provide-uterm-ts/testdata/jsonnesting_golden.json").read_text(encoding="utf-8")
)
LEVELS = [65, 5000, 200_000]


def _lists(levels: int) -> str:
    return "[" * levels + "]" * levels


def _by_hand(text: str, limit: int) -> bool:
    depth, in_string, escaped = 0, False, False
    for char in text:
        if in_string:
            if escaped:
                escaped = False
            elif char == "\\":
                escaped = True
            elif char == '"':
                in_string = False
        elif char == '"':
            in_string = True
        elif char in "[{":
            depth += 1
            if depth > limit:
                return True
        elif char in "]}":
            depth -= 1
    return False


@pytest.mark.parametrize("row", CORPUS["texts"], ids=lambda row: row["name"])
def test_the_texts_of_the_corpus(row: dict[str, Any]) -> None:
    assert nests_deeper(row["text"], row["limit"]) is not row["ok"]
    assert _by_hand(row["text"], row["limit"]) is not row["ok"]


@given(st.text(alphabet='[]{}"\\a\n\ud800\U0001f600'), st.integers(1, 5), st.data())
def test_a_text_counts_the_same_in_pieces(text: str, limit: int, data: st.DataObject) -> None:
    deeper = _by_hand(text, limit)
    assert nests_deeper(text, limit) is deeper
    cuts = sorted(data.draw(st.lists(st.integers(0, len(text)), max_size=4)))
    count = NestingCount(limit)
    pieces = [text[begin:end] for begin, end in zip([0, *cuts], [*cuts, len(text)], strict=True)]
    assert any(count.exceeded_by(piece) for piece in pieces) is deeper


@pytest.mark.parametrize("encoding", ["utf-8", "utf-8-sig", "utf-16", "utf-16-le", "utf-32"])
def test_bytes_are_read_as_the_parser_reads_them(encoding: str) -> None:
    assert loads(_lists(MAX_NESTING).encode(encoding)) == json.loads(_lists(MAX_NESTING))
    with pytest.raises(json.JSONDecodeError, match="nests deeper than 64"):
        loads(bytearray(_lists(MAX_NESTING + 1).encode(encoding)))


@pytest.mark.parametrize(
    ("pieces", "deeper"),
    [
        (['["a', "[[", '"]'], False),
        (['["a"', "["], True),
        (['["a', '"['], True),
        # The quote belongs to the backslash of the piece before.
        (['["\\', '"[', '"]'], False),
        (['["\\', '""['], True),
        (['["\\\\', '"['], True),
        (['["\\\\\\', '"[', '"]'], False),
        (['["\\\\\\\\', '"['], True),
        (["[", "", "["], True),
        (["[", "]", "["], False),
        (["[]]", "[["], False),
    ],
)
def test_a_text_in_pieces(pieces: list[str], deeper: bool) -> None:
    count = NestingCount(1)
    assert [count.exceeded_by(piece) for piece in pieces] == [*[False] * (len(pieces) - 1), deeper]


def test_half_a_surrogate_pair_is_read_as_the_parser_reads_it() -> None:
    raw = '"\ud800"'.encode(errors="surrogatepass")
    assert loads(raw) == json.loads(raw) == "\ud800"


def test_the_error_is_at_the_begin() -> None:
    with pytest.raises(json.JSONDecodeError) as raised:
        loads("[[1]]", levels=1)
    assert (raised.value.msg, raised.value.doc, raised.value.pos) == ("nests deeper than 1 levels", "[[1]]", 0)


def test_a_limit_and_the_options_of_the_parser_are_taken() -> None:
    assert loads("[1.5]", levels=1, parse_float=str) == ["1.5"]
    with pytest.raises(json.JSONDecodeError, match="nests deeper than 1"):
        loads("[[1.5]]", levels=1)


def _token(header: str, claims: str) -> str:
    return ".".join(base64.urlsafe_b64encode(part.encode()).decode().rstrip("=") for part in (header, claims, "sig"))


@pytest.mark.parametrize("levels", LEVELS)
def test_a_token_is_checked_in_both_parts(levels: int) -> None:
    check_token(_token(_lists(64), _lists(64)))
    for token in (_token(_lists(levels), "{}"), _token("{}", _lists(levels))):
        with pytest.raises(json.JSONDecodeError, match="nests deeper than 64"):
            check_token(token)


def test_the_claims_are_all_between_the_header_and_the_signature() -> None:
    header, claims, signature = _token("{}", _lists(65)).split(".")
    for token in (f"{header}.{claims[:4]}.{claims[4:]}.{signature}", f"_.{claims}.{signature}"):
        with pytest.raises(json.JSONDecodeError, match="nests deeper than 64"):
            check_token(token)


@pytest.mark.parametrize("token", ["", "x", "a.b", "....", "\u00e9.\ud800.x", "_w.a.b", "{}.{}.{}"])
def test_a_token_that_is_none_is_left_to_its_library(token: str) -> None:
    check_token(token)


@pytest.mark.parametrize("levels", [33, 5000, 200_000])
def test_a_control_frame(levels: int) -> None:
    payload = f'{{"type":"x","x":{_lists(levels - 1)}}}'
    errors: list[str] = []
    decoder = ControlFrameDecoder(on_error=errors.append)
    with pytest.raises(ControlFrameProtocolError, match="control payload nests deeper than 32"):
        decoder.feed(f"\x10\x02{len(payload):08x}:{payload}")
    assert errors == ["control_frame_protocol_error"]


@pytest.mark.parametrize("levels", LEVELS)
def test_a_recording_to_play(levels: int) -> None:
    with pytest.raises(CastError, match="invalid cast header: nests deeper than 64"):
        _frames(f'{{"version":2,"x":{_lists(levels)}}}\n[0,"o","a"]\n'.encode(), 10)
    frames = _frames(f'{{"version":2}}\n[0,"o","a"]\n[0,"o","b",{_lists(levels)}]\n[0,"o","c"]\n'.encode(), 10)
    assert "".join(frames).endswith("ac")


@pytest.mark.parametrize("levels", LEVELS)
async def test_a_recording_that_is_read(tmp_path: Path, levels: int) -> None:
    path = tmp_path / "s1.jsonl"
    path.write_text(f'{{"event":"screen","data":{_lists(levels)}}}\n{{"event":"read","data":{{}}}}\n', encoding="utf-8")
    for offset in (None, 0):
        entries = await LocalFileRecordingStore(tmp_path).get_entries("s1", offset=offset)
        assert [entry["event"] for entry in entries] == ["read"]
        entries = await SessionLogger(path)._store.get_entries("s1", offset=offset)
        assert [entry["event"] for entry in entries] == ["read"]
    out = io.StringIO()
    replay_log(path, output=out)
    with pytest.raises(json.JSONDecodeError):
        rebuild_raw_stream(path, tmp_path / "raw")
