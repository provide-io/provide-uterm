#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for which drivers exist and which are missing.

The failure this guards against is an incomplete matrix reading like a
complete one — five green cells and twenty-five green cells print the same
summary — so every gap has to come back named.
"""

from __future__ import annotations

from pathlib import Path

from harness.registry import CLIENT, LANGUAGES, REGISTRY, REPO_ROOT, SERVER, Registration, available


class TestTheRealRegistry:
    def test_it_knows_about_every_language_in_the_repository(self) -> None:
        assert {registration.language for registration in REGISTRY} == set(LANGUAGES)

    def test_python_is_available_in_both_roles(self) -> None:
        # The reference is the one driver that must always be there: without
        # it there is nothing for the other cells to be compared against.
        found = available(REPO_ROOT, only=["python"])
        assert [spec.language for spec in found.servers] == ["python"]
        assert [spec.language for spec in found.clients] == ["python"]
        assert found.gaps == ()

    def test_typescript_is_available_in_both_roles(self) -> None:
        # It was client-only until its server was built; the roles it is
        # registered with are what decides whether the matrix runs that row,
        # so a regression there would quietly halve the matrix.
        registration = next(one for one in REGISTRY if one.language == "typescript")
        assert registration.roles == frozenset({CLIENT, SERVER})
        found = available(REPO_ROOT, only=["typescript"])
        assert [spec.language for spec in found.servers] == ["typescript"]
        assert found.gaps == ()

    def test_each_client_registration_declares_its_static_capabilities(self) -> None:
        specs = {registration.language: registration.build(REPO_ROOT) for registration in REGISTRY}

        assert specs["python"].client_capabilities == (
            "status.observed",
            "hijack.ws",
            "hijack.rest",
            "fanout.rest.strict",
        )
        assert specs["go"].client_capabilities == (
            "hijack.rest",
            "sessions.rest",
            "http.raw",
            "auth.dev_token",
            "status.observed",
            "fanout.rest.strict",
        )
        assert specs["csharp"].client_capabilities == specs["go"].client_capabilities
        assert specs["rust"].client_capabilities == specs["go"].client_capabilities
        assert specs["typescript"].client_capabilities == (
            "hijack.rest",
            "status.observed",
            "fanout.rest.strict",
        )

    def test_rust_runs_in_both_roles_once_its_binary_is_built(self, tmp_path: Path) -> None:
        # Never compiled inside a cell, so what is missing is the binary and
        # the gap has to say which.
        gaps = available(tmp_path, only=["rust"]).gaps
        assert gaps == ("rust: not built (packages/provide-uterm-rust/target/release/uterm-live-driver missing)",)

        binary = tmp_path / "packages/provide-uterm-rust/target/release/uterm-live-driver"
        binary.parent.mkdir(parents=True)
        binary.write_text("")
        found = available(tmp_path, only=["rust"])
        assert [spec.command for spec in found.servers] == [(str(binary),)]
        assert [spec.language for spec in found.clients] == ["rust"]
        assert found.gaps == ()

    def test_a_language_that_is_only_a_client_says_so_rather_than_vanishing(self, tmp_path: Path) -> None:
        # Written against a driver made up here rather than a real one: every
        # language in the repository now has both roles, and the case this
        # guards — a client-only driver silently missing from the server
        # column — has to keep being covered anyway.
        (tmp_path / "there").write_text("")
        registration = Registration(
            language="client-only",
            roles=frozenset({CLIENT}),
            build=lambda root: REGISTRY[0].build(root),
            needs_files=("there",),
            needs_tools=(),
            note="no server driver was ever written",
        )
        found = available(tmp_path, only=["client-only"], registry=[registration])
        assert found.servers == ()
        assert [spec.language for spec in found.clients] == ["python"]
        assert any("no server role" in gap for gap in found.gaps)
        assert any("no server driver was ever written" in gap for gap in found.gaps)

    def test_the_cell_count_is_reported_so_a_short_matrix_is_visible(self) -> None:
        found = available(REPO_ROOT, only=["python", "typescript"])
        assert found.cell_count == len(found.servers) * len(found.clients)


class TestMissingDrivers:
    def test_a_driver_whose_files_are_not_there_is_a_gap_not_a_crash(self, tmp_path: Path) -> None:
        found = available(tmp_path, only=["python"])
        assert found.servers == ()
        assert found.clients == ()
        assert "not built" in found.gaps[0]

    def test_the_gap_names_the_file_that_is_missing(self, tmp_path: Path) -> None:
        assert "driver.py" in available(tmp_path, only=["python"]).gaps[0]

    def test_a_driver_whose_toolchain_is_absent_is_a_gap(self, tmp_path: Path) -> None:
        (tmp_path / "there").write_text("")
        registration = Registration(
            language="go",
            roles=frozenset({CLIENT, SERVER}),
            build=lambda root: (_ for _ in ()).throw(AssertionError("must not be built")),
            needs_files=("there",),
            needs_tools=("a-compiler-nobody-has",),
        )
        found = available(tmp_path, registry=[registration])
        assert found.gaps == ("go: a-compiler-nobody-has not on PATH",)

    def test_asking_for_one_language_does_not_run_the_others(self, tmp_path: Path) -> None:
        # `--servers go` must not report the absence of every other language.
        assert available(tmp_path, only=["python"]).gaps == available(tmp_path, only=["python"]).gaps
        assert len(available(tmp_path, only=["python"]).gaps) == 1
