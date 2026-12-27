#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The license gate checks the complete declaration from the preferred source."""

from __future__ import annotations

import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))
from scripts import check_licenses


@pytest.mark.parametrize(
    ("expression", "classifier", "metadata", "expected"),
    [
        ("MIT", "MIT License", "MIT", 0),
        ("UNKNOWN", "MIT License", "Full text of the MIT license", 0),
        ("UNKNOWN", "Apache Software License; MIT License", "MIT OR Apache-2.0", 0),
        ("UNKNOWN", "UNKNOWN", "MIT", 0),
        ("MIT OR LicenseRef-Proprietary", "MIT License", "MIT", 1),
        ("UNKNOWN", "MIT License; Proprietary", "MIT", 1),
        ("UNKNOWN", "UNKNOWN", "Proprietary", 1),
    ],
)
def test_license_gate(
    monkeypatch: pytest.MonkeyPatch,
    expression: str,
    classifier: str,
    metadata: str,
    expected: int,
) -> None:
    package: check_licenses.Package = {
        "Name": "example",
        "Version": "1.0",
        "License-Expression": expression,
        "License-Classifier": classifier,
        "License-Metadata": metadata,
    }
    monkeypatch.setattr(check_licenses, "_get_installed_licenses", lambda: [package])
    assert check_licenses.main() == expected
