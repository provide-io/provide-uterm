//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useState } from "react";
import type { HttpExchangeEntry } from "../../api/types";

function humanSize(n: number): string {
  if (n < 1024) return `${n}B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)}KB`;
  return `${(n / (1024 * 1024)).toFixed(1)}MB`;
}

function decodeText(value: string): string {
  const bytes = Uint8Array.from(atob(value), (ch) => ch.charCodeAt(0));
  return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
}

function encodeUtf8Base64(text: string): string {
  let binary = "";
  for (const byte of new TextEncoder().encode(text)) binary += String.fromCharCode(byte);
  return btoa(binary);
}

function decodeBody(entry: { body_b64?: string; body_truncated?: boolean; body_binary?: boolean; body_size: number }): string {
  if (entry.body_b64) {
    try { return decodeText(entry.body_b64); } catch { return "(decode error)"; }
  }
  if (entry.body_truncated) return `(truncated, ${humanSize(entry.body_size)})`;
  if (entry.body_binary) return `(binary, ${humanSize(entry.body_size)})`;
  return "";
}

function HeaderTable({ headers }: { headers: Record<string, string> }) {
  const entries = Object.entries(headers);
  if (entries.length === 0) return <em>none</em>;
  return (
    <div style={{ fontSize: 12, fontFamily: "monospace" }}>
      {entries.map(([k, v]) => (
        <div key={k}><b>{k}:</b> {v}</div>
      ))}
    </div>
  );
}

interface InspectDetailProps {
  exchange: HttpExchangeEntry | null;
  onAction: (id: string, action: string, headers?: Record<string, string>, bodyB64?: string) => boolean;
}

export function InspectDetail({ exchange, onAction }: InspectDetailProps) {
  const [editing, setEditing] = useState(false);
  const [editBody, setEditBody] = useState("");
  const [editHeaders, setEditHeaders] = useState<Array<{ id: number; name: string; value: string }>>([]);

  if (!exchange) {
    return <div style={{ padding: 24, color: "var(--text-tertiary)" }}>Select a request to view details</div>;
  }

  const { request: r, response: res } = exchange;
  const paused = exchange.intercepted && !exchange.interceptResolved && !res;
  const reqBody = decodeBody(r);
  const resBody = res ? decodeBody(res) : "";

  function startModify() {
    setEditBody(reqBody);
    setEditHeaders(Object.entries(r.headers).map(([name, value], id) => ({ id, name, value })));
    setEditing(true);
  }

  function sendModified() {
    const hdrs = Object.fromEntries(editHeaders.filter((h) => h.name).map((h) => [h.name, h.value]));
    const body = editBody === reqBody ? r.body_b64 : encodeUtf8Base64(editBody);
    if (onAction(r.id, "modify", hdrs, body)) setEditing(false);
  }

  return (
    <div style={{ padding: 16, overflowY: "auto", overscrollBehavior: "contain", flex: 1 }}>
      <h2 style={{ margin: "0 0 8px", fontSize: 14 }}>{r.method} {r.url}</h2>

      {paused && (
        <div style={{ display: "flex", gap: 8, marginBottom: 12 }}>
          <span style={{ fontSize: 11, padding: "2px 8px", background: "var(--bg-warning)", borderRadius: 4 }}>PAUSED</span>
          <button type="button" onClick={() => onAction(r.id, "forward")}>Forward</button>
          <button type="button" onClick={() => onAction(r.id, "drop")}>Drop</button>
          <button type="button" disabled={editing} onClick={startModify}>Modify &amp; Forward</button>
        </div>
      )}
      {exchange.interceptAction && (
        <div style={{ marginBottom: 12 }}>
          <span style={{ fontSize: 11, padding: "2px 8px", background: "var(--bg-info)", borderRadius: 4 }}>
            {exchange.interceptAction}
          </span>
        </div>
      )}

      {res && (
        <div style={{ marginBottom: 12, fontSize: 13, fontWeight: 600 }}>
          {res.status} {res.status_text} — {res.duration_ms.toFixed(0)}ms
        </div>
      )}
      {!res && <div style={{ marginBottom: 12, fontSize: 13, color: "var(--text-tertiary)" }}>Pending…</div>}

      <h3 style={{ margin: "12px 0 4px", fontSize: 12 }}>Request Headers</h3>
      <HeaderTable headers={r.headers} />
      {reqBody && (
        <>
          <h3 style={{ margin: "12px 0 4px", fontSize: 12 }}>Request Body</h3>
          <pre style={{ fontSize: 11, whiteSpace: "pre-wrap", background: "var(--bg-secondary)", padding: 8, borderRadius: 4 }}>{reqBody}</pre>
        </>
      )}

      {res && (
        <>
          <h3 style={{ margin: "12px 0 4px", fontSize: 12 }}>Response Headers</h3>
          <HeaderTable headers={res.headers} />
          {resBody && (
            <>
              <h3 style={{ margin: "12px 0 4px", fontSize: 12 }}>Response Body</h3>
              <pre style={{ fontSize: 11, whiteSpace: "pre-wrap", background: "var(--bg-secondary)", padding: 8, borderRadius: 4 }}>{resBody}</pre>
            </>
          )}
        </>
      )}

      {editing && paused && (
        <div style={{ marginTop: 16, padding: 12, border: "1px solid var(--border-primary)", borderRadius: 6 }}>
          <h3 style={{ margin: "0 0 8px", fontSize: 12 }}>Modify Request</h3>
          {editHeaders.map((hdr, i) => (
            <div key={hdr.id} style={{ display: "flex", gap: 4, marginBottom: 4 }}>
              <input
                aria-label={`Header ${i + 1} name`}
                value={hdr.name}
                onChange={(e) => {
                  const next = [...editHeaders];
                  next[i] = { ...hdr, name: e.target.value };
                  setEditHeaders(next);
                }}
                style={{ flex: 1, fontSize: 12 }}
              />
              <input
                aria-label={`Header ${i + 1} value`}
                value={hdr.value}
                onChange={(e) => {
                  const next = [...editHeaders];
                  next[i] = { ...hdr, value: e.target.value };
                  setEditHeaders(next);
                }}
                style={{ flex: 2, fontSize: 12 }}
              />
            </div>
          ))}
          <h3 style={{ margin: "8px 0 4px", fontSize: 12 }}>Body</h3>
          <textarea
            aria-label="Request body"
            rows={6}
            value={editBody}
            onChange={(e) => setEditBody(e.target.value)}
            style={{ width: "100%", fontSize: 12, fontFamily: "var(--font-mono)" }}
          />
          <div style={{ display: "flex", gap: 8, marginTop: 8 }}>
            <button type="button" className="btn-primary" onClick={sendModified}>Send Modified</button>
            <button type="button" onClick={() => setEditing(false)}>Cancel</button>
          </div>
        </div>
      )}
    </div>
  );
}
