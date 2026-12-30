//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useId, useRef, useState } from "react";
import type { AppBootstrap, SessionSummary } from "../../api/types";
import { panelsLink } from "../session/panelsLink";
import styles from "./WorkspacePicker.module.css";

interface WorkspacePickerProps {
  bootstrap: AppBootstrap;
  sessions: SessionSummary[];
}

const terminals = new Set(["shell", "pty", "pty_capture", "ushell", "ssh", "telnet", "websocket"]);

export function WorkspacePicker({ bootstrap, sessions }: WorkspacePickerProps) {
  const sources = sessions.filter((s) => terminals.has(s.connectorType) && panelsLink(bootstrap, s.sessionId));
  if (sources.length < 2) return null;

  // A refresh can revoke or remove a source. Never retain outdated selections.
  return <Picker key={JSON.stringify(sources.map((s) => s.sessionId))} bootstrap={bootstrap} sessions={sources} />;
}

function Picker({ bootstrap, sessions }: WorkspacePickerProps) {
  const [selected, setSelected] = useState<string[]>([]);
  const [open, setOpen] = useState(false);
  const id = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const href = selected.length >= 2 ? panelsLink(bootstrap, selected) : undefined;

  return (
    <div className={styles.picker}>
      <button ref={trigger} type="button" data-command="Build a workspace" aria-expanded={open} aria-controls={id}
        onClick={() => setOpen(!open)}>
        Build a workspace <span aria-hidden="true">{open ? "−" : "+"}</span>
      </button>
      <fieldset className={styles.group} id={id} hidden={!open}
        aria-describedby={`${id}-help`} onKeyDown={(event) => {
          if (event.key !== "Escape") return;
          setOpen(false);
          trigger.current?.focus();
        }}>
        <legend>Choose two to four live terminals</legend>
        <p id={`${id}-help`}>Pick them in pane order. Uncheck a terminal and select it again to move it to the end.</p>
        <div className={styles.sources}>
          {sessions.map((s) => {
            const index = selected.indexOf(s.sessionId);
            const checked = index >= 0;
            return (
              <label key={s.sessionId} className={styles.source}>
                <input type="checkbox" checked={checked} disabled={!checked && selected.length >= 4}
                  onChange={() => setSelected(checked
                    ? selected.filter((value) => value !== s.sessionId)
                    : [...selected, s.sessionId])} />
                <span>{s.displayName}<small>{s.connectorType} · {s.sessionId}</small></span>
                {checked && <strong>T{index + 1}</strong>}
              </label>
            );
          })}
        </div>
        <div className={styles.controls}>
          {href ? (
            <a className="action-link btn-primary" href={href}>Open in Panels</a>
          ) : (
            <button type="button" disabled>Open in Panels</button>
          )}
          <span role="status">{selected.length} of 4 selected</span>
          <button type="button" aria-disabled={!selected.length} onClick={() => { if (selected.length) setSelected([]); }}>Clear selection</button>
        </div>
      </fieldset>
    </div>
  );
}
