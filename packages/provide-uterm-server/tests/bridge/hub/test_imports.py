#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#

"""The event bus works independently of the hosted server."""

from __future__ import annotations

import importlib
import subprocess
import sys
from pathlib import Path

from provide.uterm.server.bridge import hub


def test_event_bus_does_not_initialize_the_rest_of_the_hub() -> None:
    # Test collection has already imported the server in this interpreter.
    probe = """
import sys
sys.path[:0] = sys.argv[1:]
from provide.uterm.server.bridge import hub
from provide.uterm.server.bridge.hub.event_bus import EventBus
assert hub.EventBus is EventBus
assert set(hub.__all__) <= set(dir(hub))
for module in ("core", "ext", "resume"):
    assert f"{hub.__name__}.{module}" not in sys.modules, module
assert "fastapi" not in sys.modules
from provide.uterm.server.bridge.hub import TermHub
assert TermHub is hub.TermHub
"""
    package = Path(__file__).resolve().parents[3]
    core = package.parent / "provide-uterm" / "src"
    result = subprocess.run(
        [sys.executable, "-I", "-B", "-c", probe, str(package / "src"), str(core)],
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    assert result.returncode == 0, result.stderr


def test_hub_exports_are_the_original_types() -> None:
    for module, names in (
        (
            "core",
            ("BrowserRoleResolutionError", "BrowserRoleResolver", "HijackStateCallback", "ResumeCallback", "TermHub"),
        ),
        ("ext", ("NoOpPolicyGate", "PolicyContext", "PolicyDecision", "PolicyGate")),
        ("resume", ("ControlPlaneResumeStore", "InMemoryResumeStore", "ResumeSession", "ResumeTokenStore")),
    ):
        origin = importlib.import_module(f"{hub.__name__}.{module}")
        for name in names:
            assert name in dir(hub)
            assert getattr(hub, name) is getattr(origin, name)
    assert not hasattr(hub, "missing_hub_export")
