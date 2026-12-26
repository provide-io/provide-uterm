//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package render

import (
	"bytes"
	"encoding/binary"
	"hash/crc32"
	"image"
	"image/png"
	"slices"
)

const (
	pngSignature = "\x89PNG\r\n\x1a\n"

	pngDisposeBackground = 1
	pngDisposePrevious   = 2
	pngBlendOver         = 1
)

// pngPicture is one picture of an animated PNG, not decoded yet.
type pngPicture struct {
	place  image.Rectangle
	delay  float64 // seconds until the next one
	leaves byte    // what becomes of it before the next one
	blend  byte
	packed []byte
}

// animatedPNG is what a file says of its animation. The standard library reads the one
// picture of a PNG that everybody can show, and so each picture is given to it as a
// file of its own.
type animatedPNG struct {
	header   []byte // the content of IHDR
	shared   []byte // the chunks that hold for each picture
	pictures []*pngPicture
}

func pngChunk(name string, body []byte) []byte {
	out := binary.BigEndian.AppendUint32(nil, uint32(len(body)))
	out = append(append(out, name...), body...)
	return binary.BigEndian.AppendUint32(out, crc32.ChecksumIEEE(out[4:]))
}

// readAnimatedPNG finds the pictures of a PNG, up to the first chunk that is not
// whole, without decoding any. ok is whether the file is animated.
func readAnimatedPNG(data []byte) (file animatedPNG, ok bool) {
	var next *pngPicture
	for at := len(pngSignature); at+8 <= len(data); {
		size, name := int(binary.BigEndian.Uint32(data[at:])), string(data[at+4:at+8])
		at += 8
		if at+size > len(data) {
			break
		}
		body := data[at : at+size]
		at += size + 4
		switch name {
		case "IHDR":
			if file.header == nil { // the first one is known to be whole
				file.header = body
			}
		case "PLTE", "tRNS":
			file.shared = append(file.shared, pngChunk(name, body)...)
		case "acTL":
			ok = ok || len(file.pictures) == 0
		case "fcTL":
			if len(body) < 26 {
				return file, false
			}
			next = pngPictureOf(body)
			file.pictures = append(file.pictures, next)
		case "IDAT":
			if next == nil { // one for whoever shows no animation, and a picture of its own here
				next = &pngPicture{place: file.screen()}
				file.pictures = append(file.pictures, next)
			}
			next.packed = append(next.packed, body...)
		case "fdAT":
			if next != nil && len(body) >= 4 {
				next.packed = append(next.packed, body[4:]...)
			}
		}
	}
	return file, ok && len(file.pictures) > 0
}

func pngPictureOf(control []byte) *pngPicture {
	long := func(at int) int { return int(binary.BigEndian.Uint32(control[at:])) }
	short := func(at int) float64 { return float64(binary.BigEndian.Uint16(control[at:])) }
	parts := short(22)
	if parts == 0 {
		parts = 100
	}
	width, height, left, top := long(4), long(8), long(12), long(16)
	return &pngPicture{
		place: image.Rect(left, top, left+width, top+height), delay: short(20) / parts,
		leaves: control[24], blend: control[25],
	}
}

func (f animatedPNG) screen() image.Rectangle {
	return image.Rect(0, 0, int(binary.BigEndian.Uint32(f.header)), int(binary.BigEndian.Uint32(f.header[4:])))
}

// fit is whether all pictures lie on the screen that the file states.
func (f animatedPNG) fit() bool {
	return !slices.ContainsFunc(f.pictures, func(p *pngPicture) bool { return !p.place.In(f.screen()) })
}

func (f animatedPNG) decode(picture *pngPicture) (pixels, error) {
	header := binary.BigEndian.AppendUint32(nil, uint32(picture.place.Dx()))
	header = binary.BigEndian.AppendUint32(header, uint32(picture.place.Dy()))
	header = append(header, f.header[8:]...)
	file := slices.Concat([]byte(pngSignature), pngChunk("IHDR", header), f.shared,
		pngChunk("IDAT", picture.packed), pngChunk("IEND", nil))
	img, err := png.Decode(bytes.NewReader(file))
	if err != nil {
		return pixels{}, err
	}
	return pixelsOf(img), nil
}

// eachScreen gives show the screen after each picture.
func (f animatedPNG) eachScreen(show func(screen pixels) error) error {
	screen := newPixels(f.screen().Dx(), f.screen().Dy())
	for _, picture := range f.pictures {
		drawn, err := f.decode(picture)
		if err != nil {
			return err
		}
		before := pixels{screen.width, screen.height, slices.Clone(screen.data)}
		for y := range drawn.height {
			row := screen.row(picture.place.Min.Y + y)[picture.place.Min.X:picture.place.Max.X]
			for x, pixel := range drawn.row(y) {
				if picture.blend == pngBlendOver {
					pixel = over(pixel, row[x])
				}
				row[x] = pixel
			}
		}
		// What is shown may be changed.
		if err := show(pixels{screen.width, screen.height, slices.Clone(screen.data)}); err != nil {
			return err
		}
		switch picture.leaves {
		case pngDisposePrevious:
			screen = before
		case pngDisposeBackground:
			for y := range drawn.height {
				clear(screen.row(picture.place.Min.Y + y)[picture.place.Min.X:picture.place.Max.X])
			}
		}
	}
	return nil
}

// over draws a pixel over what is there.
func over(source, target RGBA8) RGBA8 {
	drawn := int(source.A) * 255
	below := int(target.A) * (255 - int(source.A))
	together := drawn + below
	if together == 0 {
		return target
	}
	mixed := func(source, target uint8) uint8 {
		return uint8((2*(int(source)*drawn+int(target)*below) + together) / (2 * together))
	}
	return RGBA8{
		mixed(source.R, target.R), mixed(source.G, target.G), mixed(source.B, target.B),
		uint8((2*together + 255) / 510),
	}
}
