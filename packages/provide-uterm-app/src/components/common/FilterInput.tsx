//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

interface FilterInputProps {
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  ref?: React.Ref<HTMLInputElement>;
}

export function FilterInput({ ref, value, onChange, placeholder = "Filter..." }: FilterInputProps) {
  return (
    <input
      ref={ref}
      type="text"
      value={value}
      onChange={(e) => onChange(e.target.value)}
      placeholder={placeholder}
      aria-label={placeholder}
      className="filter-input"
    />
  );
}
