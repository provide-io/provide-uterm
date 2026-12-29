//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package render

import (
	"bytes"
	"encoding/json"
	"errors"
	"image"
	"image/color"
	"image/gif"
	"os"
	"reflect"
	"strings"
	"testing"
)

// TestGIFsAreComposed replays the animations of shellcommands_golden whose pictures
// cover a part of the screen: what Pillow shows after each.
func TestGIFsAreComposed(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/shellcommands_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Render []struct {
			Name, Line, Output string
			Pages              map[string]struct {
				Body []byte `json:"body_base64"`
			}
			Animation *struct{ Frames []string }
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	replayed := 0
	for _, row := range corpus.Render {
		if !strings.HasPrefix(row.Line, "render --cols 4 --rows 2 ") {
			continue
		}
		replayed++
		frames, _, err := ImageToANSIFrames(row.Pages["/x"].Body, 4, 2, ModeTruecolor)
		if err != nil {
			t.Errorf("%s: %v", row.Name, err)
			continue
		}
		if row.Animation == nil { // a still, with the prompt behind it
			if len(frames) != 1 || !strings.HasPrefix(row.Output, frames[0]) {
				t.Errorf("%s:\n got %q\nwant %q", row.Name, frames, row.Output)
			}
		} else if !reflect.DeepEqual(frames, row.Animation.Frames) {
			t.Errorf("%s:\n got %q\nwant %q", row.Name, frames, row.Animation.Frames)
		}
	}
	if replayed == 0 {
		t.Error("no animations")
	}
}

// An index that a table does not have is its first colour.
func TestColorsThatATableDoesNotHave(t *testing.T) {
	red, blue := color.RGBA{R: 250, A: 255}, color.RGBA{B: 250, A: 255}
	picture := image.NewPaletted(image.Rect(0, 0, 1, 1), color.Palette{red, blue})
	for index, want := range map[byte]color.Color{0: red, 1: blue, 2: red, 255: red} {
		if got := colorOf(picture, index); got != want {
			t.Errorf("colour %d is %v, want %v", index, got, want)
		}
	}

	clear := image.NewPaletted(image.Rect(0, 0, 1, 1), color.Palette{red, color.Transparent})
	var buf bytes.Buffer
	if err := gif.EncodeAll(&buf, &gif.GIF{Image: []*image.Paletted{picture, clear}, Delay: []int{1, 1}}); err != nil {
		t.Fatal(err)
	}
	data := buf.Bytes()
	control := bytes.LastIndex(data, []byte{0x21, 0xf9, 4})
	for index, want := range map[byte]color.RGBA{0: red, 2: red, 255: red} {
		data[control+6] = index
		if got, _ := gifHiddenColors(data); len(got) != 2 || got[0] != nil || got[1] == nil || *got[1] != want {
			t.Errorf("transparent index %d: %v, want %v", index, got, want)
		}
	}
}

func TestAStillThatIsTooLarge(t *testing.T) {
	saved := maxOutput
	t.Cleanup(func() { maxOutput = saved })
	maxOutput = 1
	if frames, _, err := ImageToANSIFrames(makePNG(t, 1, 1, color.White), 1, 1, ModeTruecolor); !errors.Is(err, ErrTooLarge) {
		t.Errorf("%d frames, %v", len(frames), err)
	}
}
