//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
// AUTO-GENERATED — DO NOT EDIT. Regenerate via scripts/codegen_frames.py.
//
export type AnyFrame =
  | TermFrame
  | InputFrame
  | SnapshotReqFrame
  | SnapshotFrame
  | ControlFrame
  | HijackStateFrame
  | HijackRequestFrame
  | HijackReleaseFrame
  | HijackStepFrame
  | WorkerConnectedFrame
  | WorkerDisconnectedFrame
  | WorkerHelloFrame
  | HeartbeatFrame
  | HeartbeatAckFrame
  | PingFrame
  | PongFrame
  | HelloFrame
  | ResumeFrame
  | SessionTokenFrame
  | ResumeOkFrame
  | ResumeFailedFrame
  | LinkPatternsFrame
  | AnalysisFrame
  | ErrorFrame
  | StatusFrame
  | InputModeChangedFrame
  | ApprovalPendingFrame
  | ApprovalResolvedFrame
  | PresenceUpdateFrame
  | PresenceSyncFrame
  | PresenceLeaveFrame
  | ControlTransferFrame;
export type Cursor = {
  [k: string]: number;
} | null;
export type PromptDetected = {
  [k: string]: unknown;
} | null;
export type Capabilities = {
  [k: string]: unknown;
} | null;
export type Protocol = {
  [k: string]: number;
} | null;
export type Action = "cmd" | "url" | "key" | "focus";
export type Patterns = LinkPatternEntry[];
export type Config = {
  [k: string]: unknown;
} | null;
export type Users =
  | {
      [k: string]: unknown;
    }[]
  | null;

/**
 * Raw terminal output bytes from the worker to subscribers.
 */
export interface TermFrame {
  data: string;
  /**
   * @default null
   */
  ts?: number | null;
  type: "term";
}
/**
 * Browser/operator input destined for the worker.
 */
export interface InputFrame {
  data: string;
  /**
   * @default null
   */
  ts?: number | null;
  type: "input";
}
/**
 * Browser-originated request for a fresh screen snapshot.
 */
export interface SnapshotReqFrame {
  /**
   * @default null
   */
  ts?: number | null;
  type: "snapshot_req";
}
/**
 * Worker-originated full-screen snapshot.
 */
export interface SnapshotFrame {
  /**
   * @default null
   */
  ansi_repaint?: string | null;
  /**
   * @default null
   */
  bytes_read?: number | null;
  /**
   * @default null
   */
  chunks_read?: number | null;
  /**
   * @default null
   */
  cols?: number | null;
  /**
   * @default null
   */
  cursor?: Cursor;
  /**
   * @default null
   */
  cursor_at_end?: boolean | null;
  /**
   * @default null
   */
  event_seq?: number | null;
  /**
   * @default null
   */
  has_trailing_space?: boolean | null;
  /**
   * @default null
   */
  prompt_detected?: PromptDetected;
  /**
   * @default null
   */
  raw_tail?: string | null;
  /**
   * @default null
   */
  req_id?: string | null;
  /**
   * @default null
   */
  rows?: number | null;
  screen: string;
  /**
   * @default null
   */
  screen_hash?: string | null;
  /**
   * @default null
   */
  ts?: number | null;
  type: "snapshot";
}
/**
 * Server-originated worker-control frame (pause/resume/step).
 */
export interface ControlFrame {
  action: string;
  /**
   * @default null
   */
  lease_s?: number | null;
  /**
   * @default null
   */
  owner?: string | null;
  /**
   * @default null
   */
  ts?: number | null;
  type: "control";
}
/**
 * Broadcast lease-state update.
 */
export interface HijackStateFrame {
  hijacked: boolean;
  /**
   * @default null
   */
  input_mode?: string | null;
  /**
   * @default null
   */
  lease_expires_at?: number | null;
  /**
   * @default null
   */
  owner?: string | null;
  type: "hijack_state";
}
/**
 * Browser-originated request to acquire the hijack lease.
 */
export interface HijackRequestFrame {
  /**
   * @default null
   */
  token?: string | null;
  /**
   * @default null
   */
  ts?: number | null;
  type: "hijack_request";
}
/**
 * Browser-originated request to release the hijack lease.
 */
export interface HijackReleaseFrame {
  /**
   * @default null
   */
  ts?: number | null;
  type: "hijack_release";
}
/**
 * Browser-originated single-step request.
 */
export interface HijackStepFrame {
  /**
   * @default null
   */
  ts?: number | null;
  type: "hijack_step";
}
export interface WorkerConnectedFrame {
  /**
   * @default null
   */
  ts?: number | null;
  type: "worker_connected";
  worker_id: string;
}
export interface WorkerDisconnectedFrame {
  /**
   * @default null
   */
  ts?: number | null;
  type: "worker_disconnected";
  worker_id: string;
}
/**
 * Worker-originated hello-frame carrying input_mode + capabilities.
 */
export interface WorkerHelloFrame {
  /**
   * @default null
   */
  mode?: string | null;
  /**
   * @default null
   */
  ts?: number | null;
  type: "worker_hello";
}
export interface HeartbeatFrame {
  /**
   * @default null
   */
  ts?: number | null;
  type: "heartbeat";
}
/**
 * Server reply to a browser heartbeat — refreshes the lease.
 */
export interface HeartbeatAckFrame {
  lease_expires_at: number;
  /**
   * @default null
   */
  ts?: number | null;
  type: "heartbeat_ack";
}
export interface PingFrame {
  /**
   * @default null
   */
  ts?: number | null;
  type: "ping";
}
export interface PongFrame {
  /**
   * @default null
   */
  ts?: number | null;
  type: "pong";
}
/**
 * Server-originated hello-frame to the browser describing capabilities.
 *
 * Schema is intentionally permissive (``extra="ignore"``) because the field
 * set drifts as new capabilities land; field-by-field tightening will happen
 * once the wire format is fully stable.
 */
export interface HelloFrame {
  /**
   * @default null
   */
  can_hijack?: boolean | null;
  /**
   * @default null
   */
  capabilities?: Capabilities;
  /**
   * @default null
   */
  hijack_control?: string | null;
  /**
   * @default null
   */
  hijack_step_supported?: boolean | null;
  /**
   * @default null
   */
  hijacked?: boolean | null;
  /**
   * @default null
   */
  hijacked_by_me?: boolean | null;
  /**
   * @default null
   */
  input_mode?: string | null;
  /**
   * @default false
   */
  mcp_supported?: boolean;
  /**
   * @default null
   */
  protocol?: Protocol;
  /**
   * @default null
   */
  protocol_version?: number | null;
  /**
   * @default null
   */
  resume_supported?: boolean | null;
  /**
   * @default null
   */
  resume_token?: string | null;
  /**
   * @default null
   */
  resumed?: boolean | null;
  /**
   * @default null
   */
  role?: string | null;
  /**
   * @default null
   */
  ts?: number | null;
  type: "hello";
  /**
   * @default false
   */
  vnc_supported?: boolean;
  /**
   * @default null
   */
  worker_id?: string | null;
  /**
   * @default null
   */
  worker_online?: boolean | null;
}
export interface ResumeFrame {
  /**
   * @default null
   */
  player_id?: number | null;
  token: string;
  type: "resume";
}
export interface SessionTokenFrame {
  /**
   * @default null
   */
  player_id?: number | null;
  token: string;
  type: "session_token";
}
export interface ResumeOkFrame {
  type: "resume_ok";
}
export interface ResumeFailedFrame {
  /**
   * @default null
   */
  reason?: string | null;
  type: "resume_failed";
}
export interface LinkPatternsFrame {
  patterns: Patterns;
  type: "link_patterns";
}
export interface LinkPatternEntry {
  action: Action;
  /**
   * @default null
   */
  class?: string | null;
  /**
   * @default null
   */
  flags?: string | null;
  /**
   * @default null
   */
  group?: number | string | null;
  /**
   * @default null
   */
  hover?: string | null;
  /**
   * @default null
   */
  id?: string | null;
  /**
   * @default null
   */
  line_contains?: string | null;
  pattern: string;
  /**
   * @default null
   */
  payload?: unknown;
}
export interface AnalysisFrame {
  formatted: string;
  /**
   * @default null
   */
  raw?: unknown;
  /**
   * @default null
   */
  ts?: number | null;
  type: "analysis";
}
export interface ErrorFrame {
  /**
   * @default null
   */
  client_max?: number | null;
  /**
   * @default null
   */
  client_min?: number | null;
  message: string;
  /**
   * @default null
   */
  reason?: string | null;
  /**
   * @default null
   */
  server_max?: number | null;
  /**
   * @default null
   */
  server_min?: number | null;
  type: "error";
}
/**
 * Worker-originated status passthrough (``coerce_worker_status_frame``).
 *
 * Schema is permissive because the worker may attach arbitrary status
 * payloads. The frame type discriminator and ``ts`` field are the only
 * guarantees.
 */
export interface StatusFrame {
  /**
   * @default null
   */
  ts?: number | null;
  type: "status";
  [k: string]: unknown;
}
export interface InputModeChangedFrame {
  input_mode: string;
  /**
   * @default null
   */
  ts?: number | null;
  type: "input_mode_changed";
}
export interface ApprovalPendingFrame {
  command: string;
  expires_at: number;
  request_id: string;
  type: "approval_pending";
}
export interface ApprovalResolvedFrame {
  outcome: string;
  request_id: string;
  type: "approval_resolved";
}
/**
 * DeckMux per-user presence update — schema is permissive because
 * optional fields (scroll, selection, pin, typing, queued_keys) are
 * attached only when relevant.
 */
export interface PresenceUpdateFrame {
  type: "presence_update";
  /**
   * @default null
   */
  user_id?: string | null;
  [k: string]: unknown;
}
/**
 * Full presence roster sent on browser connect.
 */
export interface PresenceSyncFrame {
  /**
   * @default null
   */
  config?: Config;
  /**
   * @default null
   */
  owner_id?: string | null;
  type: "presence_sync";
  /**
   * @default null
   */
  users?: Users;
  /**
   * @default null
   */
  your_id?: string | null;
  [k: string]: unknown;
}
export interface PresenceLeaveFrame {
  /**
   * @default null
   */
  ts?: number | null;
  type: "presence_leave";
  user_id: string;
}
/**
 * DeckMux ownership-transfer notice.
 */
export interface ControlTransferFrame {
  /**
   * @default null
   */
  from_user_id?: string | null;
  /**
   * @default null
   */
  queued_keys?: string | null;
  /**
   * @default null
   */
  reason?: string | null;
  /**
   * @default null
   */
  to_user_id?: string | null;
  type: "control_transfer";
}
