//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import type { RecordingEntryView } from "../../api/types";
import { formatElapsed } from "./replayTime";

interface EventDetailProps {
  entry: RecordingEntryView | null;
  origin: number | null;
}

export function EventDetail({ origin, entry }: EventDetailProps) {
  if (!entry) {
    return (
      <div className="detail-pad text-muted">
        No event selected.
      </div>
    );
  }

  const elapsed = formatElapsed(entry.ts, origin);
  const dataStr = JSON.stringify(entry.payload, null, 2);
  const bytes = entry.payload.data
    ? String(entry.payload.data).length
    : dataStr.length;

  return (
    <>
      <div className="detail-header">
        <div className="section-label mb-4">
          Event detail
        </div>
        <div className="detail-title">{entry.event}</div>
      </div>
      <div className="detail-body">
        <div className="meta-list">
          <MetaRow label="Elapsed" value={elapsed} />
          {entry.ts != null && Math.abs(entry.ts) <= 8.64e12 && (
            <MetaRow label="UTC" value={new Date(Math.round(entry.ts * 1000)).toISOString()} />
          )}
          <MetaRow label="Event" value={entry.event} />
          <MetaRow label="Bytes" value={String(bytes)} />
        </div>
        <div className="code-box text-mono code-box-scroll">
          {dataStr}
        </div>
      </div>
    </>
  );
}

function MetaRow({ label, value }: { label: string; value: string }) {
  return (
    <div className="meta-row">
      <span className="text-muted">{label}</span>
      <span className="text-mono">{value}</span>
    </div>
  );
}
