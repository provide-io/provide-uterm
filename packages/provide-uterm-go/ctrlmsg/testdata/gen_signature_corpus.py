#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Sign every row of signature_corpus.json with the REAL Python builder.

Run from the repo root:

    uv run python packages/provide-uterm-go/ctrlmsg/testdata/gen_signature_corpus.py

The rows are the inputs: 544 combinations of subject, fingerprint, transport,
secret and claims, the claims as JSON text because 1 and 1.0 sign differently.
Only the ``signature`` column is computed. It covers the ASCII text

    [1,subject,fingerprint,transport,claims]

as json.dumps writes it with sort_keys=True and separators=(",", ":"), and an
absent ``claims`` signs as {}. packages/provide-uterm/tests/
test_identity_signature_corpus.py holds the committed file to the reference.
Copy the result over the C# copy (scripts/check_protocol_drift.py compares them).
"""

from __future__ import annotations

import json
import pathlib

from provide.uterm.control_channel_builders import make_identity

CORPUS = pathlib.Path(__file__).with_name("signature_corpus.json")


def main() -> None:
    rows = json.loads(CORPUS.read_text(encoding="utf-8"))
    for row in rows:
        row["signature"] = make_identity(
            row["subject"],
            claims=json.loads(row["claims_json"]) if row["has_claims"] else None,
            fingerprint=row["fingerprint"],
            transport=row["transport"],
            secret=row["secret"],
        )["signature"]
    CORPUS.write_text(json.dumps(rows, indent=1, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {CORPUS} ({len(rows)} rows)")


if __name__ == "__main__":
    main()
