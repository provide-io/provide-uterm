#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Fail when the wire contract has drifted between the ports.

Four independent drifts, none of which any existing check could see:

1. **Protocol-version disagreement.** The negotiated ``min``/``max``/
   ``preferred`` triple is declared in *seven* places. Python, TypeScript and
   Rust keep one declaration each, but Go and C# each declare it twice — once for the
   bridge and once for the shell's ``worker_hello`` — with nothing tying the two
   together. A port that bumped ``max`` in its bridge and not its shell would
   advertise one range and negotiate another, and every test in that port would
   still pass, because each side is self-consistent.

2. **Divergent copies of a shared fixture.** Corpora such as
   ``builder_golden.json`` are committed twice, byte-identical, under the Go and
   C# test trees. Regenerating one leaves the other asserting the old behaviour. ``ci/check_fuzz_corpus.sh``
   covers the two ``conformance/fuzz`` corpora and does not reach these.

3. **Capture-channel disagreement.** The capture wire's channel bytes are
   declared in Python, Go, TypeScript, Rust, C# and the C shim. An unknown channel is
   ignored by design, so a port missing one fails nothing -- it just quietly
   does less (Go lacked ``stats`` for as long as it existed). Every site must
   name the same channels with the same bytes.

4. **A protocol change that never reached the docs.** With ``--changed-against``,
   a diff that touches a wire-contract source without touching the protocol
   matrix fails. This is the "CI fails on stale matrix/docs when protocol
   changes" half of the guardrail; the first three run unconditionally.

Usage:
    uv run python scripts/check_protocol_drift.py
    uv run python scripts/check_protocol_drift.py --changed-against origin/main
"""

from __future__ import annotations

import argparse
import re
import subprocess
from hashlib import sha256
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

# (label, path, {bound: pattern}). Each pattern must capture exactly one integer.
# Kept as explicit per-language patterns rather than one loose regex so that a
# renamed or deleted constant fails loudly instead of silently matching nothing.
VERSION_SITES: tuple[tuple[str, str, dict[str, str]], ...] = (
    (
        "python/bridge.contracts",
        "packages/provide-uterm/src/provide/uterm/bridge/contracts.py",
        {
            "min": r"^MIN_PROTOCOL_VERSION\s*=\s*(\d+)",
            "max": r"^MAX_PROTOCOL_VERSION\s*=\s*(\d+)",
            "preferred": r"^PREFERRED_PROTOCOL_VERSION\s*=\s*(\d+)",
        },
    ),
    (
        "go/bridge.contracts",
        "packages/provide-uterm-go/bridge/contracts.go",
        {
            "min": r"\bMinProtocolVersion\s*=\s*(\d+)",
            "max": r"\bMaxProtocolVersion\s*=\s*(\d+)",
            "preferred": r"\bPreferredProtocolVersion\s*=\s*(\d+)",
        },
    ),
    (
        "go/shell.frame",
        "packages/provide-uterm-go/shell/frame.go",
        {
            "min": r"\bminProtocolVersion\s*=\s*(\d+)",
            "max": r"\bmaxProtocolVersion\s*=\s*(\d+)",
            "preferred": r"\bpreferredProtocolVersion\s*=\s*(\d+)",
        },
    ),
    (
        "csharp/Bridge.Contracts",
        "packages/provide-uterm-csharp/src/Provide.Uterm/Bridge/Contracts.cs",
        {
            "min": r"\bMinProtocolVersion\s*=\s*(\d+)\s*;",
            "max": r"\bMaxProtocolVersion\s*=\s*(\d+)\s*;",
            "preferred": r"\bPreferredProtocolVersion\s*=\s*(\d+)\s*;",
        },
    ),
    (
        "csharp/Shell.Frame",
        "packages/provide-uterm-csharp/src/Provide.Uterm/Shell/Frame.cs",
        {
            "min": r"\bMinProtocolVersion\s*=\s*(\d+)\s*;",
            "max": r"\bMaxProtocolVersion\s*=\s*(\d+)\s*;",
            "preferred": r"\bPreferredProtocolVersion\s*=\s*(\d+)\s*;",
        },
    ),
    (
        "typescript/bridge.contracts",
        "packages/provide-uterm-ts/src/bridge/contracts.ts",
        {
            "min": r"\bMIN_PROTOCOL_VERSION\s*=\s*(\d+)",
            "max": r"\bMAX_PROTOCOL_VERSION\s*=\s*(\d+)",
            "preferred": r"\bPREFERRED_PROTOCOL_VERSION\s*=\s*(\d+)",
        },
    ),
    (
        "rust/bridge.contracts",
        "packages/provide-uterm-rust/src/bridge/contracts.rs",
        {
            "min": r"^pub const MIN_PROTOCOL_VERSION: i64 = (\d+);",
            "max": r"^pub const MAX_PROTOCOL_VERSION: i64 = (\d+);",
            "preferred": r"^pub const PREFERRED_PROTOCOL_VERSION: i64 = (\d+);",
        },
    ),
)

# (label, path, pattern). The pattern captures (name, hex byte) for every channel
# the site declares; names are compared upper-cased, so ``ChannelGeometry`` and
# ``CHANNEL_GEOMETRY`` are one name. A site yielding nothing is an error.
CAPTURE_CHANNEL_SITES: tuple[tuple[str, str, str], ...] = (
    (
        "python/pty.capture",
        "packages/provide-uterm-platform/src/provide/uterm/pty/capture.py",
        r"^CHANNEL_([A-Z][A-Z0-9_]*)\s*=\s*(0x[0-9A-Fa-f]+)\b",
    ),
    (
        "go/pty.capture",
        "packages/provide-uterm-go/pty/capture.go",
        r"^\s*Channel([A-Z][A-Za-z0-9]*)\s*=\s*(0x[0-9A-Fa-f]+)\b",
    ),
    (
        "typescript/pty.capture",
        "packages/provide-uterm-ts/src/pty/capture.ts",
        r"^export const CHANNEL_([A-Z][A-Z0-9_]*)\s*=\s*(0x[0-9A-Fa-f]+)\b",
    ),
    (
        "rust/pty.captureframe",
        "packages/provide-uterm-rust/src/pty/captureframe.rs",
        r"^pub const CHANNEL_([A-Z][A-Z0-9_]*): u8 = (0x[0-9A-Fa-f]+);",
    ),
    (
        "csharp/pty.capture",
        "packages/provide-uterm-csharp/src/Provide.Uterm/Pty/CaptureConnector.cs",
        r"^\s*internal const byte Channel([A-Z][A-Za-z0-9]*) = (0x[0-9A-Fa-f]+);",
    ),
    (
        "c/native.capture",
        "packages/provide-uterm-platform/native/capture/capture.c",
        r"^#define\s+CHANNEL_([A-Z][A-Z0-9_]*)\s+(0x[0-9A-Fa-f]+)\b",
    ),
)

# Fixtures committed in more than one place that must stay byte-identical.
#
# Only one corpus was listed here at first, and the omission was not
# theoretical: the C# copy of frames/python_golden.json had already drifted from
# Go's, having lost `bytes_read`/`chunks_read` and `mcp_supported`/
# `vnc_supported`. That mattered because C# had no snapshot counters at all, so
# its private copy of the corpus was asserting that its own gap was correct --
# the corpus had stopped being shared evidence and become a second opinion.
#
# `.ci/check_goldens.sh` cannot reach any of these either: its `find_corpora`
# uses `-maxdepth 1` from each testdata/ directory and the C# copies live one
# level deeper. Until that is fixed, this list is the only thing holding them
# together.
TWINNED_FIXTURES: tuple[tuple[str, ...], ...] = (
    (
        "packages/provide-uterm-go/ctrlmsg/testdata/builder_golden.json",
        "packages/provide-uterm-csharp/tests/Provide.Uterm.Tests/testdata/ctrlmsg/builder_golden.json",
    ),
    (
        "packages/provide-uterm-go/frames/testdata/python_golden.json",
        "packages/provide-uterm-csharp/tests/Provide.Uterm.Tests/testdata/frames/python_golden.json",
    ),
    (
        "packages/provide-uterm-go/deckmux/testdata/python_golden.json",
        "packages/provide-uterm-csharp/tests/Provide.Uterm.Tests/testdata/deckmux/python_golden.json",
    ),
    (
        "packages/provide-uterm-go/emulator/testdata/python_golden.json",
        "packages/provide-uterm-csharp/tests/Provide.Uterm.Tests/testdata/emulator/python_golden.json",
    ),
    (
        "packages/provide-uterm-go/conformance/testdata/vectors.json",
        "packages/provide-uterm-csharp/tests/Provide.Uterm.Tests/testdata/conformance/vectors.json",
    ),
    (
        "packages/provide-uterm-go/tunnel/testdata/token_hash_golden.json",
        "packages/provide-uterm-csharp/tests/Provide.Uterm.Tests/testdata/tunnel/token_hash_golden.json",
    ),
    # The TypeScript -> C# copies (stream_redaction_golden.json among them) are
    # not listed: csharp_copies_of_ts_goldens() derives every one of them.
    # The session-logger corpus is generated beside the TS port
    # (gen_session_logger_golden.py); Go and C# replay its caller-payload
    # section (redaction, key-aware masking, depth cap) from their own copies.
    (
        "packages/provide-uterm-ts/testdata/session_logger_golden.json",
        "packages/provide-uterm-csharp/tests/Provide.Uterm.Tests/testdata/session_logger_golden.json",
        "packages/provide-uterm-go/sessionlogger/testdata/session_logger_golden.json",
    ),
    # The vt corpus is generated beside the TS port (gen_vt_golden.py); Go and
    # C# replay it, and its Unicode tables, from their own copies.
    (
        "packages/provide-uterm-ts/testdata/vt_golden.json",
        "packages/provide-uterm-go/vt/testdata/vt_golden.json",
        "packages/provide-uterm-csharp/tests/Provide.Uterm.Tests/testdata/vt_golden.json",
    ),
    # spec/ is the source here (scripts/generate_behavior_vectors.py writes all of
    # them); Python, Go and C# each keep a copy next to the tests that replay it.
    # TypeScript reads spec/ directly.
    (
        "spec/behavior_vectors.json",
        "packages/provide-uterm-csharp/tests/Provide.Uterm.Tests/testdata/behavior/behavior_vectors.json",
        "packages/provide-uterm-go/policy/testdata/behavior_vectors.json",
        "packages/provide-uterm-go/vnc/testdata/behavior_vectors.json",
        "packages/provide-uterm-go/transports/testdata/behavior_vectors.json",
        "packages/provide-uterm/tests/bridge/testdata/behavior_vectors.json",
        "packages/provide-uterm-go/pty/testdata/behavior_vectors.json",
        "packages/provide-uterm-platform/tests/pty/testdata/behavior_vectors.json",
    ),
)

# The C# test project keeps a COPY of most TypeScript corpora: every
# `*_golden.json` directly in its testdata/ with a same-named file in the
# TypeScript testdata/ is one. The TypeScript file is the source -- its
# generator re-derives it from the reference, and `.ci/check_goldens.sh` holds
# it there -- and the copy has no generator, so nothing re-derived it.
#
# Only one of them (stream_redaction) used to be listed above, and six others
# (chaos, guiroutes, serverjwt, session_logger, telnet_transport, ws_transport)
# drifted when their TypeScript sources were re-recorded. The C# test that
# compares them, SharedCorpusParityTests, matched none of the Makefile's
# TEST_BATCH filters, so it never ran and nothing reported the drift. Deriving
# the pairs means a new copy is held to its source without being remembered into
# a list. To re-sync a copy, copy the TypeScript file over it.
CSHARP_TESTDATA = "packages/provide-uterm-csharp/tests/Provide.Uterm.Tests/testdata"
TS_TESTDATA = "packages/provide-uterm-ts/testdata"


def csharp_copies_of_ts_goldens() -> tuple[tuple[str, str], ...]:
    """(TypeScript source, C# copy) for every C# corpus copied from a TypeScript one."""
    copies = sorted((ROOT / CSHARP_TESTDATA).glob("*_golden.json"))
    return tuple(
        (f"{TS_TESTDATA}/{copy.name}", f"{CSHARP_TESTDATA}/{copy.name}")
        for copy in copies
        if (ROOT / TS_TESTDATA / copy.name).is_file()
    )


# Touching any of these changes what goes on the wire.
PROTOCOL_SOURCES: tuple[str, ...] = (
    "spec/behavior.json",
    "spec/behavior_vectors.json",
    "spec/uterm-api.yaml",
    "spec/session_lifecycle_security_scenarios.json",
    "spec/fanout_security_scenarios.json",
    "spec/gateway_redirects.json",
    "spec/inspect_actions.json",
    "spec/tunnel_registration.json",
    "packages/provide-uterm/src/provide/uterm/bridge/schemas.py",
    *(path for _, path, _ in VERSION_SITES),
    *(path for _, path, _ in CAPTURE_CHANNEL_SITES),
)

# A protocol source may not move without the matrix that documents it moving too.
PROTOCOL_DOCS: tuple[str, ...] = (
    "docs/protocol-matrix.md",
    "docs/protocol/sessions.md",
    "docs/protocol/tunnels.md",
    "docs/protocol/capture.md",
    "docs/protocol/operations.md",
    "docs/protocol/typescript.md",
)


def check_versions() -> list[str]:
    """Require one agreed min/max/preferred triple across every port."""
    errors: list[str] = []
    observed: dict[str, dict[str, int]] = {}
    for label, relative, patterns in VERSION_SITES:
        path = ROOT / relative
        if not path.is_file():
            errors.append(f"{label}: missing declaration file {relative}")
            continue
        text = path.read_text(encoding="utf-8")
        bounds: dict[str, int] = {}
        for bound, pattern in patterns.items():
            match = re.search(pattern, text, re.MULTILINE)
            if match is None:
                errors.append(f"{label}: no {bound} protocol-version declaration in {relative}")
                continue
            bounds[bound] = int(match.group(1))
        if len(bounds) == len(patterns):
            observed[label] = bounds

    if len(observed) < len(VERSION_SITES):
        return errors

    reference_label, reference = next(iter(observed.items()))
    for label, bounds in observed.items():
        if bounds != reference:
            errors.append(f"protocol-version drift: {label} declares {bounds}, {reference_label} declares {reference}")
    return errors


def _channel_byte(value: int | None) -> str:
    return "absent" if value is None else f"0x{value:02x}"


def check_capture_channels() -> list[str]:
    """Require one agreed set of capture-wire channel bytes across every port."""
    errors: list[str] = []
    observed: dict[str, dict[str, int]] = {}
    for label, relative, pattern in CAPTURE_CHANNEL_SITES:
        path = ROOT / relative
        if not path.is_file():
            errors.append(f"{label}: missing declaration file {relative}")
            continue
        found = re.findall(pattern, path.read_text(encoding="utf-8"), re.MULTILINE)
        if not found:
            errors.append(f"{label}: no capture channel declarations in {relative}")
            continue
        observed[label] = {name.upper(): int(value, 16) for name, value in found}

    if len(observed) < 2:
        return errors

    reference_label, reference = next(iter(observed.items()))
    for label, channels in observed.items():
        if channels == reference:
            continue
        differences = []
        for name in sorted(set(reference) | set(channels)):
            theirs, ours = reference.get(name), channels.get(name)
            if theirs != ours:
                differences.append(f"{name} {_channel_byte(ours)} (vs {_channel_byte(theirs)})")
        errors.append(f"capture-channel drift: {label} vs {reference_label}: " + ", ".join(differences))
    return errors


def check_twinned_fixtures() -> list[str]:
    """Require every committed copy of a shared fixture to be byte-identical."""
    errors: list[str] = []
    for group in (*TWINNED_FIXTURES, *csharp_copies_of_ts_goldens()):
        digests: dict[str, str] = {}
        for relative in group:
            path = ROOT / relative
            if not path.is_file():
                errors.append(f"missing twinned fixture {relative}")
                continue
            digests[relative] = sha256(path.read_bytes()).hexdigest()
        if len(set(digests.values())) > 1:
            detail = ", ".join(f"{name}={digest[:12]}" for name, digest in sorted(digests.items()))
            errors.append(f"twinned fixture drift: {detail}")
    return errors


def _changed_files(ref: str) -> list[str]:
    result = subprocess.run(
        ["git", "diff", "--name-only", f"{ref}...HEAD"],
        cwd=ROOT,
        check=False,
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        raise RuntimeError(result.stderr.strip() or f"git diff against {ref} failed")
    return [line for line in result.stdout.splitlines() if line]


def check_docs_followed(ref: str) -> list[str]:
    """Require a protocol-source change to carry a protocol-doc change."""
    try:
        changed = set(_changed_files(ref))
    except RuntimeError as exc:
        return [f"could not diff against {ref}: {exc}"]

    touched_protocol = sorted(changed.intersection(PROTOCOL_SOURCES))
    if not touched_protocol:
        return []
    if changed.intersection(PROTOCOL_DOCS):
        return []
    return [
        "protocol sources changed without the protocol matrix: "
        + ", ".join(touched_protocol)
        + f" -- update {' or '.join(PROTOCOL_DOCS)} (or state in the PR why the wire contract is unchanged)"
    ]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--changed-against",
        metavar="REF",
        help="also require a protocol-doc update for any protocol-source change since REF",
    )
    args = parser.parse_args(argv)

    errors = [*check_versions(), *check_twinned_fixtures(), *check_capture_channels()]
    if args.changed_against:
        errors.extend(check_docs_followed(args.changed_against))

    if errors:
        print("protocol drift check failed:")
        for error in errors:
            print(f"- {error}")
        return 1
    print("protocol drift check passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
