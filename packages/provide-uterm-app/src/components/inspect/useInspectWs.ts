//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { getLogger } from "@provide-io/telemetry";
import { useEffect, useRef, useCallback } from "react";
import { SIGN_IN_ENDED_CLOSE_CODE } from "provide-uterm-frontend/connection-events";
import { ControlFrameDecoder, encodeControlFrame } from "../../utils/controlFrames";
import { useInspectStore } from "../../stores/inspectStore";
import {
  parseHttpInterceptStateFrame,
  parseHttpRequestEntry,
  parseHttpResponseEntry,
  ValidationError,
} from "../../api/validators";

export function useInspectWs(sessionId: string) {
  const wsRef = useRef<WebSocket | null>(null);
  const { addRequest, addResponse, syncInterceptState, setWsStatus } = useInspectStore();

  // A successful send queues the frame locally. The wire protocol does not
  // acknowledge individual actions. Never replay one on a later connection.
  const sendJson = useCallback((msg: Record<string, unknown>): boolean => {
    const ws = wsRef.current;
    if (!ws || ws.readyState !== WebSocket.OPEN) return false;
    try {
      ws.send(encodeControlFrame(msg));
      return true;
    } catch {
      return false;
    }
  }, []);

  useEffect(() => {
    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    const wsUrl = `${proto}//${window.location.host}/ws/browser/${encodeURIComponent(sessionId)}/term`;

    let left = false;

    /** With *signedOut* the sign-in has ended, and this is to find out whether there is another. */
    const open = (signedOut: boolean) => {
      const ws = new WebSocket(wsUrl);
      const controlDecoder = new ControlFrameDecoder();
      wsRef.current = ws;

      ws.addEventListener("open", () => {
        signedOut = false;
        setWsStatus("connected");
      });
      ws.addEventListener("close", (event) => {
        if (left) return;
        if (event?.code === SIGN_IN_ENDED_CLOSE_CODE) {
          setWsStatus("connecting");
          open(true);
        } else {
          setWsStatus(signedOut ? "signed out" : "disconnected");
        }
      });

      ws.addEventListener("message", (event) => {
        if (typeof event.data !== "string") return;
        let frames: Array<Record<string, unknown>>;
        try {
          frames = controlDecoder.feed(event.data);
        } catch {
          getLogger("provide.uterm.app.inspect").warn({}, "malformed control frame");
          return;
        }
        for (const frame of frames) {
          if (frame._channel !== "http") continue;
          const type = frame.type as string;
          try {
            if (type === "http_req") {
              addRequest(parseHttpRequestEntry(frame));
            } else if (type === "http_res") {
              addResponse(parseHttpResponseEntry(frame));
            } else if (type === "http_intercept_state") {
              syncInterceptState(parseHttpInterceptStateFrame(frame));
            }
          } catch (err) {
            if (err instanceof ValidationError) {
              getLogger("provide.uterm.app.inspect").warn({ frame_type: type }, "rejected frame");
            } else {
              throw err;
            }
          }
        }
      });
    };
    open(false);

    return () => {
      left = true;
      wsRef.current?.close();
      wsRef.current = null;
    };
  }, [sessionId, addRequest, addResponse, syncInterceptState, setWsStatus]);

  return { sendJson };
}
