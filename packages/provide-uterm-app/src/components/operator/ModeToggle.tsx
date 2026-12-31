//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useId } from "react";
import type { SessionMode } from "../../api/types";

interface ModeToggleProps {
  mode: SessionMode;
  disabled?: boolean;
  onChange: (mode: SessionMode) => void;
}

export function ModeToggle({ mode, disabled, onChange }: ModeToggleProps) {
  const hint = useId();
  return (
    <>
      <fieldset aria-describedby={hint} aria-label="Who can type?" style={{
        border: 0,
        minWidth: 0,
        display: "flex",
        gap: 4,
        background: "var(--bg-tertiary)",
        borderRadius: "var(--radius-md)",
        padding: 3,
      }}>
        <ToggleOption
          label="Everyone"
          active={mode === "open"}
          disabled={disabled}
          onClick={() => onChange("open")}
        />
        <ToggleOption
          label="One at a time"
          active={mode === "hijack"}
          disabled={disabled}
          onClick={() => onChange("hijack")}
        />
      </fieldset>
      <p id={hint} role="status" className="mode-hint">
        {mode === "open"
          ? "People with input access can type together."
          : "Take control to type. Give back control when the next person is ready."}
      </p>
    </>
  );
}

function ToggleOption({
  label,
  active,
  disabled,
  onClick,
}: {
  label: string;
  active: boolean;
  disabled?: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      disabled={disabled}
      onClick={onClick}
      data-command={active ? undefined : `Who can type? · ${label}`}
      aria-pressed={active}
      className="mode-option"
    >
      {label}
    </button>
  );
}
