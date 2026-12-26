//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package render

import (
	"bytes"
	"errors"
	"fmt"
	"image"
	"image/color"
	"image/gif"
	"strings"
	"unicode/utf8"

	// Register the stdlib decoders (PNG/JPEG/GIF; animations handled
	// explicitly below).
	_ "image/jpeg"
	_ "image/png"
)

// RGBA8 is one 8-bit RGBA pixel.
type RGBA8 struct {
	R, G, B, A uint8
}

// PixelAt reads a pixel from a frame buffer.
type PixelAt func(x, y int) RGBA8

// RenderFrame renders a single ANSI frame from pixel data using lower-half
// blocks (U+2584) with fg = bottom pixel and bg = top pixel, packing two
// pixel rows per terminal row. Port of render.image.render_frame.
func RenderFrame(pixels PixelAt, pxW, pxH int, sgrFn SGRFunc) string {
	var out strings.Builder
	out.WriteString("\x1b[H")

	for y := 0; y < pxH; y += 2 {
		prevSGR := ""
		for x := range pxW {
			top := pixels(x, y)
			bottom := RGBA8{}
			if y+1 < pxH {
				bottom = pixels(x, y+1)
			}
			if top.A < 128 {
				top = RGBA8{A: top.A}
			}
			if bottom.A < 128 {
				bottom = RGBA8{A: bottom.A}
			}
			fg := RGB{int(bottom.R), int(bottom.G), int(bottom.B)}
			bg := RGB{int(top.R), int(top.G), int(top.B)}
			sgr := sgrFn(fg, bg)
			if sgr != prevSGR {
				out.WriteString(sgr)
				prevSGR = sgr
			}
			out.WriteString("▄")
		}
		out.WriteString("\x1b[0m\r\n")
	}
	return out.String()
}

// The largest terminal size an image is rendered to, and what one animation may
// take: frames, source pixels in all of them together, and characters written. A
// picture is one of a single frame.
const (
	MaxCols = 1000
	MaxRows = 500

	MaxFrames      = 2000
	MaxPixels      = 1 << 28
	MaxOutputChars = 64 << 20
)

// maxOutput is MaxOutputChars, as a variable only so a test can reach it.
var maxOutput = MaxOutputChars

// ErrTooLarge reports an image that passes one of those limits.
var ErrTooLarge = errors.New("image is too large")

// SizeError reports a terminal size no image is rendered to.
type SizeError struct{ Cols, Rows int }

func (e *SizeError) Error() string {
	return fmt.Sprintf("size %dx%d is outside 1x1 to %dx%d", e.Cols, e.Rows, MaxCols, MaxRows)
}

// unread are the kinds of pictures that the reference reads with Pillow and this port
// does not, by how a file of theirs begins. A "?" stands for any byte.
var unread = []struct{ name, begins string }{
	{"WebP", "RIFF????WEBP"},
	{"BMP", "BM"},
	{"TIFF", "II*\x00"},
	{"TIFF", "MM\x00*"},
}

// KindError reports a picture of a kind that is known and not read.
type KindError struct{ Kind string }

func (e *KindError) Error() string {
	return e.Kind + " pictures are not read, only PNG, JPEG and GIF"
}

func refuseUnread(data []byte) error {
	for _, kind := range unread {
		if len(data) < len(kind.begins) {
			continue
		}
		matches := true
		for i := range len(kind.begins) {
			matches = matches && (kind.begins[i] == '?' || kind.begins[i] == data[i])
		}
		if matches {
			return &KindError{kind.name}
		}
	}
	return nil
}

// ImageToANSIFrames converts raw image bytes to ANSI terminal frames plus
// the source FPS (0 for static images); each terminal row packs two pixel rows.
// PNG, JPEG, and GIF are read, and an animated PNG or GIF yields the screen after
// each picture. Port of render.image.image_to_ansi_frames: PNG and GIF give the
// reference's colours, and a JPEG colours close to them, for its decoder rounds in
// another way. What else the reference reads is a *KindError. A size outside 1x1 to
// MaxCols x MaxRows is a *SizeError, an image beyond the other limits ErrTooLarge.
func ImageToANSIFrames(data []byte, cols, rows int, mode ColorMode) ([]string, float64, error) {
	if cols < 1 || cols > MaxCols || rows < 1 || rows > MaxRows {
		return nil, 0, &SizeError{Cols: cols, Rows: rows}
	}
	sgrFn, ok := SGRFunctions[mode]
	if !ok {
		return nil, 0, fmt.Errorf("unknown color mode %q", mode)
	}
	if err := refuseUnread(data); err != nil {
		return nil, 0, err
	}

	// Before anything is decoded: a file of a few bytes can say that it has more
	// pixels than memory holds.
	about, format, err := image.DecodeConfig(bytes.NewReader(data))
	if err != nil {
		return nil, 0, err
	}
	pictures, fit := 1, true
	var hidden []*color.RGBA
	var animated animatedPNG
	moves := false
	switch format {
	case "gif":
		hidden, fit = gifHiddenColors(data)
		pictures = len(hidden)
	case "png":
		if animated, moves = readAnimatedPNG(data); moves {
			pictures, fit = len(animated.pictures), animated.fit()
		}
	}
	if !fit || pictures > MaxFrames || int64(about.Width)*int64(about.Height)*int64(pictures) > MaxPixels {
		return nil, 0, ErrTooLarge
	}

	var frames []string
	written := 0
	show := func(screen pixels) error {
		screen = screen.resampled(cols, rows*2)
		frames = append(frames, RenderFrame(func(x, y int) RGBA8 { return screen.row(y)[x] }, cols, rows*2, sgrFn))
		written += utf8.RuneCountInString(frames[len(frames)-1])
		if written > maxOutput {
			return ErrTooLarge
		}
		return nil
	}

	delay := 0.0
	switch {
	case format == "gif":
		var g *gif.GIF
		if g, err = gif.DecodeAll(bytes.NewReader(data)); err != nil {
			return nil, 0, err
		}
		if len(g.Image) > 1 {
			delay = float64(g.Delay[0]) / 100
		}
		err = eachGIFFrame(g, hidden, func(screen image.Image) error { return show(pixelsOf(screen)) })
	case moves:
		delay = animated.pictures[0].delay
		err = animated.eachScreen(show)
	default:
		var img image.Image
		if img, _, err = image.Decode(bytes.NewReader(data)); err != nil {
			return nil, 0, err
		}
		err = show(pixelsOf(img))
	}
	if err != nil {
		return nil, 0, err
	}
	if delay > 0 {
		return frames, 1 / delay, nil
	}
	return frames, 0, nil
}
