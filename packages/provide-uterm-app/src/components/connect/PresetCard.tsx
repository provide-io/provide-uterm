//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

interface PresetCardProps {
  onSelect?: () => void;
  connection: {
    host: string;
    transport: string;
    port: number;
    lastUsed: string;
  };
}

function formatTimeAgo(iso: string): string {
  const diff = Date.now() - new Date(iso).getTime();
  const hours = Math.floor(diff / 3600000);
  if (hours < 1) return "just now";
  if (hours < 24) return `${hours}h ago`;
  const days = Math.floor(hours / 24);
  return `${days}d ago`;
}

export function PresetCard({ connection, onSelect }: PresetCardProps) {
  return (
    <button type="button" className="preset-card" onClick={onSelect} style={{ textAlign: "left" }}>
      <span style={{ display: "block", marginBottom: 4 }}>{connection.host}</span>
      <span style={{ fontSize: 12, color: "var(--text-secondary)" }}>
        {connection.transport.toUpperCase()} · port {connection.port} · {formatTimeAgo(connection.lastUsed)}
      </span>
    </button>
  );
}
