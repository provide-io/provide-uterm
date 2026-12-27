#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Logging, reload, and atomicity survivor tests for detector.py."""

from __future__ import annotations

import logging
from typing import Any

import pytest

from provide.uterm.detection.detector import (
    DetectorPatternCompileError,
    PromptDetector,
)


class TestDiagnosticsRegionLogPayload:
    """Screen size and cursor diagnostics must not include terminal content."""

    def test_region_log_records_cursor_and_length(self, caplog: pytest.LogCaptureFixture) -> None:
        d = PromptDetector([{"id": "p", "regex": r"will-not-match"}])
        screen = "hello-world-this-is-a-screen-tail"
        with caplog.at_level(logging.DEBUG, logger="provide.uterm.detection.detector"):
            d.detect_prompt_with_diagnostics({"screen": screen, "cursor": {"x": 0, "y": 0}, "cursor_at_end": True})
        region_logs = [r for r in caplog.records if "prompt_detection_region" in r.getMessage()]
        assert region_logs
        msg = region_logs[0].getMessage()
        # cursor_in_region segment must be True/False (real screen has
        # cursor at y=0, last_idx=0 → cursor_in_region=True).
        assert "cursor_in_region=True" in msg
        assert f"region_len={len(screen)}" in msg
        assert screen not in caplog.text

    def test_no_match_log_records_screen_length(self, caplog: pytest.LogCaptureFixture) -> None:
        d = PromptDetector([{"id": "p", "regex": r"will-not-match"}])
        screen = "screen-content-end"
        with caplog.at_level(logging.DEBUG, logger="provide.uterm.detection.detector"):
            d.detect_prompt_with_diagnostics({"screen": screen, "cursor": {"x": 0, "y": 0}, "cursor_at_end": True})
        no_match_logs = [r for r in caplog.records if "prompt_detection_no_match" in r.getMessage()]
        assert no_match_logs
        msg = no_match_logs[0].getMessage()
        assert f"screen_len={len(screen)}" in msg
        assert screen not in caplog.text


class TestRunTwoPassMatchLogPayload:
    """Log-arg mutations in the match-success paths of _run_two_pass_detection."""

    def test_region_log_omits_rule_values(self, caplog: pytest.LogCaptureFixture) -> None:
        d = PromptDetector([{"id": "myprompt", "regex": r"user", "input_type": "my_special_type"}])
        with caplog.at_level(logging.INFO, logger="provide.uterm.detection.detector"):
            d.detect_prompt_with_diagnostics({"screen": "user", "cursor": {"x": 0, "y": 0}, "cursor_at_end": True})
        logs = [r for r in caplog.records if "prompt_detection_matched_region" in r.getMessage()]
        assert logs
        assert logs[0].getMessage() == "prompt_detection_matched_region"

    def test_full_screen_log_omits_rule_values(self, caplog: pytest.LogCaptureFixture) -> None:
        # Put the unique target at line 0, then enough tail content so the
        # region (last 12 lines) doesn't contain "uniquetoken".
        screen = "uniquetoken\n" + "\n".join(f"line{i}" for i in range(30))
        d = PromptDetector(
            [
                {
                    "id": "fullprompt",
                    "regex": r"uniquetoken",
                    "input_type": "fullkind",
                    "expect_cursor_at_end": True,
                }
            ]
        )
        with caplog.at_level(logging.INFO, logger="provide.uterm.detection.detector"):
            d.detect_prompt_with_diagnostics({"screen": screen, "cursor": {"x": 0, "y": 0}, "cursor_at_end": True})
        logs = [r for r in caplog.records if "prompt_detection_matched_full" in r.getMessage()]
        assert logs
        assert logs[0].getMessage() == "prompt_detection_matched_full"


class TestFallbackLogPayload:
    def test_fallback_log_omits_rule_values(self, caplog: pytest.LogCaptureFixture) -> None:
        d = PromptDetector([{"id": "fallbackid", "regex": r"user", "expect_cursor_at_end": True}])
        # Long screen → full-screen pass → cursor_miss candidate recorded.
        screen = "\n".join(f"line{i}" for i in range(30)) + "\nuser"
        with caplog.at_level(logging.WARNING, logger="provide.uterm.detection.detector"):
            d.detect_prompt_with_diagnostics(
                {
                    "screen": screen,
                    "cursor_at_end": False,
                    "has_trailing_space": True,
                    "cursor": {"x": 0, "y": 0},
                }
            )
        logs = [r for r in caplog.records if "prompt_detection_cursor_heuristic_fallback" in r.getMessage()]
        assert logs
        assert logs[0].getMessage() == "prompt_detection_cursor_heuristic_fallback"


class TestNoMatchLogFailuresPayload:
    def test_failures_stay_in_diagnostics(self, caplog: pytest.LogCaptureFixture) -> None:
        d = PromptDetector([{"id": "partial", "regex": r"user", "expect_cursor_at_end": True}])
        # Long screen → full-screen pass evaluates the strict pattern →
        # cursor_position diagnostic recorded. has_trailing_space=False so
        # the fallback doesn't fire → the no-match ERROR log emits.
        screen = "\n".join(f"line{i}" for i in range(30)) + "\nuser"
        with caplog.at_level(logging.ERROR, logger="provide.uterm.detection.detector"):
            diag = d.detect_prompt_with_diagnostics(
                {
                    "screen": screen,
                    "cursor_at_end": False,
                    "has_trailing_space": False,
                    "cursor": {"x": 0, "y": 0},
                }
            )
        logs = [r for r in caplog.records if "prompt_detection_failed" in r.getMessage()]
        assert logs
        failures = diag.regex_matched_but_failed
        assert failures[0]["pattern_id"] == "partial"
        assert failures[0]["reason"] == "cursor_position"
        assert logs[0].getMessage() == f"prompt_detection_failed partial_matches={len(failures)}"


# ---------------------------------------------------------------------------
# reload_patterns — the _compiled_no_cursor_end_req filter
# ---------------------------------------------------------------------------


class TestReloadPatternsFilter:
    """``reload_patterns`` rebuilds ``_compiled_no_cursor_end_req``.

    The filter ``not bool(pat.get("expect_cursor_at_end", True))`` is
    observable via the size of ``_compiled_no_cursor_end_req`` after
    reload — patterns with ``expect_cursor_at_end=False`` end up in the
    list; the rest don't.
    """

    def _patterns_with_one_no_cursor(self) -> list[dict[str, Any]]:
        return [
            {"id": "needs_cursor", "regex": r"a", "expect_cursor_at_end": True},
            {"id": "lenient", "regex": r"b", "expect_cursor_at_end": False},
            {"id": "default_required", "regex": r"c"},  # default True
        ]

    def test_reload_filter_uses_expect_cursor_at_end_key(self) -> None:
        """Targets reload_patterns mutants 6 (key=None), 9 (drop kwarg).

        Both mutants make ``pat.get`` always return None → ``not bool(None)``
        is True → ALL patterns end up in the filtered list.
        """
        d = PromptDetector([{"id": "x", "regex": r"x"}])
        d.reload_patterns(self._patterns_with_one_no_cursor())
        # Original: only "lenient" lands in the no-cursor list (1 entry).
        # Mutant 6/9: all 3 patterns land in the list.
        assert len(d._compiled_no_cursor_end_req) == 1
        assert d._compiled_no_cursor_end_req[0][1]["id"] == "lenient"

    def test_reload_filter_default_true_excludes_pattern_without_key(self) -> None:
        """Targets reload_patterns mutants 7 (default=None), 12 (default=False).

        With the original default True, a pattern lacking the key is
        EXCLUDED. With mutant defaults None/False, ``not bool(default)``
        is True → INCLUDED.
        """
        d = PromptDetector([{"id": "x", "regex": r"x"}])
        d.reload_patterns([{"id": "default_required", "regex": r"c"}])  # no key
        # Original: 0 patterns in the no-cursor list.
        # Mutants 7/12: 1 pattern (the default-True / default-False flip).
        assert len(d._compiled_no_cursor_end_req) == 0

    def test_reload_compiled_legacy_attr_equals_compiled_all(self) -> None:
        """Targets reload_patterns mutant 13 — ``self._compiled = None``."""
        d = PromptDetector([{"id": "x", "regex": r"x"}])
        d.reload_patterns([{"id": "a", "regex": r"a"}, {"id": "b", "regex": r"b"}])
        # Legacy attribute exists and points to the same list.
        assert d._compiled is not None
        assert d._compiled is d._compiled_all
        assert len(d._compiled) == 2


class TestAddPatternLegacyCompiledAttr:
    """``add_pattern`` rebuilds the legacy ``_compiled`` attr."""

    def test_add_pattern_compiled_legacy_attr_set_to_compiled_all(self) -> None:
        """Targets add_pattern mutant 13 — ``self._compiled = None``."""
        d = PromptDetector([{"id": "x", "regex": r"x"}])
        d.add_pattern({"id": "y", "regex": r"y"})
        assert d._compiled is not None
        assert d._compiled is d._compiled_all
        assert len(d._compiled) == 2


class TestPatternMutationAtomicity:
    """add_pattern / reload_patterns must be atomic (compile-then-swap).

    In strict mode a bad pattern must roll back so the detector is never
    left holding a poisoned ``_patterns`` list that re-raises forever.
    """

    def test_add_bad_pattern_strict_does_not_wedge_detector(self) -> None:
        det = PromptDetector(patterns=[{"id": "ok", "regex": "ready>"}], strict=True)
        with pytest.raises(DetectorPatternCompileError):
            det.add_pattern({"id": "bad", "regex": "("})  # invalid regex
        # State must be unchanged: the good pattern still works.
        assert det.pattern_count == 1
        # A subsequent good add must succeed (not re-raise on a poisoned list).
        det.add_pattern({"id": "ok2", "regex": "done>"})
        assert det.pattern_count == 2
        assert len(det._compiled_all) == 2

    def test_add_bad_pattern_strict_rolls_back_compiled(self) -> None:
        det = PromptDetector(patterns=[{"id": "ok", "regex": "ready>"}], strict=True)
        compiled_before = det._compiled_all
        with pytest.raises(DetectorPatternCompileError):
            det.add_pattern({"id": "bad", "regex": "("})
        # Compiled artifacts untouched by the failed add.
        assert det._compiled_all is compiled_before
        assert det._compiled is det._compiled_all
        assert len(det._compiled_all) == 1

    def test_reload_bad_pattern_strict_rolls_back(self) -> None:
        det = PromptDetector(patterns=[{"id": "ok", "regex": "ready>"}], strict=True)
        with pytest.raises(DetectorPatternCompileError):
            det.reload_patterns([{"id": "bad", "regex": "("}])
        # Original good pattern is preserved, not replaced by the bad set.
        assert det.pattern_count == 1
        assert det._patterns[0]["id"] == "ok"
        # Recovery still works.
        det.reload_patterns([{"id": "ok2", "regex": "done>"}])
        assert det.pattern_count == 1
        assert det._patterns[0]["id"] == "ok2"

    def test_add_good_pattern_strict_commits(self) -> None:
        det = PromptDetector(patterns=[{"id": "ok", "regex": "ready>"}], strict=True)
        det.add_pattern({"id": "ok2", "regex": "done>"})
        assert det.pattern_count == 2
        assert [p["id"] for p in det._patterns] == ["ok", "ok2"]
