#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Root conftest — copied by mutmut to mutants/conftest.py.

When mutmut runs pytest from mutants/, this file ensures that
source imports resolve to the mutated copies rather than the
editable install in .venv.
"""

from __future__ import annotations

import os
import runpy
import sys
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

# macOS aborts any process that calls into SystemConfiguration after fork()ing
# without exec, and mutmut runs every mutant by forking and then calling
# pytest.main() in-process. urllib's proxy discovery is such a call, and both
# HTTP clients reach it: httpx2 via getproxies() when a client is constructed,
# and websockets via proxy_bypass() when a client connects. The abort kills the
# whole test process, which mutmut records as "segfault" -- a state that is not
# in BAD_MUTANT_STATES, so the gate reports bad_total: 0 with an empty survivor
# list and still fails on killed/total.
#
# Both entry points take the ENVIRONMENT path whenever getproxies_environment()
# is non-empty, and never touch the framework. Setting a proxy variable plus a
# blanket no_proxy therefore keeps the resolution pure-Python while meaning
# "never proxy", which is what the test suite wants regardless.
#
# See docs/engineering/mutmut-survivors-triage.md (app/factory_impl.py).
if sys.platform == "darwin":  # pragma: no cover - environment shaping, not behaviour
    os.environ.setdefault("no_proxy", "*")
    os.environ.setdefault("NO_PROXY", "*")
    os.environ.setdefault("http_proxy", "")
    os.environ.setdefault("HTTP_PROXY", "")

if not os.environ.get("MUTANT_UNDER_TEST"):
    _ROOT = Path(__file__).resolve().parent
    _PACKAGE_SRCS = [
        _ROOT / "packages" / "provide-uterm" / "src",
        _ROOT / "packages" / "provide-uterm-server" / "src",
        _ROOT / "packages" / "provide-uterm-cloudflare" / "src",
        _ROOT / "packages" / "provide-uterm-platform" / "src",
        _ROOT / "packages" / "provide-uterm-client" / "src",
    ]
    for _src in reversed(_PACKAGE_SRCS):
        _src_str = str(_src)
        if _src_str in sys.path:
            sys.path.remove(_src_str)
        sys.path.insert(0, _src_str)

if os.environ.get("MUTANT_UNDER_TEST"):
    _here = Path(__file__).resolve().parent  # mutants/ when run by mutmut
    # Prepend mutated source copies so they take priority over the editable install.
    _inserted = False
    _src = _here / "src"
    if _src.exists() and str(_src) not in sys.path:
        sys.path.insert(0, str(_src))
        _inserted = True
    # Flush already-imported provide modules so Python re-imports them from the
    # mutants copies above rather than the editable-install paths cached in
    # sys.modules before this conftest ran.
    if _inserted:
        for _mod in list(sys.modules):
            if _mod == "provide" or _mod.startswith("provide."):
                del sys.modules[_mod]

_here_for_reorder = Path(__file__).resolve().parent
_mutants_src = _here_for_reorder / "src"
if _mutants_src.exists():
    # Ensure mutants/src stays at the front of sys.path even if subsequent
    # conftest runs (e.g. clean-test phase with MUTANT_UNDER_TEST='') re-insert
    # mutants/packages/*/src paths ahead of it.  This guarantees the trampoline
    # module is imported instead of the original copy in mutants/packages/.
    _mutants_src_str = str(_mutants_src)
    if _mutants_src_str in sys.path:
        sys.path.remove(_mutants_src_str)
    sys.path.insert(0, _mutants_src_str)

    # mutmut calls set_start_method('fork') in the parent process; the forked
    # pytest worker inherits the already-set context, so the trampoline's second
    # call to set_start_method('fork') raises RuntimeError.  Suppress it.
    # multiprocessing.set_start_method is a module-level bound method captured
    # at import time, so we must patch the module attribute directly.
    import multiprocessing as _mp

    _orig_set_start = _mp.set_start_method

    def _safe_set_start(method: str, force: bool = False) -> None:
        import contextlib

        with contextlib.suppress(RuntimeError):
            _orig_set_start(method, force=force)

    _mp.set_start_method = _safe_set_start  # type: ignore[attr-defined]

    # On macOS, calling setproctitle() in a forked child causes SIGSEGV.
    # Register an at-fork handler (runs in the child before any user code)
    # to replace the setproctitle binding in mutmut's module namespace with
    # a no-op, so the child survives long enough to run the mutated tests.
    # The guard applies to all mutmut phases: "stats", "fail", and actual mutant names.
    def _noop_setproctitle_in_child() -> None:
        try:
            import mutmut.__main__ as _mm

            _mm.setproctitle = lambda _t: None  # type: ignore[attr-defined]
        except Exception:  # pragma: no cover
            pass

    if hasattr(os, "register_at_fork"):  # POSIX-only; no fork() on Windows
        os.register_at_fork(after_in_child=_noop_setproctitle_in_child)


# --- mutmut: keep application logging off stdout ---------------------------
# When pytest runs from the mutants/ tree (ANY mutmut phase — stats, clean, or a
# mutant), structlog/stdlib-logging StreamHandlers write application logs to
# stdout. mutmut multiplexes its worker results over stdout, so a stray log line
# — or the "--- Logging error ---" report stdlib logging prints when a handler's
# stream is already closed (``ValueError: I/O operation on closed file`` during
# lifespan/teardown) — corrupts mutmut's bookkeeping and crashes it (observed:
# ``KeyError`` -> every mutant reported ``not_checked`` -> score 0). This hit
# server perimeter files (heavy create_server_app logging) once their gate
# actually ran. Patch ``StreamHandler.emit`` to skip stdout and swallow
# closed-stream errors so stdout stays a clean IPC channel. ``caplog`` writes to
# a ``StringIO`` (not stdout), so log capture is unaffected.
if Path(__file__).resolve().parent.name == "mutants" and (Path(__file__).resolve().parent / "src").exists():
    import logging as _logging

    _logging.raiseExceptions = False
    _orig_stream_emit = _logging.StreamHandler.emit

    def _mutmut_safe_emit(self: _logging.StreamHandler, record: _logging.LogRecord) -> None:  # type: ignore[type-arg]
        _stream = getattr(self, "stream", None)
        if _stream in (sys.stdout, getattr(sys, "__stdout__", None)):
            return
        try:
            _orig_stream_emit(self, record)
        except (ValueError, OSError):
            # A closed stream during teardown is harmless; drop the record.
            pass

    _logging.StreamHandler.emit = _mutmut_safe_emit  # type: ignore[method-assign]


# --- mutmut: run kill-suites first --------------------------------------------
# mutmut hands pytest a mutant's covering tests from a set, so their order is
# arbitrary, and it runs them with ``-x``. For a mutant that turns a loop into
# an infinite one (``i += 1`` -> ``i = 1`` in CommandSplitter.split), whichever
# covering test runs first decides the outcome: a kill-suite bounds the call and
# fails in under a second, but an ordinary test that happens to call the same
# code spins until mutmut's CPU limit and the mutant is recorded as ``timeout``
# -- a gate failure, not a kill. Running the dedicated kill-suites (fast, and
# written to bound every call) ahead of everything else makes the outcome
# independent of set order, and lets ``-x`` stop sooner on every other mutant.
def pytest_collection_modifyitems(config: pytest.Config, items: list[pytest.Item]) -> None:
    if not os.environ.get("MUTANT_UNDER_TEST"):
        return
    items.sort(key=lambda item: "kill" not in item.path.name)


# --- Hypothesis: shared profiles + one repo-root example database -----------
# See hypothesis_profiles.py for the full rationale. Loaded by file path rather
# than ``import`` because the repo root is deliberately NOT on sys.path (it
# holds a ``tests/`` and a ``scripts/`` directory that would shadow package
# names). The ``.exists()`` check doubles as the mutmut guard: mutmut copies
# this conftest into ``mutants/`` but not the profiles module, so the block
# no-ops there and mutant-induced counterexamples never enter the shared corpus.
def _activate_hypothesis_profiles(repo_root: Path) -> None:
    import importlib.util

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


_activate_hypothesis_profiles(Path(__file__).resolve().parent)
