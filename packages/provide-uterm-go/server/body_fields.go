//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"errors"
	"fmt"
	"net/http"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// What a field may hold, as the reference's models have it: a value out of range is
// refused and never brought into it, since nobody asked for the one that comes of that.
const (
	presetLeaseS    = 90
	longestLeaseS   = 14_400
	longestOwner    = 200
	longestKeys     = 10_000
	longestPrompt   = 200 // of a prompt id and of an expression, each
	presetGuardMS   = 2_000
	shortestGuardMS = 100
	longestGuardMS  = 30_000
	presetPollMS    = 120
	shortestPollMS  = 50
	longestPollMS   = 5_000
)

// boundedNumber reads the whole number between least and most that body has as key, or
// preset without one. The error is the 422 detail for anything else.
func boundedNumber(body map[string]any, key string, preset, least, most int) (int, error) {
	given, there := body[key]
	if !there {
		return preset, nil
	}
	number, why := serverconfig.LaxInt(given)
	if why != "" || number < int64(least) || number > int64(most) {
		return 0, fmt.Errorf("%s must be a whole number from %d to %d", key, least, most)
	}
	return int(number), nil
}

// boundedText reads the text of least to most characters that body has as key, or preset
// without one. The error is the 422 detail for anything else.
func boundedText(body map[string]any, key, preset string, least, most int) (string, error) {
	given, there := body[key]
	if !there {
		return preset, nil
	}
	text, isText := given.(string)
	length := utf8.RuneCountInString(text)
	switch {
	case !isText:
		return "", errors.New(key + " must be a string")
	case length < least || length > most:
		return "", fmt.Errorf("%s must be a string of %d to %d characters", key, least, most)
	}
	return text, nil
}

// boundedOptionalText is boundedText for a field that may be null as well.
func boundedOptionalText(body map[string]any, key string, most int) (string, error) {
	if body[key] == nil {
		return "", nil
	}
	return boundedText(body, key, "", 0, most)
}

// refuseField answers a request one of whose fields was not read because of err, if
// there is one, and reports whether it goes on.
func refuseField(w http.ResponseWriter, err error) bool {
	if err != nil {
		detailError(w, http.StatusUnprocessableEntity, err.Error())
	}
	return err == nil
}

// readLease is how long a lease the caller asks for, in seconds.
func readLease(body map[string]any) (int, error) {
	return boundedNumber(body, "lease_s", presetLeaseS, 1, longestLeaseS)
}

// promptGuard is what the screen has to show before input is typed, and for how long.
type promptGuard struct {
	promptID, regex   string
	timeoutMS, pollMS int
}

func readGuard(body map[string]any) (guard promptGuard, err error) {
	if guard.promptID, err = boundedOptionalText(body, "expect_prompt_id", longestPrompt); err != nil {
		return guard, err
	}
	if guard.regex, err = boundedOptionalText(body, "expect_regex", longestPrompt); err != nil {
		return guard, err
	}
	if guard.timeoutMS, err = boundedNumber(body, "timeout_ms", presetGuardMS, shortestGuardMS, longestGuardMS); err != nil {
		return guard, err
	}
	guard.pollMS, err = boundedNumber(body, "poll_interval_ms", presetPollMS, shortestPollMS, longestPollMS)
	return guard, err
}
