//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { type FormEvent, useState } from "react";
import styles from "./SshKeysPage.module.css";

interface SshKeyFormProps {
  /** Registers the key; what it throws is shown. */
  onAdd: (publicKey: string, name: string) => Promise<void>;
}

const PRIVATE_KEY = /PRIVATE KEY|^\s*PuTTY-User-Key-File/;

/** The comment at the end of a line, which is mostly `person@machine`. */
function comment(line: string): string {
  return line.trim().split(/\s+/).slice(2).join(" ");
}

export function SshKeyForm({ onAdd }: SshKeyFormProps) {
  const [line, setLine] = useState("");
  const [name, setName] = useState("");
  const [adding, setAdding] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const change = (text: string) => {
    if (PRIVATE_KEY.test(text)) {
      // It is not kept, not shown and not sent.
      setLine("");
      setError("That is a private key, which nobody but you should have. Paste the line of the .pub file next to it.");
      return;
    }
    // The name follows the comment until somebody writes one.
    if (name === comment(line)) setName(comment(text));
    setLine(text);
    setError(null);
  };

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setAdding(true);
    setError(null);
    try {
      await onAdd(line, name);
      setLine("");
      setName("");
    } catch (err) {
      setError(`The key was not added: ${err instanceof Error ? err.message : String(err)}`);
    }
    setAdding(false);
  };

  return (
    <form onSubmit={(event) => void submit(event)} className={styles.form}>
      <label>
        <span className="form-label">Public key from ~/.ssh/id_ed25519.pub or another .pub file</span>
        <textarea
          className={styles.key}
          rows={4}
          required
          value={line}
          onChange={(event) => change(event.target.value)}
          placeholder="ssh-ed25519 AAAA… you@laptop"
          spellCheck={false}
          autoComplete="off"
        />
      </label>
      <label>
        <span className="form-label">Name</span>
        <input type="text" placeholder="Work laptop" value={name} maxLength={64} onChange={(event) => setName(event.target.value)} />
      </label>
      {error && (
        <div role="alert" className="error-text">
          {error}
        </div>
      )}
      <div>
        <button
          type="submit"
          className="btn-primary btn-connect"
          disabled={adding || line.trim() === "" || name.trim() === ""}
        >
          {adding ? "Adding…" : "Add key"}
        </button>
      </div>
    </form>
  );
}
