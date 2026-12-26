//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package render

import (
	"bytes"
	"errors"
	"image"
	"image/color"
	"image/gif"
	"image/png"
	"math"
	"strings"
	"testing"
)

func TestRenderFrameHalfBlocks(t *testing.T) {
	// 2×2: top row red, bottom row blue.
	pixels := func(x, y int) RGBA8 {
		if y == 0 {
			return RGBA8{R: 255, A: 255}
		}
		return RGBA8{B: 255, A: 255}
	}
	got := RenderFrame(pixels, 2, 2, SGRTruecolor)
	if !strings.HasPrefix(got, "\x1b[H") {
		t.Fatalf("missing home: %q", got)
	}
	// fg = bottom (blue), bg = top (red); style emitted once, block twice.
	want := "\x1b[38;2;0;0;255;48;2;255;0;0m▄▄"
	if !strings.Contains(got, want) {
		t.Fatalf("got %q want fragment %q", got, want)
	}
	if !strings.HasSuffix(got, "\x1b[0m\r\n") {
		t.Fatalf("missing row terminator: %q", got)
	}
}

func TestRenderFrameOddHeightAndTransparency(t *testing.T) {
	// Height 1: bottom pixel is implicit transparent black.
	pixels := func(x, y int) RGBA8 { return RGBA8{R: 200, G: 100, B: 50, A: 255} }
	got := RenderFrame(pixels, 1, 1, SGRTruecolor)
	if !strings.Contains(got, "\x1b[38;2;0;0;0;48;2;200;100;50m▄") {
		t.Fatalf("got %q", got)
	}
	// Alpha < 128 forces black.
	trans := func(x, y int) RGBA8 { return RGBA8{R: 255, G: 255, B: 255, A: 10} }
	got = RenderFrame(trans, 1, 2, SGRTruecolor)
	if !strings.Contains(got, "\x1b[38;2;0;0;0;48;2;0;0;0m▄") {
		t.Fatalf("got %q", got)
	}
}

func makePNG(t *testing.T, w, h int, c color.Color) []byte {
	t.Helper()
	img := image.NewRGBA(image.Rect(0, 0, w, h))
	for y := range h {
		for x := range w {
			img.Set(x, y, c)
		}
	}
	var buf bytes.Buffer
	if err := png.Encode(&buf, img); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

func TestImageToANSIFramesStaticPNG(t *testing.T) {
	data := makePNG(t, 8, 8, color.RGBA{R: 255, A: 255})
	frames, fps, err := ImageToANSIFrames(data, 4, 2, ModeTruecolor)
	if err != nil {
		t.Fatal(err)
	}
	if len(frames) != 1 || fps != 0 {
		t.Fatalf("frames=%d fps=%v", len(frames), fps)
	}
	if !strings.Contains(frames[0], "▄") || !strings.Contains(frames[0], "255;0;0") {
		t.Fatalf("frame = %q", frames[0])
	}
	// Row count: rows terminal rows.
	if got := strings.Count(frames[0], "\r\n"); got != 2 {
		t.Fatalf("row count = %d", got)
	}
}

func TestImageToANSIFramesAnimatedGIF(t *testing.T) {
	frame1 := image.NewPaletted(image.Rect(0, 0, 4, 4), []color.Color{color.RGBA{R: 255, A: 255}})
	frame2 := image.NewPaletted(image.Rect(0, 0, 4, 4), []color.Color{color.RGBA{B: 255, A: 255}})
	var buf bytes.Buffer
	err := gif.EncodeAll(&buf, &gif.GIF{
		Image: []*image.Paletted{frame1, frame2},
		Delay: []int{10, 10}, // 100ms per frame → 10 fps
	})
	if err != nil {
		t.Fatal(err)
	}
	frames, fps, err := ImageToANSIFrames(buf.Bytes(), 4, 2, Mode256)
	if err != nil {
		t.Fatal(err)
	}
	if len(frames) != 2 {
		t.Fatalf("frames = %d", len(frames))
	}
	if fps != 10.0 {
		t.Fatalf("fps = %v", fps)
	}
}

func TestImageToANSIFramesGIFZeroDelay(t *testing.T) {
	frame1 := image.NewPaletted(image.Rect(0, 0, 2, 2), []color.Color{color.Black})
	frame2 := image.NewPaletted(image.Rect(0, 0, 2, 2), []color.Color{color.White})
	var buf bytes.Buffer
	if err := gif.EncodeAll(&buf, &gif.GIF{Image: []*image.Paletted{frame1, frame2}, Delay: []int{0, 0}}); err != nil {
		t.Fatal(err)
	}
	_, fps, err := ImageToANSIFrames(buf.Bytes(), 2, 1, Mode16)
	if err != nil || fps != 0 {
		t.Fatalf("fps=%v err=%v", fps, err)
	}
}

func TestImageToANSIFramesErrors(t *testing.T) {
	if _, _, err := ImageToANSIFrames([]byte("not an image"), 4, 2, ModeTruecolor); err == nil {
		t.Fatal("expected decode error")
	}
	data := makePNG(t, 2, 2, color.White)
	if _, _, err := ImageToANSIFrames(data, 4, 2, ColorMode("bogus")); err == nil {
		t.Fatal("expected mode error")
	}
}

// The size comes from a command line and sizes the pixel buffer.
func TestImageToANSIFramesSizeLimits(t *testing.T) {
	data := makePNG(t, 2, 2, color.White)
	for _, size := range [][2]int{
		{0, 24}, {80, 0}, {-1, 24}, {4000000000, 24}, {80, math.MaxInt}, {MaxCols + 1, 1}, {1, MaxRows + 1},
	} {
		_, _, err := ImageToANSIFrames(data, size[0], size[1], ModeTruecolor)
		var sizeErr *SizeError
		if !errors.As(err, &sizeErr) || sizeErr.Cols != size[0] || sizeErr.Rows != size[1] ||
			!strings.Contains(err.Error(), "is outside 1x1 to 1000x500") {
			t.Errorf("%v: err = %v, want a SizeError", size, err)
		}
	}
	frames, _, err := ImageToANSIFrames(data, MaxCols, MaxRows, Mode16)
	if err != nil || len(frames) != 1 || strings.Count(frames[0], "\r\n") != MaxRows {
		t.Errorf("largest size: %d frames, %v", len(frames), err)
	}
}

func TestResizeBilinearGradient(t *testing.T) {
	// A 2×1 black/white image scaled to 4×1 must interpolate monotonically.
	img := image.NewRGBA(image.Rect(0, 0, 2, 1))
	img.Set(0, 0, color.RGBA{A: 255})
	img.Set(1, 0, color.RGBA{R: 255, G: 255, B: 255, A: 255})
	out := resizeBilinear(img, 4, 1)
	for i := 1; i < 4; i++ {
		if out[i].R < out[i-1].R {
			t.Fatalf("not monotone: %v", out)
		}
	}
	if out[0].R > 64 || out[3].R < 192 {
		t.Fatalf("endpoints off: %v", out)
	}
}

// aGIF is an animation of n pictures of that size.
func aGIF(t *testing.T, n, width, height int) []byte {
	t.Helper()
	all := &gif.GIF{}
	for range n {
		all.Image = append(all.Image, image.NewPaletted(image.Rect(0, 0, width, height), []color.Color{color.Black, color.White}))
		all.Delay = append(all.Delay, 1)
	}
	var buf bytes.Buffer
	if err := gif.EncodeAll(&buf, all); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

func TestGIFFramesAreCounted(t *testing.T) {
	animation := aGIF(t, 3, 2, 2)
	// The pictures' own colours instead of the ones they share.
	if got, fit := gifHiddenColors(animation); len(got) != 3 || !fit {
		t.Errorf("%d frames, want 3", len(got))
	}
	for end := range animation {
		if got, _ := gifHiddenColors(animation[:end]); len(got) > 3 {
			t.Errorf("%d frames in the first %d bytes", len(got), end)
		}
	}
}

// What an animation may take is refused before it is taken: a GIF of a few KB
// can ask for more memory than there is.
func TestImagesThatAreTooLarge(t *testing.T) {
	refused := func(name string, data []byte) {
		t.Helper()
		if frames, _, err := ImageToANSIFrames(data, 1, 1, ModeTruecolor); !errors.Is(err, ErrTooLarge) {
			t.Errorf("%s: %d frames, %v", name, len(frames), err)
		}
	}
	taken := func(name string, data []byte, frames int) {
		t.Helper()
		if got, _, err := ImageToANSIFrames(data, 1, 1, ModeTruecolor); err != nil || len(got) != frames {
			t.Errorf("%s: %d frames, %v", name, len(got), err)
		}
	}
	taken("as many frames as may be", aGIF(t, MaxFrames, 1, 1), MaxFrames)
	refused("a frame more", aGIF(t, MaxFrames+1, 1, 1))
	huge := aGIF(t, 1, 1, 1)
	huge[6], huge[7], huge[8], huge[9] = 0xff, 0xff, 0xff, 0xff // says that it is 65535x65535
	refused("a small file with many pixels", huge)

	saved := maxOutput
	t.Cleanup(func() { maxOutput = saved })
	frames, _, _ := ImageToANSIFrames(aGIF(t, 2, 1, 1), 1, 1, ModeTruecolor)
	maxOutput = 2 * len([]rune(frames[0]))
	taken("as much output as may be", aGIF(t, 2, 1, 1), 2)
	refused("more output", aGIF(t, 3, 1, 1))
}

func TestAPictureThatEndsTooSoon(t *testing.T) {
	data := makePNG(t, 8, 8, color.White)
	if _, _, err := ImageToANSIFrames(data[:len(data)-20], 1, 1, ModeTruecolor); err == nil {
		t.Error("it was drawn")
	}
}
