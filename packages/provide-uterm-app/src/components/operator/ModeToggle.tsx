//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import type { SessionMode } from "../../api/types";

interface ModeToggleProps {
  mode: SessionMode;
  disabled?: boolean;
  onChange: (mode: SessionMode) => void;
}

export function ModeToggle({ mode, disabled, onChange }: ModeToggleProps) {
  return (
    <fieldset aria-label="Who can type?" style={{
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
      aria-pressed={active}
      className="mode-option"
    >
      {label}
    </button>
  );
}
