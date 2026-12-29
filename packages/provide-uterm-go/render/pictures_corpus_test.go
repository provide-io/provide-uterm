//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package render

import (
	"encoding/json"
	"errors"
	"image/color"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"testing"
)

// pictureCorpus is one of the files that say what the reference draws of a picture.
type pictureCorpus struct {
	Width  int `json:"width"`
	Height int `json:"height"`
	Rows   []struct {
		Name   string   `json:"name"`
		Data   []byte   `json:"data"`
		Cols   int      `json:"cols"`
		Rows   int      `json:"rows"`
		Frames []string `json:"frames"`
		Drawn  []string `json:"drawn"`
		FPS    *float64 `json:"fps"`
	} `json:"rows"`
}

func readPictures(t *testing.T, name string) pictureCorpus {
	t.Helper()
	raw, err := os.ReadFile(filepath.Join("..", "..", "provide-uterm-ts", "testdata", name+"_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus pictureCorpus
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	return corpus
}

// PNG and GIF, scaled too, do not differ by a colour.
func TestPicturesCorpus(t *testing.T) {
	for _, row := range readPictures(t, "pictures").Rows {
		frames, fps, err := ImageToANSIFrames(row.Data, row.Cols, row.Rows, ModeTruecolor)
		if err != nil || fps != *row.FPS || !slices.Equal(frames, row.Frames) {
			t.Errorf("%s: %v, %v frames a second, want %v\n%q\n%q", row.Name, err, fps, *row.FPS, frames, row.Frames)
		}
	}
}

var (
	ansiNumbers = regexp.MustCompile(`\d+`)
	wholeColors = regexp.MustCompile(`thinned 0|grey|as they are|CMYK`)
)

// numbers are the colours of a frame, one after the other for each character.
func numbers(t *testing.T, frame string) (out []int) {
	t.Helper()
	style := ""
	for _, part := range regexp.MustCompile("\x1b\\[[^m]*m|▄").FindAllString(strings.TrimPrefix(frame, "\x1b[H"), -1) {
		if part != "▄" {
			style = part
			continue
		}
		for _, digits := range ansiNumbers.FindAllString(style, -1) {
			n, _ := strconv.Atoi(digits)
			out = append(out, n)
		}
	}
	return out
}

// A JPEG that the reference draws is drawn, in colours close to its own.
func TestPhotosCorpus(t *testing.T) {
	corpus := readPictures(t, "photos")
	for _, row := range corpus.Rows {
		frames, fps, err := ImageToANSIFrames(row.Data, corpus.Width, corpus.Height/2, ModeTruecolor)
		if strings.Contains(row.Name, "WebP") {
			if kind := new(KindError); !errors.As(err, &kind) || kind.Kind != "WebP" {
				t.Errorf("%s: %v", row.Name, err)
			}
			continue
		}
		if (err == nil) != (row.Drawn != nil) || len(frames) != len(row.Drawn) || fps != 0 {
			t.Errorf("%s: %v, %d frames, %v a second", row.Name, err, len(frames), fps)
			continue
		}
		for i, frame := range frames {
			got, want := numbers(t, frame), numbers(t, row.Drawn[i])
			worst, all := 0, 0
			for j := range want {
				off := max(got[j]-want[j], want[j]-got[j])
				worst, all = max(worst, off), all+off
			}
			// Where the file has less colours than pixels, the reference smooths them.
			if smoothed := !wholeColors.MatchString(row.Name); len(got) != len(want) ||
				all > 8*len(want) || (!smoothed && worst > 3) {
				t.Errorf("%s: %d numbers, want %d, off by %d and %d in all", row.Name, len(got), len(want), worst, all)
			}
		}
	}
}

func TestPicturesOfOtherKindsAreRefusedByName(t *testing.T) {
	if message := (&KindError{"TIFF"}).Error(); message != "TIFF pictures are not read, only PNG, JPEG and GIF" {
		t.Error(message)
	}
	for corpus, name := range map[string]string{"bitmaps": "BMP", "tiffs": "TIFF"} {
		for _, row := range readPictures(t, corpus).Rows {
			_, _, err := ImageToANSIFrames(row.Data, 7, 3, ModeTruecolor)
			if kind := new(KindError); row.Drawn != nil && (!errors.As(err, &kind) || kind.Kind != name) {
				t.Errorf("%s: %v", row.Name, err)
			}
		}
	}
}

// movingPNG is an animated PNG of 2x2 pixels: chunks, with what is behind its header.
func movingPNG(t *testing.T, chunks ...[]byte) []byte {
	t.Helper()
	still := makePNG(t, 2, 2, color.White)
	return slices.Concat(still[:33], slices.Concat(chunks...), still[33:])
}

// placed is the fcTL of a picture of that place, shown for a tenth of a second.
func placed(left, width, height byte) []byte {
	return pngChunk("fcTL", []byte{25: 0, 7: width, 11: height, 15: left, 21: 10})
}

// A file that ends early is refused, not drawn in part.
func TestPicturesCutShort(t *testing.T) {
	for name, data := range map[string][]byte{"GIF": aGIF(t, 2, 4, 4), "PNG": makePNG(t, 4, 4, color.White)} {
		if frames, _, err := ImageToANSIFrames(data[:len(data)-18], 4, 2, Mode16); err == nil || errors.Is(err, ErrTooLarge) {
			t.Errorf("%s: %d frames, %v", name, len(frames), err)
		}
	}
}

func TestAnimatedPNG(t *testing.T) {
	two := pngChunk("acTL", make([]byte, 8))
	draw := func(data []byte) (int, float64, error) {
		frames, fps, err := ImageToANSIFrames(data, 2, 1, Mode16)
		return len(frames), fps, err
	}
	for name, row := range map[string]struct {
		data   []byte
		frames int
		fps    float64
		large  bool
	}{
		"one picture":           {movingPNG(t, two, placed(0, 2, 2)), 1, 10, false},
		"no animation":          {movingPNG(t, placed(0, 2, 2)), 1, 0, false},
		"a control cut short":   {movingPNG(t, two, pngChunk("fcTL", make([]byte, 25))), 1, 0, false},
		"a picture outside":     {movingPNG(t, two, placed(1, 2, 2)), 0, 0, true},
		"a picture of nothing":  {movingPNG(t, two, placed(0, 0, 2)), 0, 0, false},
		"another header":        {movingPNG(t, two, pngChunk("IHDR", nil), placed(0, 2, 2)), 1, 10, false},
		"a chunk that goes on":  {append(movingPNG(t, two, placed(0, 2, 2)), 0xff, 0, 0, 0, 't', 'E', 'X', 't'), 1, 10, false},
		"data without a number": {movingPNG(t, two, pngChunk("fdAT", nil), placed(0, 2, 2), pngChunk("fdAT", nil)), 1, 10, false},
	} {
		if frames, fps, err := draw(row.data); frames != row.frames || fps != row.fps || errors.Is(err, ErrTooLarge) != row.large ||
			(err == nil) != (row.frames > 0) {
			t.Errorf("%s: %d frames, %v a second, %v", name, frames, fps, err)
		}
	}

	// No hundred is said: the time is in hundredths.
	if p := pngPictureOf([]byte{25: 0, 21: 50}); p.delay != 0.5 {
		t.Errorf("a delay of %v", p.delay)
	}
	data := movingPNG(t, two, placed(0, 2, 2))
	written := maxOutput
	defer func() { maxOutput = written }()
	maxOutput = 1
	if _, _, err := draw(data); !errors.Is(err, ErrTooLarge) {
		t.Errorf("written without a limit: %v", err)
	}
}
