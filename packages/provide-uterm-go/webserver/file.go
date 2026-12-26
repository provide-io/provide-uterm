//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package webserver

import (
	"cmp"
	"crypto/md5" //nolint:gosec // names a version of a file, as the reference does
	"crypto/rand"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"slices"
	"strconv"
	"strings"
	"syscall"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/pynumber"
)

// maxRanges is how many ranges one request may name before the header counts for nothing.
const maxRanges = 100

// byteRange is what is sent of a file, from start on and before end.
type byteRange struct{ start, end int64 }

// ServeFile answers with the file at path, whose type is mediaType, to be saved as filename. It says
// which version of it this is, and sends one part of it, or several, where the request asks
// for them. Port of Starlette's FileResponse, whose words and whose ETag these are: a
// download that was begun at one server goes on at another. Where there is no file it
// returns an error, and has answered nothing.
func ServeFile(w http.ResponseWriter, r *http.Request, path, mediaType, filename string) error {
	// A pipe is not to be waited for. Without a file, Stat says so.
	file, _ := os.OpenFile(path, os.O_RDONLY|syscall.O_NONBLOCK, 0) //nolint:gosec // the caller's to judge
	defer func() { _ = file.Close() }()
	info, err := file.Stat()
	if err != nil || !info.Mode().IsRegular() {
		return errNoFile
	}
	size, changed := info.Size(), info.ModTime()
	// As CPython adds the two up, which is not always the nearest double.
	seconds := float64(changed.Unix()) + float64(changed.Nanosecond())*1e-9
	sum := md5.Sum(fmt.Appendf(nil, "%s-%d", pynumber.Repr(seconds), size)) //nolint:gosec // see the import
	version, modified := `"`+hex.EncodeToString(sum[:])+`"`, changed.UTC().Format(http.TimeFormat)

	var parts []byteRange
	asked, unless := r.Header.Get("Range"), r.Header.Get("If-Range")
	if asked != "" && (unless == "" || unless == version || unless == modified) {
		if parts, err = readRanges(asked, size); err != nil {
			refuseRange(w, size, err)
			return nil
		}
	}

	headers := w.Header()
	headers.Set("Accept-Ranges", "bytes")
	headers.Set("Content-Disposition", attachment(filename))
	headers.Set("Last-Modified", modified)
	headers.Set("Etag", version)
	switch len(parts) {
	case 0:
		sendParts(w, http.StatusOK, mediaType, size, io.NewSectionReader(file, 0, size))
		return nil
	case 1:
		headers.Set("Content-Range", parts[0].of(size))
		length := parts[0].end - parts[0].start
		sendParts(w, http.StatusPartialContent, mediaType, length, io.NewSectionReader(file, parts[0].start, length))
		return nil
	}
	between := rand.Text()
	var pieces []io.Reader
	var length int64
	add := func(piece io.Reader, long int64) { pieces, length = append(pieces, piece), length+long }
	say := func(text string) { add(strings.NewReader(text), int64(len(text))) }
	for _, part := range parts {
		say("--" + between + "\r\nContent-Type: " + mediaType + "\r\nContent-Range: " + part.of(size) + "\r\n\r\n")
		add(io.NewSectionReader(file, part.start, part.end-part.start), part.end-part.start)
		say("\r\n")
	}
	say("--" + between + "--")
	sendParts(w, http.StatusPartialContent, "multipart/byteranges; boundary="+between, length, pieces...)
	return nil
}

// of is how a header says which part of a file of size bytes this is.
func (part byteRange) of(size int64) string {
	return fmt.Sprintf("bytes %d-%d/%d", part.start, part.end-1, size)
}

func sendParts(w http.ResponseWriter, status int, mediaType string, length int64, pieces ...io.Reader) {
	w.Header().Set("Content-Type", mediaType)
	w.Header().Set("Content-Length", strconv.FormatInt(length, 10))
	w.WriteHeader(status)
	// One who has gone in the middle of it is told nothing more.
	_, _ = io.Copy(w, io.MultiReader(pieces...))
}

// attachment says to save what is sent as filename.
func attachment(filename string) string {
	quoted := strings.ReplaceAll(url.QueryEscape(filename), "+", "%20")
	if quoted != filename {
		return "attachment; filename*=utf-8''" + quoted
	}
	return `attachment; filename="` + filename + `"`
}

var errNoFile = errors.New("not a file")

// errPastTheEnd refuses a part that begins where the file has ended. Any other error of
// readRanges says what is wrong with the header.
var errPastTheEnd = errors.New("past the end")

func refuseRange(w http.ResponseWriter, size int64, why error) {
	status, text := http.StatusBadRequest, why.Error()
	if errors.Is(why, errPastTheEnd) {
		status, text = http.StatusRequestedRangeNotSatisfiable, ""
		w.Header().Set("Content-Range", fmt.Sprintf("bytes */%d", size))
	}
	w.Header().Set("Content-Type", "text/plain; charset=utf-8")
	w.WriteHeader(status)
	_, _ = io.WriteString(w, text)
}

// readRanges is what header asks for of a file of size bytes, in order and merged where one
// goes on in the next. None is the whole file.
func readRanges(header string, size int64) ([]byteRange, error) {
	unit, list, found := strings.Cut(header, "=")
	if !found {
		return nil, errors.New("Malformed range header.") //nolint:staticcheck // the reference's words
	}
	if strings.ToLower(strings.TrimSpace(unit)) != "bytes" {
		return nil, errors.New("Only support bytes range") //nolint:staticcheck // the reference's words
	}
	named := strings.Split(list, ",")
	if len(named) > maxRanges {
		return nil, nil
	}
	var parts []byteRange
	for _, text := range named {
		if part, ok := readRange(text, size); ok {
			parts = append(parts, part)
		}
	}
	if len(parts) == 0 {
		return nil, errors.New("Range header: range must be requested") //nolint:staticcheck // the reference's words
	}
	if slices.ContainsFunc(parts, func(part byteRange) bool { return part.start >= size }) {
		return nil, errPastTheEnd
	}
	if slices.ContainsFunc(parts, func(part byteRange) bool { return part.start >= part.end }) {
		return nil, errors.New("Range header: start must be less than end") //nolint:staticcheck // the reference's words
	}
	slices.SortFunc(parts, func(a, b byteRange) int { return cmp.Compare(a.start, b.start) })
	merged := parts[:1]
	for _, part := range parts[1:] {
		if last := &merged[len(merged)-1]; part.start <= last.end {
			last.end = max(last.end, part.end)
		} else {
			merged = append(merged, part)
		}
	}
	return merged, nil
}

// readRange reads one of the parts that a header names. One that is none is passed over.
func readRange(text string, size int64) (byteRange, bool) {
	from, to, found := strings.Cut(strings.TrimSpace(text), "-")
	first, noFirst := pynumber.Int(from)
	last, noLast := pynumber.Int(to)
	badLast := noLast != nil && !errors.Is(noLast, strconv.ErrRange)
	switch {
	case !found:
		return byteRange{}, false
	case strings.TrimSpace(from) == "": // the last so many bytes
		return byteRange{max(size-int64(last), 0), size}, !badLast
	case noFirst != nil && !errors.Is(noFirst, strconv.ErrRange):
		return byteRange{}, false
	case strings.TrimSpace(to) == "" || !badLast && int64(last) >= size:
		return byteRange{int64(first), size}, true
	}
	return byteRange{int64(first), int64(last) + 1}, !badLast
}
