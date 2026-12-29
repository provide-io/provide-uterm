//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package vnc

import (
	"context"

	"google.golang.org/grpc"
	"google.golang.org/grpc/metadata"

	pb "github.com/provide-io/provide-uterm/packages/provide-uterm-go/vnc/gen/litevirt/v1"
)

// grpcWriter adapts the gRPC Send() stream to an io.Writer
type grpcWriter struct {
	stream grpc.BidiStreamingClient[pb.VNCData, pb.VNCData]
}

func (w *grpcWriter) Write(p []byte) (n int, err error) {
	if err := w.stream.Send(&pb.VNCData{Data: p}); err != nil {
		return 0, err
	}
	return len(p), nil
}

// litevirtConsole is the console of a machine of litevirt's.
type litevirtConsole struct {
	grpcReader
	grpcWriter
	hangUp context.CancelFunc
}

func (c *litevirtConsole) CloseWrite() error { return c.grpcWriter.stream.CloseSend() }

func (c *litevirtConsole) Close() error {
	c.hangUp()
	return nil
}

// OpenLitevirtConsole opens the console of machine vmName over litevirt's ProxyVNC. It
// stays open until it is closed or ctx is over. The connection cc stays the caller's.
func OpenLitevirtConsole(ctx context.Context, cc grpc.ClientConnInterface, vmName string) (HumanConsole, error) {
	ctx, hangUp := context.WithCancel(ctx)
	stream, err := pb.NewLiteVirtClient(cc).ProxyVNC(metadata.AppendToOutgoingContext(ctx, "x-vm-name", vmName))
	if err != nil {
		hangUp()
		return nil, err
	}
	return &litevirtConsole{grpcReader{stream: stream}, grpcWriter{stream}, hangUp}, nil
}
