#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
from __future__ import annotations

import importlib
import importlib.util
import os
import runpy
import sys
from collections.abc import Iterator
from pathlib import Path

import pytest

# --- Dev token: never the operator's own ------------------------------------
# Before anything below can import a server: modules here build one while being
# imported, which is too early for a fixture. See scripts/dev_token_isolation.py.
_isolation = runpy.run_path(
    str(next(p for d in Path(__file__).resolve().parents if (p := d / "scripts" / "dev_token_isolation.py").is_file()))
)
_isolation["isolate_dev_token"]()
default_dev_token_untouched = pytest.fixture(autouse=True, scope="session")(_isolation["default_dev_token_untouched"])
one_loop_per_app = runpy.run_path(
    str(next(p for d in Path(__file__).resolve().parents if (p := d / "scripts" / "one_loop_per_app.py").is_file()))
)["one_loop_per_app"]

# Several tests put a stand-in in place of the module ``websockets``. What is made from its
# classes has to be read before that, or such a test passes only behind another that did.
importlib.import_module("provide.uterm.transports.ws_dial")

_HERE = Path(__file__).resolve().parent


@pytest.fixture(autouse=True, scope="session")
def _no_ambient_ssh_agent() -> Iterator[None]:
    """Hide the developer's SSH agent from the suite.

    asyncssh's client offers every identity the agent holds before it reaches
    the key a test configured. Against these stub servers that negotiation never
    completes, so the connection sits in auth until the timeout fires. Nine
    tests failed this way -- five in the end-to-end tests of an SSH gateway, four
    across the two test_app modules -- taking five minutes a run on any machine
    with gnome-keyring or ssh-agent running.

    CI has no agent, so CI never saw it, and the failures read as a local
    environment missing something when what it had was one thing too many.

    Nothing here should consult an agent: every SSH test supplies its own key.
    """

    previous = os.environ.pop("SSH_AUTH_SOCK", None)
    try:
        yield
    finally:
        if previous is not None:
            os.environ["SSH_AUTH_SOCK"] = previous


def _load_part(name: str) -> None:
    part_path = _HERE / name
    module_name = f"{__package__}.{part_path.stem}" if __package__ else f"{__name__}.{part_path.stem}"
    spec = importlib.util.spec_from_file_location(module_name, part_path)
    if spec is None or spec.loader is None:
        raise ImportError(f"Unable to load split test module: {part_path}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[module_name] = module
    spec.loader.exec_module(module)
    for key, value in vars(module).items():
        if key.startswith("__") and key not in {"__doc__"}:
            continue
        globals().setdefault(key, value)


_load_part("conftest_part1.py")
_load_part("conftest_part2.py")


# --- Hypothesis: shared profiles + one repo-root example database -----------
# This package carries its own [tool.pytest.ini_options], so pytest sets rootdir
# to the package directory and never loads the repo-root conftest — hence the
# duplicated hook. Skips itself inside mutmut's mutants/ tree (the profiles
# module is not copied there). See hypothesis_profiles.py for the rationale.
def _activate_hypothesis_profiles(repo_root: Path) -> None:
    module_path = repo_root / "hypothesis_profiles.py"
    if not module_path.exists():
        return
    spec = importlib.util.spec_from_file_location("uterm_hypothesis_profiles", module_path)
    if spec is None or spec.loader is None:  # pragma: no cover - defensive
        return
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    module.activate()


_activate_hypothesis_profiles(_HERE.parents[2])


@pytest.fixture
def webhook_registration_dns(monkeypatch: pytest.MonkeyPatch) -> None:
    """Registration checks DNS separately from the delivery resolver passed to WebhookManager."""
    from provide.uterm.server import webhooks

    def resolve(hostname: str) -> tuple[str, ...]:
        assert hostname == "example.com"
        return ("93.184.216.34",)

    monkeypatch.setattr(webhooks, "_resolve_hostname_sync", resolve)
