//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package embed

import (
	"context"
	"errors"
	"sync"
)

// MemoryUpstream is a deterministic test upstream.
type MemoryUpstream struct {
	mu        sync.Mutex
	connected bool
	closed    bool
	sent      [][]byte
	inbound   chan []byte
}

// NewMemoryUpstream builds a test duplex.
func NewMemoryUpstream() *MemoryUpstream {
	return &MemoryUpstream{inbound: make(chan []byte, 64)}
}

// IsConnected implements UpstreamPipe.
func (m *MemoryUpstream) IsConnected() bool {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.connected && !m.closed
}

// Connect implements UpstreamPipe.
func (m *MemoryUpstream) Connect(context.Context) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.connected = true
	return nil
}

// Disconnect implements UpstreamPipe.
func (m *MemoryUpstream) Disconnect(context.Context) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if !m.closed {
		m.closed = true
		close(m.inbound)
	}
	m.connected = false
	return nil
}

// Send implements UpstreamPipe.
func (m *MemoryUpstream) Send(_ context.Context, data []byte) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if !m.connected || m.closed {
		return errors.New("not connected")
	}
	m.sent = append(m.sent, append([]byte(nil), data...))
	return nil
}

// Receive implements UpstreamPipe.
func (m *MemoryUpstream) Receive(ctx context.Context) ([]byte, error) {
	select {
	case <-ctx.Done():
		return nil, ctx.Err()
	case b, ok := <-m.inbound:
		if !ok {
			return nil, nil
		}
		return b, nil
	}
}

// PushFromRemote simulates remote→host application bytes.
func (m *MemoryUpstream) PushFromRemote(data []byte) error {
	m.mu.Lock()
	closed := m.closed
	m.mu.Unlock()
	if closed {
		return errors.New("upstream closed")
	}
	m.inbound <- append([]byte(nil), data...)
	return nil
}

// Sent returns host→remote captures.
func (m *MemoryUpstream) Sent() [][]byte {
	m.mu.Lock()
	defer m.mu.Unlock()
	out := make([][]byte, len(m.sent))
	copy(out, m.sent)
	return out
}

// CompleteRemote signals EOF.
func (m *MemoryUpstream) CompleteRemote() {
	_ = m.Disconnect(context.Background())
}
