//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useState } from "react";
import type { SshKey, SshKeyRefusal } from "../../api/types";
import styles from "./SshKeysPage.module.css";

const REFUSED: Record<SshKeyRefusal, string> = {
  idle_key: "Paused: its owner has not signed in for a while",
  expired_key: "Expired",
};

interface SshKeyRowProps {
  value: SshKey;
  onRemove: () => Promise<void>;
}

/** What there is to say about a key besides its name and fingerprint. */
function facts(key: SshKey): string {
  const said = [
    key.keyType,
    `opens sessions as ${key.role}`,
    `added ${key.createdAt.toLocaleDateString()}${key.givenBy === null ? "" : ` by ${key.givenBy}`}`,
    key.lastUsedAt === null ? "never used" : `last used ${key.lastUsedAt.toLocaleString()}`,
  ];
  if (key.expiresAt !== null) said.push(`good until ${key.expiresAt.toLocaleString()}`);
  return said.join(" · ");
}

export function SshKeyRow({ value, onRemove }: SshKeyRowProps) {
  const [asked, setAsked] = useState(false);
  const [removing, setRemoving] = useState(false);

  const remove = async () => {
    setRemoving(true);
    await onRemove();
    // Still here only if the server did not remove it.
    setRemoving(false);
    setAsked(false);
  };

  return (
    <li className={styles.row}>
      <div className={styles.info}>
        <div className={styles.name}>
          {value.name}
          {value.refused && <span className={styles.refused}>{REFUSED[value.refused]}</span>}
        </div>
        <div className={styles.fingerprint}>{value.fingerprint}</div>
        <div className={styles.meta}>{facts(value)}</div>
        {asked && <div className={styles.warning}>Whatever is connected with this key is cut off at once.</div>}
      </div>
      <div className={styles.actions}>
        {asked ? (
          <>
            <button type="button" onClick={() => setAsked(false)} disabled={removing}>
              Keep
            </button>
            <button
              type="button"
              className="btn-danger-outline"
              onClick={() => void remove()}
              disabled={removing}
              aria-label={`Remove ${value.name} now`}
            >
              {removing ? "Removing…" : "Remove now"}
            </button>
          </>
        ) : (
          <button type="button" onClick={() => setAsked(true)} aria-label={`Remove ${value.name}`}>
            Remove
          </button>
        )}
      </div>
    </li>
  );
}
