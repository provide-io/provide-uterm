#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The shared identity-signature corpus, replayed against the reference.

The ports sign the same 544 rows. The signed text is built here from its
definition, so the builder and the corpus cannot be wrong together.
"""

from __future__ import annotations

import hashlib
import hmac
import json
from pathlib import Path

from provide.uterm.control_channel_builders import make_identity
from provide.uterm.deckmux import parse_identity_frame

_CORPUS = Path(__file__).resolve().parents[2] / "provide-uterm-go" / "ctrlmsg" / "testdata" / "signature_corpus.json"


def test_every_row_is_signed_as_defined_and_verifies() -> None:
    rows = json.loads(_CORPUS.read_text(encoding="utf-8"))
    assert len(rows) == 544
    for index, row in enumerate(rows):
        claims = json.loads(row["claims_json"]) if row["has_claims"] else None
        fields = [1, row["subject"], row["fingerprint"], row["transport"], claims or {}]
        text = json.dumps(fields, sort_keys=True, separators=(",", ":"), ensure_ascii=True)
        signature = hmac.new(row["secret"].encode(), text.encode("ascii"), hashlib.sha256).hexdigest()
        assert row["signature"] == signature, index

        frame = make_identity(
            row["subject"],
            claims=claims,
            fingerprint=row["fingerprint"],
            transport=row["transport"],
            secret=row["secret"],
        )
        assert frame["signature"] == signature, index
        assert parse_identity_frame(frame, expected_secret=row["secret"]) is not None, index
