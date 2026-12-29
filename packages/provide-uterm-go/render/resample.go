//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package render

import (
	"image"
	"math"
)

// pixels is a picture, row by row, its colours not multiplied by their opacity.
type pixels struct {
	width, height int
	data          []RGBA8
}

func newPixels(width, height int) pixels {
	return pixels{width, height, make([]RGBA8, width*height)}
}

func (p pixels) row(y int) []RGBA8 { return p.data[y*p.width : (y+1)*p.width] }

// pixelsOf reads a picture that this package has decoded or composed.
func pixelsOf(img image.Image) pixels {
	from := img.Bounds()
	out := newPixels(from.Dx(), from.Dy())
	at := pixelReader(img)
	for y := range out.height {
		for x := range out.row(y) {
			out.row(y)[x] = at(from.Min.X+x, from.Min.Y+y)
		}
	}
	return out
}

func pixelReader(img image.Image) PixelAt {
	switch img := img.(type) {
	case *image.NRGBA:
		return func(x, y int) RGBA8 {
			c := img.NRGBAAt(x, y)
			return RGBA8{c.R, c.G, c.B, c.A}
		}
	case *image.NRGBA64:
		return func(x, y int) RGBA8 {
			c := img.NRGBA64At(x, y)
			return RGBA8{uint8(c.R >> 8), uint8(c.G >> 8), uint8(c.B >> 8), uint8(c.A >> 8)}
		}
	case *image.Paletted:
		colors := image.NewNRGBA(image.Rect(0, 0, len(img.Palette), 1))
		for i, color := range img.Palette {
			colors.Set(i, 0, color)
		}
		read := pixelReader(colors)
		return func(x, y int) RGBA8 { return read(int(img.ColorIndexAt(x, y)), 0) }
	default: // each pixel is there, or it is not
		img64 := img.(image.RGBA64Image)
		return func(x, y int) RGBA8 {
			c := img64.RGBA64At(x, y)
			return RGBA8{uint8(c.R >> 8), uint8(c.G >> 8), uint8(c.B >> 8), uint8(c.A >> 8)}
		}
	}
}

// The scaling is Pillow's, pixel for pixel (Resample.c, for channels of eight bits):
// the weights of Lanczos' filter are whole numbers, and so are the colours between the
// two passes. Colours are scaled multiplied by their opacity, so that a pixel nobody
// sees does not colour its neighbours.
const (
	// lanczosReach is how far the filter reaches, in pixels of the smaller picture.
	lanczosReach = 3
	// weightOne is the weight of a pixel that is taken as it is.
	weightOne = 1 << 22
)

func sinc(x float64) float64 {
	if x == 0 {
		return 1
	}
	return math.Sin(x*math.Pi) / (x * math.Pi)
}

// mix is which pixels a new one is made of, and how much of each.
type mix struct {
	first   int
	weights []int
}

func mixes(from, to int) []mix {
	scale := float64(from) / float64(to)
	stretch := max(scale, 1)
	reach := lanczosReach * stretch
	out := make([]mix, to)
	for i := range out {
		center := (float64(i) + 0.5) * scale
		first := max(int(center-reach+0.5), 0)
		parts := make([]float64, min(int(center+reach+0.5), from)-first)
		whole := 0.0
		for j := range parts {
			x := (float64(j+first) - center + 0.5) / stretch
			parts[j] = sinc(x) * sinc(x/lanczosReach)
			whole += parts[j]
		}
		weights := make([]int, len(parts))
		for j, part := range parts {
			weights[j] = int(math.Round(part / whole * weightOne))
		}
		out[i] = mix{first, weights}
	}
	return out
}

// of mixes pixels of data that lie step apart, the first of them at start.
func (m mix) of(data []RGBA8, start, step int) RGBA8 {
	r, g, b, a := weightOne/2, weightOne/2, weightOne/2, weightOne/2
	at := start + m.first*step
	for _, weight := range m.weights {
		p := data[at]
		r += int(p.R) * weight
		g += int(p.G) * weight
		b += int(p.B) * weight
		a += int(p.A) * weight
		at += step
	}
	eight := func(sum int) uint8 { return uint8(min(max(sum>>22, 0), 255)) }
	return RGBA8{eight(r), eight(g), eight(b), eight(a)}
}

func (p pixels) scaledAcross(width int) pixels {
	if width == p.width {
		return p
	}
	out := newPixels(width, p.height)
	for x, m := range mixes(p.width, width) {
		for y := range out.height {
			out.data[y*width+x] = m.of(p.data, y*p.width, 1)
		}
	}
	return out
}

func (p pixels) scaledDown(height int) pixels {
	if height == p.height {
		return p
	}
	out := newPixels(p.width, height)
	for y, m := range mixes(p.height, height) {
		for x := range out.row(y) {
			out.row(y)[x] = m.of(p.data, x, p.width)
		}
	}
	return out
}

// recolor changes the colours in place, each with the opacity of its pixel.
func (p pixels) recolor(color func(value, opacity int) int) {
	for i, c := range p.data {
		opacity := int(c.A)
		p.data[i] = RGBA8{
			uint8(color(int(c.R), opacity)), uint8(color(int(c.G), opacity)), uint8(color(int(c.B), opacity)), c.A,
		}
	}
}

// weakened is value * opacity / 255, rounded without a division.
func weakened(value, opacity int) int {
	product := value*opacity + 128
	return (product>>8 + product) >> 8
}

func restored(value, opacity int) int {
	if opacity == 0 {
		return value
	}
	return min(255*value/opacity, 255)
}

// resampled is the picture at another size. p is not to be used after.
func (p pixels) resampled(width, height int) pixels {
	if p.width == width && p.height == height {
		return p
	}
	p.recolor(weakened)
	// The colours in between are whole numbers, so the order is seen in what comes out.
	if p.height-height > max(0, (p.width-width)*2) {
		p = p.scaledDown(height).scaledAcross(width)
	} else {
		p = p.scaledAcross(width).scaledDown(height)
	}
	p.recolor(restored)
	return p
}
