//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useEffect, useId, useRef, useState } from "react";
import { clearLayoutRequest, compatibleLayouts, layoutPrefix, queueLayout } from "../../../../provide-uterm-frontend/src/workspace-handoff";
import { useDashboardStore } from "../../stores/dashboardStore";
import { SavedWorkspace } from "./SavedWorkspace";
import { forgetWorkspace, liveTerminal, readWorkspaces, saveWorkspace, workspaceKey, type Workspace } from "./workspaceMemory";
import type { AppBootstrap, SessionSummary } from "../../api/types";
import { panelsLink } from "../session/panelsLink";
import styles from "./WorkspacePicker.module.css";

interface WorkspacePickerProps {
  bootstrap: AppBootstrap;
  sessions: SessionSummary[];
}

export function WorkspacePicker({ bootstrap, sessions }: WorkspacePickerProps) {
  const [saved, setSaved] = useState(() => readWorkspaces(bootstrap));
  const [problem, setProblem] = useState("");
  const [notice, setNotice] = useState("");
  const { loading, error } = useDashboardStore();
  const sources = sessions.filter((s) => liveTerminal(s) && panelsLink(bootstrap, s.sessionId));
  const group = useRef<HTMLHeadingElement>(null);
  const wrapper = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (notice) (group.current ?? wrapper.current)?.focus();
  }, [notice]);

  useEffect(() => {
    function sync(event: StorageEvent) {
      if (!event.key || event.key === workspaceKey(bootstrap) || event.key.startsWith(layoutPrefix)) {
        setSaved(readWorkspaces(bootstrap));
      }
    }
    function revisit(event: PageTransitionEvent) {
      if (event.persisted) setSaved(readWorkspaces(bootstrap));
    }
    setSaved(readWorkspaces(bootstrap));
    window.addEventListener("storage", sync);
    window.addEventListener("pageshow", revisit);
    return () => {
      window.removeEventListener("storage", sync);
      window.removeEventListener("pageshow", revisit);
    };
  }, [bootstrap]);

  function save(workspace: Workspace) {
    setSaved(saveWorkspace(bootstrap, workspace));
    setNotice(`Saved ${workspace.name} on this browser.`);
    setProblem("");
  }

  function forget(name: string) {
    try {
      setSaved(forgetWorkspace(bootstrap, name));
      setNotice(`Removed ${name} from this browser.`);
      setProblem("");
    } catch {
      setProblem("Couldn’t remove the shortcut. Check browser storage or clear this site’s data.");
    }
  }

  if (!saved.length && sources.length < 2 && !notice) return null;
  return (
    <div ref={wrapper} tabIndex={-1} className={styles.workspace}>
      {saved.length > 0 && (
        <>
          <h2 ref={group} tabIndex={-1}>Saved workspaces</h2>
          <p>Saved in this browser. Names below reflect the sessions you can access now.</p>
          <ul className={styles.saved}>
            {saved.map((workspace) => (
              <SavedWorkspace key={workspace.name} bootstrap={bootstrap} workspace={workspace}
                sessions={error ? [] : sessions} forget={() => forget(workspace.name)} />
            ))}
          </ul>
        </>
      )}
      {problem && <p role="alert">{problem}</p>}
      <p role="status">{notice}</p>
      {!loading && !error && sources.length >= 2 && (
        <Picker key={JSON.stringify(sources.map((s) => s.sessionId))} bootstrap={bootstrap}
          sessions={sources} save={save} />
      )}
    </div>
  );
}

function Picker({ bootstrap, sessions, save }: WorkspacePickerProps & { save: (workspace: Workspace) => void }) {
  const [name, setName] = useState("");
  const [chosen, setChosen] = useState("");
  const [problem, setProblem] = useState("");
  const [selected, setSelected] = useState<string[]>([]);
  const [showIds, setShowIds] = useState(false);
  const [open, setOpen] = useState(false);
  const id = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const href = selected.length >= 2 ? panelsLink(bootstrap, selected) : undefined;
  const layouts = href ? compatibleLayouts(selected) : [];
  const layout = layouts.includes(chosen) ? chosen : "";

  function select(ids: string[]) {
    setSelected(ids);
    setChosen("");
    setProblem("");
  }

  function saveSelected(event: React.FormEvent) {
    event.preventDefault();
    setProblem("");
    try {
      save({ name: name.trim(), ids: selected, layout: layout || undefined });
      setName("");
      setOpen(false);
    } catch (error) {
      setProblem(error instanceof Error ? error.message : "Couldn’t save workspace.");
    }
  }

  function openLayout() {
    if (!href) return;
    try {
      queueLayout(selected, layout, href);
      window.location.assign(href);
    } catch {
      setProblem("Couldn’t prepare the layout. Choose the default arrangement or check browser storage.");
    }
  }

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
        {sessions.some((s) => s.displayName && s.displayName !== s.sessionId) && (
          <button type="button" className={styles.identifiers} aria-expanded={showIds}
            aria-controls={`${id}-sources`} onClick={() => setShowIds(!showIds)}>
            {showIds ? "Hide" : "Show"} session IDs
          </button>
        )}
        <div className={styles.sources} id={`${id}-sources`}>
          {sessions.map((s) => {
            const index = selected.indexOf(s.sessionId);
            const checked = index >= 0;
            return (
              <label key={s.sessionId} className={styles.source}>
                <input type="checkbox" checked={checked} disabled={!checked && selected.length >= 4}
                  onChange={() => select(checked
                    ? selected.filter((value) => value !== s.sessionId)
                    : [...selected, s.sessionId])} />
                <span>{s.displayName || s.sessionId}
                  <small>{s.connectorType}
                    {showIds && s.displayName && s.displayName !== s.sessionId && <> · <code>{s.sessionId}</code></>}
                  </small>
                </span>
                {checked && <strong>T{index + 1}</strong>}
              </label>
            );
          })}
        </div>
        {layouts.length > 0 && (
          <label className={styles.layout}>
            Arrangement
            <select value={layout} onChange={(e) => setChosen(e.target.value)}>
              <option value="">Default arrangement</option>
              {layouts.map((item) => <option key={item} value={item}>{item}</option>)}
            </select>
          </label>
        )}
        <div className={styles.controls}>
          {layout ? (
            <button type="button" className="btn-primary" onClick={openLayout}>Open in Panels</button>
          ) : href ? (
            <a className="action-link btn-primary" onClick={() => clearLayoutRequest()} href={href}>Open in Panels</a>
          ) : (
            <button type="button" disabled>Open in Panels</button>
          )}
          <span role="status">{selected.length} of 4 selected</span>
          <button type="button" aria-disabled={!selected.length} onClick={() => { if (selected.length) select([]); }}>Clear selection</button>
        </div>
        {href && (
          <form className={styles.save} aria-label="Save workspace" onSubmit={saveSelected}>
            <label>
              Workspace name
              <input value={name} maxLength={48} aria-describedby={`${id}-privacy`}
                autoComplete="off" placeholder="Incident review" onChange={(e) => setName(e.target.value)} />
            </label>
            <button type="submit" disabled={!name.trim()}>Save workspace</button>
            <p id={`${id}-privacy`}>
              Anyone using this browser profile can see the workspace name, terminal IDs and layout name.
              Use a non-sensitive name. Saving grants no access.
            </p>
          </form>
        )}
        {problem && <p role="alert">{problem}</p>}
      </fieldset>
    </div>
  );
}
