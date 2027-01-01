//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
)

// WorkerRecording is bound to one accepted external worker connection. A
// replacement owns its own recording, even if both sockets briefly exist.
type WorkerRecording interface {
	Record(ctx context.Context, frame map[string]any)
	Close()
}

type externalRecordingRegistry interface {
	OpenExternalRecording(id string, worker hub.WorkerWS) WorkerRecording
}

func (s *Server) workerRecording(id string, w *workerConn) WorkerRecording {
	if r, ok := s.deps.Registry.(externalRecordingRegistry); ok {
		return r.OpenExternalRecording(id, w)
	}
	return nil
}
