#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""`DELETE /api/sessions` deletes what its filter says, and nothing if it is not all understood."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
from fastapi import HTTPException

from provide.uterm.server.routes._helpers import bulk_delete_filter

_CORPUS = json.loads(
    (Path(__file__).parents[3] / "provide-uterm-ts/testdata/bulkdelete_golden.json").read_text(encoding="utf-8")
)
_OBJECTS = [row for row in _CORPUS["cases"] if row["body"].startswith("{") and row["body"] != "{"]


@pytest.mark.parametrize("row", _OBJECTS, ids=lambda row: row["name"])
def test_the_filters_of_the_corpus(row: dict[str, Any]) -> None:
    body = json.loads(row["body"])
    if row["status"] == 200:
        assert bulk_delete_filter(body) == body["filter"]
        return
    if row["detail"] == "older_than_s must be a finite number" and body["filter"]["older_than_s"] is not None:
        # Any other age is judged where it is read.
        assert bulk_delete_filter(body) == body["filter"]
        return
    with pytest.raises(HTTPException) as refused:
        bulk_delete_filter(body)
    assert (refused.value.status_code, refused.value.detail) == (422, row["detail"])


def test_only_an_empty_filter_means_every_session() -> None:
    everything = [row["body"] for row in _CORPUS["cases"] if not row["left"]]
    assert everything == ['{"filter": {}}']
