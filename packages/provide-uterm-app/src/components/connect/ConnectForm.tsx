//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useEffect, useRef, useState } from "react";
import { quickConnect } from "../../api/sessions";
import type { AppBootstrap, QuickConnectPayload } from "../../api/types";
import { saveRecent, type RecentConnection } from "./ConnectPage";
import styles from "./ConnectPage.module.css";

interface ConnectFormProps {
  bootstrap: AppBootstrap;
  preset?: RecentConnection;
}

export function ConnectForm({ preset }: ConnectFormProps) {
  const requested = new URLSearchParams(window.location.search).get("transport");
  const [connType, setConnType] = useState(preset?.transport ?? (requested === "shell" || requested === "telnet" ? requested : "ssh"));
  const [host, setHost] = useState(preset?.host ?? "");
  const [port, setPort] = useState(preset?.port.toString() ?? (connType === "ssh" ? "22" : "23"));
  const hostField = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (preset) hostField.current?.focus();
  }, [preset]);
  const [portEdited, setPortEdited] = useState(false);
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [recording, setRecording] = useState(true);
  const [remember, setRemember] = useState(!!preset);
  const [error, setError] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const needsHost = connType === "ssh" || connType === "telnet";

  function handleTypeChange(value: string) {
    setConnType(value);
    setPassword("");
    setError("");
    if (!portEdited) {
      setPort(value === "telnet" ? "23" : "22");
    }
  }

  async function handleSubmit(e: React.FormEvent) {
    e.preventDefault();
    setError("");
    if (needsHost && !host.trim()) {
      setError(`Host is required for ${connType.toUpperCase()} connections.`);
      return;
    }
    if (needsHost && /[\s/@?#]/.test(host.trim())) {
      setError("Enter a hostname or IP address. Leave out the protocol and credentials.");
      return;
    }
    const portNumber = Number(port);
    if (needsHost && (!/^\d+$/.test(port) || portNumber < 1 || portNumber > 65535)) {
      setError("Enter a port from 1 to 65535.");
      return;
    }
    setSubmitting(true);
    try {
      const payload: QuickConnectPayload & { recording_enabled?: boolean } = { connector_type: connType };
      if (connType === "shell") payload.display_name = "ushell";
      if (needsHost) {
        payload.host = host.trim();
        payload.port = portNumber;
      }
      if (connType === "ssh") {
        if (username.trim()) payload.username = username.trim();
        if (password) payload.password = password;
      }
      if (recording) payload.recording_enabled = true;
      const result = await quickConnect(payload);
      if (needsHost && remember) {
        saveRecent({
          host: host.trim(), transport: connType,
          port: portNumber, lastUsed: new Date().toISOString(),
        });
      }
      window.location.href = result.url;
    } catch (err) {
      setError(err instanceof Error ? err.message : "Connection failed.");
      setSubmitting(false);
    }
  }

  return (
    <form onSubmit={(e) => void handleSubmit(e)}>
      <div className={styles.formGrid}>
        <label>
          <span className="form-label">Transport</span>
          <select name="transport" value={connType} onChange={(e) => handleTypeChange(e.target.value)}>
            <option value="telnet">Telnet</option>
            <option value="ssh">SSH</option>
            <option value="shell">ushell</option>
          </select>
        </label>
        <label>
          <span className="form-label">Host</span>
          <input ref={hostField} type="text" name="host" autoComplete="off" autoCapitalize="none" spellCheck={false} value={needsHost ? host : "Built-in demo"}
            onChange={needsHost ? (e) => setHost(e.target.value) : undefined}
            placeholder="server.example.com" disabled={!needsHost} readOnly={!needsHost} />
        </label>
        <label>
          <span className="form-label">Port</span>
          <input type="text" name="port" inputMode="numeric" autoComplete="off" spellCheck={false} value={port}
            onChange={(e) => { setPort(e.target.value); setPortEdited(true); }}
            placeholder={connType === "telnet" ? "23" : "22"} disabled={!needsHost} />
        </label>
      </div>

      <p className={styles.hint}>
        {connType === "ssh" ? "Connect from the uTerm server to a remote machine. Use your account on that machine." :
          connType === "telnet" ? "Telnet sends data in plain text. Only use it on a trusted network." :
          "Type /help in ushell to explore its built-in commands. System commands are unavailable."}
      </p>

      {connType === "ssh" && (
        <div className="ssh-grid">
          <label>
            <span className="form-label">Username</span>
            <input type="text" name="username" autoComplete="username" spellCheck={false} autoCapitalize="none" value={username} onChange={(e) => setUsername(e.target.value)} placeholder="username" />
          </label>
          <label>
            <span className="form-label">Password</span>
            <input type="password" autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} placeholder="password" />
          </label>
        </div>
      )}

      <div className={styles.formRow}>
        <label className="checkbox-label">
          <input type="checkbox" checked={recording} onChange={(e) => setRecording(e.target.checked)} className="checkbox-input" />
          Request recording
        </label>
        {needsHost && (
          <label className="checkbox-label">
            <input type="checkbox" checked={remember} onChange={(e) => setRemember(e.target.checked)} className="checkbox-input" />
            Remember host on this device
          </label>
        )}
        <div className="flex-spacer" />
        <button type="submit" disabled={submitting} className="btn-primary btn-connect">
          {submitting ? "Connecting…" : "Connect"}
        </button>
      </div>

      {!recording && <p className={styles.hint}>The server’s default recording policy will apply. It may still record this session.</p>}
      {error && <div role="alert" className="error-text mt-8">{error}</div>}
    </form>
  );
}
