//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package render

import (
	"image"
	"image/color"
	"image/draw"
	"image/gif"
)

// How a picture of a GIF leaves its place for the next one: as disposeBackground,
// with what was there before for all above it, and as it is for the one below it.
const (
	disposeUnsaid     = 0
	disposeBackground = 2
)

// eachGIFFrame composes the pictures of a GIF on its screen as Pillow does, and
// gives show the screen after each. A picture may cover a part of the screen only,
// and its disposal says what becomes of that part before the next one is drawn.
// hidden is what gifHiddenColors says of the same file.
func eachGIFFrame(g *gif.GIF, hidden []*color.RGBA, show func(screen image.Image) error) error {
	screen := image.NewRGBA(image.Rect(0, 0, g.Config.Width, g.Config.Height))
	if hidden[0] == nil { // else nothing is there where the first picture is not
		fill(screen, screen.Rect, colorOf(g.Image[0], 0))
	}
	disposal := byte(disposeUnsaid)
	for i, picture := range g.Image {
		if g.Disposal[i] != disposeUnsaid {
			disposal = g.Disposal[i] // else the one before it holds
		}
		var before image.Image = image.Transparent
		if i > 0 {
			before = crop(screen, picture.Rect)
		}
		draw.Draw(screen, picture.Rect, picture, picture.Rect.Min, draw.Over)
		if err := show(screen); err != nil {
			return err
		}
		switch {
		case disposal < disposeBackground:
		case disposal > disposeBackground:
			if i > 0 || hidden[0] != nil {
				draw.Draw(screen, picture.Rect, before, picture.Rect.Min, draw.Src)
			}
		case hidden[i] == nil:
			fill(screen, picture.Rect, colorOf(picture, g.BackgroundIndex))
		case hidden[0] == nil: // a screen without transparency gets none
			fill(screen, picture.Rect, *hidden[i])
		default:
			fill(screen, picture.Rect, color.Transparent)
		}
	}
	return nil
}

func fill(screen *image.RGBA, place image.Rectangle, with color.Color) {
	draw.Draw(screen, place, image.NewUniform(with), image.Point{}, draw.Src)
}

func crop(screen *image.RGBA, place image.Rectangle) *image.RGBA {
	part := image.NewRGBA(place)
	draw.Draw(part, place, screen, place.Min, draw.Src)
	return part
}

// colorOf is a colour of the picture's table, and the first one for an index that
// the table does not have.
func colorOf(picture *image.Paletted, index byte) color.Color {
	if int(index) >= len(picture.Palette) {
		index = 0
	}
	return picture.Palette[index]
}

// gifHiddenColors has an entry for each picture of a GIF, as far as the file goes,
// without decoding any: the colour that its table has for its transparent pixels,
// and nil for a picture that has no such pixels. fit is whether all of them lie on
// the screen that the file states.
func gifHiddenColors(data []byte) (pictures []*color.RGBA, fit bool) {
	const (
		header    = 13
		extension = 0x21
		control   = 0xf9
		picture   = 0x2c
	)
	// table is the length of the colour table that flags announce.
	table := func(flags byte) int {
		if flags&0x80 == 0 {
			return 0
		}
		return 3 << (flags&7 + 1)
	}
	at := func(i int) byte { // 0 beyond the end, which is no block
		if i < len(data) {
			return data[i]
		}
		return 0
	}
	size := func(i int) int { return int(at(i)) | int(at(i+1))<<8 }
	fit = true
	hidden := -1 // the index that the next picture does not draw
	for i := header + table(at(10)); ; {
		switch at(i) {
		case extension:
			if at(i+1) == control && at(i+3)&1 != 0 {
				hidden = int(at(i + 6))
			}
			i += 2 // and its label
		case picture:
			fit = fit && size(i+1)+size(i+5) <= size(6) && size(i+3)+size(i+7) <= size(8)
			start, length := header, table(at(10))
			if own := table(at(i + 9)); own > 0 {
				start, length = i+10, own
			}
			var c *color.RGBA
			if hidden >= 0 {
				if hidden*3 < length {
					start += hidden * 3
				}
				c = &color.RGBA{at(start), at(start + 1), at(start + 2), 0xff}
			}
			pictures = append(pictures, c)
			hidden = -1
			i += 10 + table(at(i+9)) + 1 // the place, the colours and the code size
		default:
			return pictures, fit
		}
		for at(i) != 0 {
			i += 1 + int(at(i))
		}
		i++
	}
}
