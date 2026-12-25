#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a run of ``dotnet test`` did, by its results file (TRX).

The exit code does not say it: 1 stands for a failed test and for a test host
that was killed alike, and 0 for "all passed" and for "there was nothing to run".
"""

from __future__ import annotations

import xml.etree.ElementTree as ET  # nosec
from dataclasses import dataclass
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from pathlib import Path


@dataclass(frozen=True)
class Results:
    """What the results file of one run of the tests says."""

    executed: int
    failures: tuple[str, ...]  # the first line of each failed test's message
    broken: str = ""  # why the file says nothing about the code


def read_results(path: Path) -> Results:
    """Read a results file; one that is missing or no XML is a broken run."""
    try:
        root = ET.parse(path).getroot()  # noqa: S314  # nosec
    except (OSError, ET.ParseError) as error:
        return Results(0, (), f"no results of the tests: {error}")
    ns = {"t": root.tag.partition("}")[0].lstrip("{")}
    failures = tuple(
        (one.findtext(".//t:Message", "", ns).strip().splitlines() or ["no message"])[0]
        for one in root.findall(".//t:UnitTestResult[@outcome='Failed']", ns)
    )
    counters = root.find(".//t:Counters", ns)
    executed = int(counters.get("executed", "0")) if counters is not None else 0
    aborted = [text for one in root.findall(".//t:RunInfo/t:Text", ns) if "run was aborted" in (text := one.text or "")]
    return Results(executed, failures, aborted[0].splitlines()[0] if aborted else "")
