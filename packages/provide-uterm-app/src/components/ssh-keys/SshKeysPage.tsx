//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useCallback, useEffect, useState } from "react";
import { addSshKey, fetchSshKeys, removeSshKey } from "../../api/sshKeys";
import type { AppBootstrap, SshKey } from "../../api/types";
import { AppHeader } from "../layout/AppHeader";
import { PageShell } from "../layout/PageShell";
import { SshKeyForm } from "./SshKeyForm";
import { SshKeyRow } from "./SshKeyRow";
import styles from "./SshKeysPage.module.css";

interface SshKeysPageProps {
  bootstrap: AppBootstrap;
}

function reason(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export function SshKeysPage({ bootstrap }: SshKeysPageProps) {
  const [keys, setKeys] = useState<SshKey[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    try {
      setKeys(await fetchSshKeys());
      setError(null);
    } catch (err) {
      setError(`Your keys cannot be shown: ${reason(err)}`);
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const add = async (publicKey: string, name: string) => {
    await addSshKey(publicKey, name);
    await refresh();
  };

  const remove = async (key: SshKey) => {
    try {
      await removeSshKey(key.fingerprint);
    } catch (err) {
      setError(`${key.name} was not removed: ${reason(err)}`);
      return;
    }
    await refresh();
  };

  return (
    <PageShell>
      <AppHeader bootstrap={bootstrap} crumbs={[{ label: "SSH keys" }]} />
      <main id="ut-main" tabIndex={-1} className={styles.content}>
        <p className={styles.lead}>Open your uTerm sessions from an SSH client through the gateway. Register your public key here and keep the private key on your device.</p>
        {error && (
          <div role="alert" className={styles.error}>
            {error}
          </div>
        )}

        <h1 className="section-label">Your keys</h1>
        {keys === null && !error && <p role="status" className={styles.empty}>Loading…</p>}
        {keys?.length === 0 && <p className={styles.empty}>No key is registered yet. Add the first one below.</p>}
        {keys && keys.length > 0 && (
          <ul className={styles.list}>
            {keys.map((key) => (
              <SshKeyRow key={key.fingerprint} value={key} onRemove={() => remove(key)} />
            ))}
          </ul>
        )}

        <div className={styles.divider} />
        <h2 className="section-label">Add a key</h2>
        <SshKeyForm onAdd={add} />
      </main>
    </PageShell>
  );
}
