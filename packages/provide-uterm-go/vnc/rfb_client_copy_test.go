// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

package vnc

import (
	"bytes"
	"context"
	"encoding/binary"
	"image"
	"image/color"
	"image/png"
	"slices"
	"strconv"
	"strings"
	"testing"
	"time"
)

// playRFB is the framebuffer once the client has read all of script and the
// server has hung up.
func playRFB(t *testing.T, script []byte) *image.RGBA {
	t.Helper()
	conn := newScriptedConn(t, nil)
	go func() {
		_, _ = conn.server.Write(script)
		_ = conn.server.Close()
	}()
	client, err := DialRFB(context.Background(), "host", 5900, dialTo(conn))
	if err != nil {
		t.Fatalf("dial: %v", err)
	}
	select {
	case <-client.done:
	case <-time.After(5 * time.Second):
		t.Fatal("read loop did not stop")
	}
	defer func() { _ = client.Close() }()
	shot, err := client.Screenshot()
	if err != nil {
		t.Fatalf("screenshot: %v", err)
	}
	return shot.(*image.RGBA)
}

// numberedScreen is a session whose 3x3 screen has a blue channel reading 1 to
// 9, in reading order.
func numberedScreen() []byte {
	var pixels []byte
	for n := byte(1); n <= 9; n++ {
		pixels = append(pixels, n, 0, 0, 0)
	}
	return append(handshakeBytes(3, 3), rawUpdateBytes(0, 0, 3, 3, pixels)...)
}

// copyUpdateBytes is an update carrying one CopyRect.
func copyUpdateBytes(from [2]uint16, to [4]uint16) []byte {
	msg := []byte{0, 0, 0, 1}
	for _, v := range to {
		msg = binary.BigEndian.AppendUint16(msg, v)
	}
	msg = binary.BigEndian.AppendUint32(msg, uint32(EncodingCopyRect))
	msg = binary.BigEndian.AppendUint16(msg, from[0])
	return binary.BigEndian.AppendUint16(msg, from[1])
}

// blues is the blue of each pixel, a row at a time.
func blues(img *image.RGBA) string {
	var rows []string
	for y := range img.Rect.Dy() {
		row := ""
		for x := range img.Rect.Dx() {
			row += strconv.Itoa(int(img.RGBAAt(x, y).B))
		}
		rows = append(rows, row)
	}
	return strings.Join(rows, "/")
}

func TestACopyMayOverlapItsSource(t *testing.T) {
	for _, tc := range []struct {
		name string
		from [2]uint16
		to   [4]uint16
		want string
	}{
		{"apart", [2]uint16{0, 0}, [4]uint16{2, 2, 1, 1}, "123/456/781"},
		{"down onto itself", [2]uint16{0, 0}, [4]uint16{0, 1, 3, 2}, "123/123/456"},
		{"up onto itself", [2]uint16{0, 1}, [4]uint16{0, 0, 3, 2}, "456/789/789"},
		{"right onto itself", [2]uint16{0, 0}, [4]uint16{1, 0, 2, 3}, "112/445/778"},
		{"left onto itself", [2]uint16{1, 0}, [4]uint16{0, 0, 2, 3}, "233/566/899"},
		{"down and right", [2]uint16{0, 0}, [4]uint16{1, 1, 2, 2}, "123/412/745"},
		{"up and left", [2]uint16{1, 1}, [4]uint16{0, 0, 2, 2}, "563/896/789"},
		{"down and left", [2]uint16{1, 0}, [4]uint16{0, 1, 2, 2}, "123/236/569"},
		{"up and right", [2]uint16{0, 1}, [4]uint16{1, 0, 2, 2}, "145/478/789"},
		{"onto itself exactly", [2]uint16{0, 0}, [4]uint16{0, 0, 3, 3}, "123/456/789"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			shot := playRFB(t, slices.Concat(numberedScreen(), copyUpdateBytes(tc.from, tc.to)))
			if got := blues(shot); got != tc.want {
				t.Fatalf("screen = %s, want %s", got, tc.want)
			}
			if !shot.Opaque() {
				t.Fatal("a copied pixel lost its alpha")
			}
		})
	}
}

func TestACopyThatLeavesTheScreenEndsTheSession(t *testing.T) {
	for _, tc := range []struct {
		name string
		from [2]uint16
		to   [4]uint16
	}{
		{"source partly outside, to the right", [2]uint16{2, 0}, [4]uint16{0, 0, 2, 1}},
		{"source partly outside, below", [2]uint16{0, 2}, [4]uint16{0, 0, 1, 2}},
		{"source wholly to the right", [2]uint16{3, 0}, [4]uint16{0, 0, 1, 1}},
		{"source wholly below", [2]uint16{0, 3}, [4]uint16{0, 0, 1, 1}},
		{"source as far as can be", [2]uint16{65535, 65535}, [4]uint16{0, 0, 1, 1}},
		{"destination partly outside, to the right", [2]uint16{0, 0}, [4]uint16{2, 0, 2, 1}},
		{"destination partly outside, below", [2]uint16{0, 0}, [4]uint16{0, 2, 1, 2}},
		{"destination wholly outside", [2]uint16{0, 0}, [4]uint16{3, 0, 1, 1}},
		{"destination as far as can be", [2]uint16{0, 0}, [4]uint16{65535, 65535, 1, 1}},
		{"destination as large as can be", [2]uint16{0, 0}, [4]uint16{0, 0, 65535, 65535}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			after := rawUpdateBytes(0, 0, 1, 1, make([]byte, 4))
			shot := playRFB(t, slices.Concat(numberedScreen(), copyUpdateBytes(tc.from, tc.to), after))
			if got := blues(shot); got != "123/456/789" {
				t.Fatalf("screen = %s, want it as it was before the copy", got)
			}
		})
	}
}

// A CopyRect names its source even when it copies nothing, and any source will
// do for nothing.
func TestAnEmptyCopyIsConsumedExactly(t *testing.T) {
	for _, size := range [][2]uint16{{0, 0}, {0, 1}, {1, 0}} {
		empty := copyUpdateBytes([2]uint16{9, 9}, [4]uint16{0, 0, size[0], size[1]})
		after := rawUpdateBytes(0, 0, 1, 1, make([]byte, 4))
		if got := blues(playRFB(t, slices.Concat(numberedScreen(), empty, after))); got != "023/456/789" {
			t.Fatalf("%v: screen = %s", size, got)
		}
	}
}

func TestACopyCutShortDrawsNothing(t *testing.T) {
	msg := copyUpdateBytes([2]uint16{0, 0}, [4]uint16{2, 2, 1, 1})
	if got := blues(playRFB(t, slices.Concat(numberedScreen(), msg[:len(msg)-1]))); got != "123/456/789" {
		t.Fatalf("screen = %s", got)
	}
}

// Red, green and blue in the pixel format asked for: blue first, no alpha.
func TestAScreenshotHasTheColoursTheServerSent(t *testing.T) {
	sent := []byte{0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0}
	shot := playRFB(t, append(handshakeBytes(4, 2), rawUpdateBytes(0, 0, 3, 1, sent)...))
	var encoded bytes.Buffer
	if err := png.Encode(&encoded, shot); err != nil {
		t.Fatalf("encode: %v", err)
	}
	decoded, err := png.Decode(&encoded)
	if err != nil {
		t.Fatalf("decode: %v", err)
	}
	for x, want := range []color.NRGBA{{R: 255, A: 255}, {G: 255, A: 255}, {B: 255, A: 255}} {
		if got := color.NRGBAModel.Convert(decoded.At(x, 0)); got != want {
			t.Fatalf("pixel %d = %v, want %v", x, got, want)
		}
	}
}

// cutTextBytes is a ServerCutText message that declares length bytes of text.
func cutTextBytes(length uint32, text []byte) []byte {
	return append(binary.BigEndian.AppendUint32([]byte{3, 0, 0, 0}, length), text...)
}

// What a server says besides its updates draws nothing, and does not end them.
func TestUpdatesGoOnAfterAMessageThatDrawsNothing(t *testing.T) {
	const blues123, blues233 = "123/456/789", "233/566/899" // before and after the copy
	copyLeft := copyUpdateBytes([2]uint16{1, 0}, [4]uint16{0, 0, 2, 3})
	for _, row := range []struct {
		name    string
		message []byte
		want    string
	}{
		{"a bell", []byte{2}, blues233},
		{"no cut text", cutTextBytes(0, nil), blues233},
		{"cut text", cutTextBytes(4, []byte{0, 0, 0, 1}), blues233},
		{"cut text at the limit", cutTextBytes(maxRFBCutText, make([]byte, maxRFBCutText)), blues233},
		{"a colour map", append([]byte{1, 0, 0, 0, 0, 2}, make([]byte, 12)...), blues233},
		{"cut text over the limit", cutTextBytes(maxRFBCutText+1, make([]byte, maxRFBCutText+1)), blues123},
		{"cut text cut short", cutTextBytes(1000, nil), blues123},
		{"half a cut-text header", []byte{3, 0}, blues123},
		{"half a colour map header", []byte{1, 0}, blues123},
	} {
		got := blues(playRFB(t, slices.Concat(numberedScreen(), row.message, copyLeft)))
		if got != row.want {
			t.Errorf("%s: the screen is %s, want %s", row.name, got, row.want)
		}
	}
}
