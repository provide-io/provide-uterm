//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useState } from "react";
import type { AppBootstrap } from "../../api/types";
import { AppHeader } from "../layout/AppHeader";
import { PageShell } from "../layout/PageShell";
import { ConnectForm } from "./ConnectForm";
import { PresetCard } from "./PresetCard";
import styles from "./ConnectPage.module.css";

interface ConnectPageProps {
  bootstrap: AppBootstrap;
}

export interface RecentConnection {
  host: string;
  transport: string;
  port: number;
  lastUsed: string;
}

function validRecent(r: RecentConnection | null): r is RecentConnection {
  return !!r && (r.transport === "ssh" || r.transport === "telnet") &&
    typeof r.host === "string" && !!r.host && !/[\s/@?#]/.test(r.host) &&
    Number.isInteger(r.port) && r.port > 0 && r.port <= 65535 &&
    typeof r.lastUsed === "string" && Number.isFinite(Date.parse(r.lastUsed));
}

function loadRecents(): RecentConnection[] {
  try {
    const raw = localStorage.getItem("uterm-recent-connections");
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    // Guard against valid-JSON-but-not-an-array (e.g. a stray object/number):
    // the cast would otherwise lie and the later .filter/.map would throw.
    return Array.isArray(parsed) ? parsed.filter(validRecent) : [];
  } catch {
    return [];
  }
}

export function saveRecent(conn: RecentConnection) {
  if (!validRecent(conn)) return;
  const recents = loadRecents().filter((r) => !(r.host === conn.host && r.transport === conn.transport && r.port === conn.port));
  const { host, port, transport, lastUsed } = conn;
  recents.unshift({ host, port, transport, lastUsed });
  try {
    localStorage.setItem("uterm-recent-connections", JSON.stringify(recents.slice(0, 6)));
  } catch {
    // Browser storage is optional. Continue to the newly opened session.
  }
}

export function ConnectPage({ bootstrap }: ConnectPageProps) {
  const [recents, setRecents] = useState(loadRecents);
  const [preset, setPreset] = useState<RecentConnection>();
  const [revision, setRevision] = useState(0);
  const [error, setError] = useState("");

  function clear() {
    try {
      localStorage.removeItem("uterm-recent-connections");
      setRecents([]);
      setPreset(undefined);
      setRevision((value) => value + 1);
      setError("");
    } catch {
      setError("Browser storage is unavailable. Clear this site's data in your browser settings.");
    }
  }

  return (
    <PageShell>
      <AppHeader bootstrap={bootstrap} crumbs={[{ label: "Quick connect" }]} />
      <main id="ut-main" tabIndex={-1} className={styles.content}>
        <h1 className={styles.sectionLabel}>New connection</h1>
        <ConnectForm key={revision} bootstrap={bootstrap} preset={preset} />
        {recents.length > 0 && (
          <section className={styles.recent}>
            <div className={styles.row}>
              <h2 className={styles.sectionLabel}>Recent connections</h2>
              <button type="button" onClick={clear}>Clear history</button>
            </div>
            <p className={styles.hint}>Choose a host to fill in the form. Credentials are never saved here.</p>
            <div className={styles.presetGrid}>
              {recents.slice(0, 3).map((r) => (
                <PresetCard key={`${r.transport}:${r.host}:${r.port}`} connection={r} onSelect={() => {
                  setPreset(r);
                  setRevision((value) => value + 1);
                }} />
              ))}
            </div>
          </section>
        )}
        {error && <p role="alert">{error}</p>}
      </main>
    </PageShell>
  );
}
