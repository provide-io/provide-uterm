#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for the wire-contract drift gate.

A drift gate is worth exactly what it catches, and this one has a specific way
of becoming worthless: every check returns early on an empty input, so a
mistyped path or a renamed constant turns the gate into a no-op that still
prints "passed". These exercise the failing side of each check, plus the
vacuity guard -- a declaration site whose constants can no longer be found must
be an error, not a silent skip.
"""

from __future__ import annotations

import importlib.util
import re
import sys
from pathlib import Path

_ROOT = Path(__file__).resolve().parents[2]
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

_SCRIPT_PATH = _ROOT / "scripts" / "check_protocol_drift.py"
_spec = importlib.util.spec_from_file_location("check_protocol_drift", _SCRIPT_PATH)
assert _spec is not None and _spec.loader is not None
check_protocol_drift = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(check_protocol_drift)


def test_repository_is_currently_consistent() -> None:
    """The committed tree must pass, or every other test here is untrustworthy."""
    assert check_protocol_drift.check_versions() == []
    assert check_protocol_drift.check_twinned_fixtures() == []
    assert check_protocol_drift.check_capture_channels() == []


def test_every_declaration_site_is_real() -> None:
    """Each configured site must actually yield three bounds.

    Without this, renaming a constant would make its site silently contribute
    nothing and the agreement check would still pass on the survivors.
    """
    for label, relative, patterns in check_protocol_drift.VERSION_SITES:
        path = check_protocol_drift.ROOT / relative
        assert path.is_file(), f"{label}: {relative} does not exist"
        text = path.read_text(encoding="utf-8")
        for bound, pattern in patterns.items():
            assert re.search(pattern, text, re.MULTILINE) is not None, f"{label}: {bound} pattern matched nothing"


def test_version_disagreement_is_reported(monkeypatch, tmp_path: Path) -> None:
    """One port bumping only half of its declarations must fail."""
    agreeing = tmp_path / "agree.txt"
    agreeing.write_text("MIN = 1\nMAX = 1\nPREF = 1\n", encoding="utf-8")
    drifted = tmp_path / "drift.txt"
    drifted.write_text("MIN = 1\nMAX = 2\nPREF = 1\n", encoding="utf-8")

    patterns = {"min": r"MIN = (\d+)", "max": r"MAX = (\d+)", "preferred": r"PREF = (\d+)"}
    monkeypatch.setattr(check_protocol_drift, "ROOT", tmp_path)
    monkeypatch.setattr(
        check_protocol_drift,
        "VERSION_SITES",
        (("first", "agree.txt", patterns), ("second", "drift.txt", patterns)),
    )

    errors = check_protocol_drift.check_versions()

    assert len(errors) == 1
    assert "protocol-version drift" in errors[0]
    assert "second" in errors[0]


def test_missing_constant_is_reported(monkeypatch, tmp_path: Path) -> None:
    """A renamed constant fails rather than silently dropping its site."""
    renamed = tmp_path / "renamed.txt"
    renamed.write_text("MINIMUM = 1\nMAX = 1\nPREF = 1\n", encoding="utf-8")

    monkeypatch.setattr(check_protocol_drift, "ROOT", tmp_path)
    monkeypatch.setattr(
        check_protocol_drift,
        "VERSION_SITES",
        (("only", "renamed.txt", {"min": r"MIN = (\d+)", "max": r"MAX = (\d+)", "preferred": r"PREF = (\d+)"}),),
    )

    errors = check_protocol_drift.check_versions()

    assert any("no min protocol-version declaration" in error for error in errors)


def test_twinned_fixture_drift_is_reported(monkeypatch, tmp_path: Path) -> None:
    """Two committed copies of one corpus must stay byte-identical."""
    first = tmp_path / "a.json"
    second = tmp_path / "b.json"
    first.write_text('{"x": 1}', encoding="utf-8")
    second.write_text('{"x": 1} ', encoding="utf-8")

    monkeypatch.setattr(check_protocol_drift, "ROOT", tmp_path)
    monkeypatch.setattr(check_protocol_drift, "TWINNED_FIXTURES", (("a.json", "b.json"),))

    errors = check_protocol_drift.check_twinned_fixtures()

    assert len(errors) == 1
    assert "twinned fixture drift" in errors[0]


def test_identical_twins_pass(monkeypatch, tmp_path: Path) -> None:
    first = tmp_path / "a.json"
    second = tmp_path / "b.json"
    first.write_text('{"x": 1}', encoding="utf-8")
    second.write_text('{"x": 1}', encoding="utf-8")

    monkeypatch.setattr(check_protocol_drift, "ROOT", tmp_path)
    monkeypatch.setattr(check_protocol_drift, "TWINNED_FIXTURES", (("a.json", "b.json"),))

    assert check_protocol_drift.check_twinned_fixtures() == []


def test_csharp_copies_of_typescript_goldens_are_derived() -> None:
    """The derived pairs must be real, or the check is vacuous.

    The six named here drifted while nothing compared them; stream_redaction was
    the one pair listed by hand before the pairs were derived.
    """
    pairs = {Path(copy).name: (source, copy) for source, copy in check_protocol_drift.csharp_copies_of_ts_goldens()}
    assert len(pairs) > 100
    for name in (
        "chaos_golden.json",
        "guiroutes_golden.json",
        "serverjwt_golden.json",
        "session_logger_golden.json",
        "telnet_transport_golden.json",
        "ws_transport_golden.json",
        "stream_redaction_golden.json",
        "annotation_golden.json",
    ):
        source, copy = pairs[name]
        assert source == f"{check_protocol_drift.TS_TESTDATA}/{name}"
        assert copy == f"{check_protocol_drift.CSHARP_TESTDATA}/{name}"
    # A C# corpus with no TypeScript source is not a copy.
    assert "read_path_golden.json" not in pairs


def test_drift_in_a_derived_csharp_copy_is_reported(monkeypatch, tmp_path: Path) -> None:
    ts_dir = tmp_path / check_protocol_drift.TS_TESTDATA
    cs_dir = tmp_path / check_protocol_drift.CSHARP_TESTDATA
    ts_dir.mkdir(parents=True)
    cs_dir.mkdir(parents=True)
    (ts_dir / "x_golden.json").write_text('{"x": 2}', encoding="utf-8")
    (cs_dir / "x_golden.json").write_text('{"x": 1}', encoding="utf-8")
    (cs_dir / "only_here_golden.json").write_text("{}", encoding="utf-8")
    (cs_dir / "x.json").write_text("{}", encoding="utf-8")
    monkeypatch.setattr(check_protocol_drift, "ROOT", tmp_path)
    monkeypatch.setattr(check_protocol_drift, "TWINNED_FIXTURES", ())

    assert check_protocol_drift.csharp_copies_of_ts_goldens() == (
        (f"{check_protocol_drift.TS_TESTDATA}/x_golden.json", f"{check_protocol_drift.CSHARP_TESTDATA}/x_golden.json"),
    )
    errors = check_protocol_drift.check_twinned_fixtures()
    assert len(errors) == 1
    assert "twinned fixture drift" in errors[0]
    assert "x_golden.json" in errors[0]

    (cs_dir / "x_golden.json").write_text('{"x": 2}', encoding="utf-8")
    assert check_protocol_drift.check_twinned_fixtures() == []


def test_protocol_change_without_doc_is_reported(monkeypatch) -> None:
    """The half of the gate that a passing local run cannot demonstrate."""
    monkeypatch.setattr(
        check_protocol_drift,
        "_changed_files",
        lambda ref: ["spec/behavior.json", "packages/provide-uterm-go/bridge/contracts.go"],
    )

    errors = check_protocol_drift.check_docs_followed("origin/main")

    assert len(errors) == 1
    assert "protocol sources changed without the protocol matrix" in errors[0]
    assert "spec/behavior.json" in errors[0]


def test_protocol_change_with_doc_passes(monkeypatch) -> None:
    monkeypatch.setattr(
        check_protocol_drift,
        "_changed_files",
        lambda ref: ["spec/behavior.json", "docs/protocol-matrix.md"],
    )

    assert check_protocol_drift.check_docs_followed("origin/main") == []


def test_unrelated_change_needs_no_doc(monkeypatch) -> None:
    """The gate must not fire on a diff that touches no wire contract."""
    monkeypatch.setattr(check_protocol_drift, "_changed_files", lambda ref: ["README.md"])

    assert check_protocol_drift.check_docs_followed("origin/main") == []


def test_undiffable_ref_is_an_error_not_a_pass(monkeypatch) -> None:
    """A shallow clone with no base ref must fail loudly, not skip the check."""

    def _raise(ref: str) -> list[str]:
        raise RuntimeError("unknown revision")

    monkeypatch.setattr(check_protocol_drift, "_changed_files", _raise)

    errors = check_protocol_drift.check_docs_followed("origin/main")

    assert len(errors) == 1
    assert "could not diff" in errors[0]


# ---------------------------------------------------------------------------
# The capture wire's channel bytes
#
# All five ports and the C shim each declare the capture channels. Go
# had only three of Python's four for as long as stats existed, and nothing
# noticed: an unknown channel is ignored, so nothing fails, the port just
# quietly does less.
# ---------------------------------------------------------------------------

_PY_CHANNELS = "CHANNEL_STDOUT = 0x01\nCHANNEL_GEOMETRY = 0x05\n"
_GO_CHANNELS = "const (\n\tChannelStdout   = 0x01\n\tChannelGeometry = 0x05\n)\n"
_C_CHANNELS = "#define CHANNEL_STDOUT   0x01\n#define CHANNEL_GEOMETRY 0x05\n"


def _channel_sites(monkeypatch, tmp_path: Path, python: str, go: str, c: str) -> None:
    (tmp_path / "capture.py").write_text(python, encoding="utf-8")
    (tmp_path / "capture.go").write_text(go, encoding="utf-8")
    (tmp_path / "capture.c").write_text(c, encoding="utf-8")
    sites = {label: pattern for label, _, pattern in check_protocol_drift.CAPTURE_CHANNEL_SITES}
    monkeypatch.setattr(check_protocol_drift, "ROOT", tmp_path)
    monkeypatch.setattr(
        check_protocol_drift,
        "CAPTURE_CHANNEL_SITES",
        (
            ("python", "capture.py", sites["python/pty.capture"]),
            ("go", "capture.go", sites["go/pty.capture"]),
            ("c", "capture.c", sites["c/native.capture"]),
        ),
    )


def test_every_capture_channel_site_is_real() -> None:
    languages = {label.split("/")[0] for label, _, _ in check_protocol_drift.CAPTURE_CHANNEL_SITES}
    assert languages == {"python", "go", "typescript", "rust", "csharp", "c"}
    for label, relative, pattern in check_protocol_drift.CAPTURE_CHANNEL_SITES:
        path = check_protocol_drift.ROOT / relative
        assert path.is_file(), f"{label}: {relative} does not exist"
        names = dict(re.findall(pattern, path.read_text(encoding="utf-8"), re.MULTILINE))
        assert {"STDOUT", "STDIN", "CONNECT", "STATS", "GEOMETRY", "INPUT"} <= {n.upper() for n in names}, label


def test_agreeing_capture_channels_pass(monkeypatch, tmp_path: Path) -> None:
    _channel_sites(monkeypatch, tmp_path, _PY_CHANNELS, _GO_CHANNELS, _C_CHANNELS)

    assert check_protocol_drift.check_capture_channels() == []


def test_a_port_missing_a_capture_channel_is_reported(monkeypatch, tmp_path: Path) -> None:
    go_without_geometry = "const (\n\tChannelStdout = 0x01\n)\n"
    _channel_sites(monkeypatch, tmp_path, _PY_CHANNELS, go_without_geometry, _C_CHANNELS)

    errors = check_protocol_drift.check_capture_channels()

    assert len(errors) == 1
    assert "capture-channel drift" in errors[0]
    assert "go" in errors[0] and "GEOMETRY" in errors[0]


def test_a_capture_channel_with_another_value_is_reported(monkeypatch, tmp_path: Path) -> None:
    c_disagreeing = "#define CHANNEL_STDOUT   0x01\n#define CHANNEL_GEOMETRY 0x06\n"
    _channel_sites(monkeypatch, tmp_path, _PY_CHANNELS, _GO_CHANNELS, c_disagreeing)

    errors = check_protocol_drift.check_capture_channels()

    assert len(errors) == 1
    assert "c" in errors[0] and "GEOMETRY" in errors[0] and "0x06" in errors[0]


def test_a_site_declaring_no_capture_channels_is_an_error(monkeypatch, tmp_path: Path) -> None:
    _channel_sites(monkeypatch, tmp_path, _PY_CHANNELS, "package pty\n", _C_CHANNELS)

    errors = check_protocol_drift.check_capture_channels()

    assert any("no capture channel declarations" in error for error in errors)


def test_tunnel_security_changes_require_the_protocol_matrix(monkeypatch) -> None:
    for source in ("gateway_redirects", "inspect_actions", "tunnel_registration"):
        path = f"spec/{source}.json"
        monkeypatch.setattr(check_protocol_drift, "_changed_files", lambda _ref, path=path: [path])
        errors = check_protocol_drift.check_docs_followed("base")
        assert errors and path in errors[0]


def test_contract_pages_are_linked_and_count_as_protocol_docs(monkeypatch) -> None:
    index = (_ROOT / "docs/protocol-matrix.md").read_text(encoding="utf-8")
    for topic in ("sessions", "tunnels", "capture", "operations", "typescript"):
        page = f"protocol/{topic}.md"
        assert f"]({page})" in index
        assert (_ROOT / "docs" / page).is_file()
        monkeypatch.setattr(
            check_protocol_drift,
            "_changed_files",
            lambda ref, page=page: ["spec/behavior.json", f"docs/{page}"],
        )
        assert check_protocol_drift.check_docs_followed("origin/main") == []


def test_comparisons_cover_every_hosted_runtime() -> None:
    docs = _ROOT / "docs"
    comparison = (docs / "protocol-matrix.md").read_text(encoding="utf-8")
    recording = (docs / "operations/recording-store-parity.md").read_text(encoding="utf-8")
    languages = {"Rust", "Python", "Go", "C#", "TypeScript"}
    for page, title in ((comparison, "Feature"), (recording, "Operation")):
        header = next((line for line in page.splitlines() if line.startswith(f"| {title} |")), "")
        assert {cell.strip() for cell in header.split("|")[2:-1]} == languages
    routes = recording.split("## Recording routes", 1)[1].split("##", 1)[0]
    for language in languages:
        assert f"| {language} |" in routes
    assert "](operations/recording-store-parity.md)" in comparison


def test_mcp_comparison_counts_the_csharp_websocket_tools() -> None:
    source = _ROOT / "packages/provide-uterm-csharp/src/Provide.Uterm/Server/UtermServer.Mcp.cs"
    listing = source.read_text(encoding="utf-8").split("public object ListTools()", 1)[1].split("[JsonRpcMethod", 1)[0]
    names = re.findall(r'^\s*name = "([^"]+)",', listing, re.MULTILINE)
    assert names and len(names) == len(set(names))
    assert all(name.startswith("hijack_") for name in names)
    lines = (_ROOT / "docs/protocol-matrix.md").read_text(encoding="utf-8").splitlines()
    header = next(line for line in lines if line.startswith("| Feature |")).split("|")
    counts = next(line for line in lines if line.startswith("| [MCP tools]")).split("|")
    assert counts[header.index(" C# ")].strip() == f"{len(names)} (lease only)"
