//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

type ValidatedHelloFrame = {
  type: "hello";
  can_hijack?: boolean | null;
  capabilities?: Record<string, unknown> | null;
  hijack_control?: string | null;
  hijack_step_supported?: boolean | null;
  hijacked?: boolean | null;
  hijacked_by_me?: boolean | null;
  input_mode?: string | null;
  resume_token?: string | null;
  /** True when the browser successfully reclaimed a prior session via resume token. */
  resumed?: boolean | null;
  role?: string | null;
  worker_online?: boolean | null;
};

type ValidatedHijackStateFrame = {
  type: "hijack_state";
  hijacked: boolean;
  input_mode?: string | null;
  owner?: string | null;
};

type ValidatedApprovalPendingFrame = {
  type: "approval_pending";
  command: string;
  expires_at: number;
  request_id: string;
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function optionalBoolean(value: Record<string, unknown>, key: string): boolean {
  return value[key] === undefined || value[key] === null || typeof value[key] === "boolean";
}

function optionalString(value: Record<string, unknown>, key: string): boolean {
  return value[key] === undefined || value[key] === null || typeof value[key] === "string";
}

export function validateHelloFrame(value: unknown): ValidatedHelloFrame | null {
  if (!isRecord(value) || value.type !== "hello") return null;
  for (const key of [
    "can_hijack",
    "hijacked",
    "hijacked_by_me",
    "worker_online",
    "hijack_step_supported",
    "resumed",
  ]) {
    if (!optionalBoolean(value, key)) return null;
  }
  for (const key of ["input_mode", "role", "hijack_control", "resume_token"]) {
    if (!optionalString(value, key)) return null;
  }
  if (value.capabilities !== undefined && value.capabilities !== null && !isRecord(value.capabilities)) return null;
  return value as ValidatedHelloFrame;
}

export function validateHijackStateFrame(value: unknown): ValidatedHijackStateFrame | null {
  if (!isRecord(value) || value.type !== "hijack_state") return null;
  if (typeof value.hijacked !== "boolean") return null;
  if (!optionalString(value, "owner") || !optionalString(value, "input_mode")) return null;
  return value as ValidatedHijackStateFrame;
}

export function validateApprovalPendingFrame(value: unknown): ValidatedApprovalPendingFrame | null {
  if (!isRecord(value) || value.type !== "approval_pending") return null;
  if (typeof value.request_id !== "string") return null;
  if (typeof value.command !== "string") return null;
  if (typeof value.expires_at !== "number" || !Number.isFinite(value.expires_at)) return null;
  return value as ValidatedApprovalPendingFrame;
}
