//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"testing"
	"testing/synctest"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
)

func TestWSBaseWriteSerializationWaitHonorsContext(t *testing.T) {
	base := &wsBase{}
	entered := make(chan struct{})
	release := make(chan struct{})
	firstDone := make(chan error, 1)
	go func() {
		firstDone <- base.withWrite(context.Background(), func() error {
			close(entered)
			<-release
			return nil
		})
	}()
	<-entered
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Millisecond)
	defer cancel()
	err := base.SendText(ctx, "blocked")
	if !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("serialized write wait error = %v, want deadline exceeded", err)
	}
	close(release)
	if err := <-firstDone; err != nil {
		t.Fatal(err)
	}
}

func TestWSBaseWriteRechecksVisitAfterWaiting(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		visit := &withdrawal.Visit{}
		base := &wsBase{visit: visit}
		result := make(chan error, 1)
		err := base.withWrite(t.Context(), func() error {
			go func() {
				result <- base.withWrite(t.Context(), func() error {
					t.Error("queued writer ran after the visit ended")
					return nil
				})
			}()
			// The second writer is waiting for the first one to finish.
			synctest.Wait()
			visit.Finish(withdrawal.End{})
			return nil
		})
		if err != nil {
			t.Fatal(err)
		}
		if err := <-result; !errors.Is(err, errRightEnded) {
			t.Fatalf("queued write returned %v, want %v", err, errRightEnded)
		}
	})
}
