//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package mcp

import (
	"context"
	"encoding/json"
	"fmt"
	"math"
	"regexp"
	"strconv"
	"strings"

	mcpgo "github.com/mark3labs/mcp-go/v2/mcp"
	"github.com/mark3labs/mcp-go/v2/server"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
)

// What a tool takes, once: it is published and checked from the same list, so a tool takes
// nothing that it does not tell of. The schemas are the ones that the reference has from
// its signatures, and a value is read as its pydantic does: a model that writes "45" for 45
// is understood.

// kind is what an argument holds, as JSON schema calls it.
type kind string

const (
	text     kind = "string"
	integer  kind = "integer"
	number   kind = "number"
	textList kind = "array"
)

// param is one argument of a tool. One that may be left out has a fallback; without a
// fallback it may be null, too, and then the tool finds none.
type param struct {
	name     string
	kind     kind
	needed   bool
	fallback any
}

func required(name string, k kind) param { return param{name: name, kind: k, needed: true} }
func nullable(name string, k kind) param { return param{name: name, kind: k} }
func optional(name string, k kind, fallback any) param {
	return param{name: name, kind: k, fallback: fallback}
}

func (p param) schema() map[string]any {
	words := strings.Split(p.name, "_")
	for i, word := range words {
		words[i] = strings.ToUpper(word[:1]) + word[1:]
	}
	schema := map[string]any{"title": strings.Join(words, " "), "type": p.kind}
	switch {
	case p.kind == textList:
		schema["items"] = map[string]any{"type": text}
	case !p.needed && p.fallback == nil:
		delete(schema, "type")
		schema["anyOf"] = []any{map[string]any{"type": p.kind}, map[string]any{"type": "null"}}
		schema["default"] = nil
	case !p.needed:
		schema["default"] = p.fallback
	}
	return schema
}

// publish is a tool as it is listed. The arguments keep their order, which a model sees.
func publish(name, description string, params []param) mcpgo.Tool {
	var properties, needed []string
	for _, p := range params {
		schema, _ := json.Marshal(p.schema()) // of texts and numbers
		properties = append(properties, strconv.Quote(p.name)+":"+string(schema))
		if p.needed {
			needed = append(needed, strconv.Quote(p.name))
		}
	}
	input := `{"properties":{` + strings.Join(properties, ",") + `}`
	if len(needed) > 0 {
		input += `,"required":[` + strings.Join(needed, ",") + `]`
	}
	tool := mcpgo.NewToolWithRawSchema(name, description, json.RawMessage(input+`,"title":"`+name+`Arguments","type":"object"}`))
	tool.RawOutputSchema = json.RawMessage(`{"additionalProperties":true,"title":"` + name + `DictOutput","type":"object"}`)
	return tool
}

// tool is a tool whose arguments are read before anything else happens. Who may call it is
// asked next, and then fn finds each argument as its kind has it, and no others: a string,
// an int, a float64 or a list of strings.
func (a *AuthorizationContext) tool(name, description string, params []param, fn toolFunc) server.ServerTool {
	guarded := a.guard(name, fn)
	return server.ServerTool{
		Tool: publish(name, description, params),
		Handler: func(ctx context.Context, req mcpgo.CallToolRequest) (*mcpgo.CallToolResult, error) {
			args, faults := read(params, req.GetArguments())
			if len(faults) > 0 {
				return mcpgo.NewToolResultError(refusal(name, faults)), nil
			}
			req.Params.Arguments = args
			return guarded(ctx, req)
		},
	}
}

// fault is what is wrong with an argument. It never repeats the value, which may be a
// password.
type fault struct{ where, what, code string }

func refusal(tool string, faults []fault) string {
	plural := "s"
	if len(faults) == 1 {
		plural = ""
	}
	said := fmt.Sprintf("Error executing tool %s: %d validation error%s for %sArguments", tool, len(faults), plural, tool)
	for _, f := range faults {
		said += fmt.Sprintf("\n%s\n  %s [type=%s]", f.where, f.what, f.code)
	}
	return said
}

func read(params []param, given map[string]any) (map[string]any, []fault) {
	args := map[string]any{}
	var faults []fault
	for _, p := range params {
		value, there := given[p.name]
		if !there {
			if p.needed {
				faults = append(faults, fault{p.name, "Field required", "missing"})
			}
			value = p.fallback
		} else {
			var wrong []fault
			value, wrong = p.read(value)
			faults = append(faults, wrong...)
		}
		if value != nil {
			args[p.name] = value
		}
	}
	return args, faults
}

func (p param) read(value any) (any, []fault) {
	mayBeNull := !p.needed && p.fallback == nil
	if packed, isText := value.(string); isText && (p.kind != text || mayBeNull) {
		value = unpacked(packed)
	}
	if value == nil && mayBeNull {
		return nil, nil
	}
	var what, code string
	switch p.kind {
	case text:
		value, what, code = readText(value)
	case integer:
		value, what, code = readInteger(value)
	case number:
		value, what, code = readNumber(value)
	case textList:
		return p.readList(value)
	}
	if code != "" {
		return nil, []fault{{p.name, what, code}}
	}
	return value, nil
}

// unpacked is what some clients send as JSON within a text, for an argument that is no
// text: a list, an object or null. Anything else in it may be the value itself.
func unpacked(packed string) any {
	var value any
	if boundedjson.Unmarshal([]byte(packed), &value) != nil {
		return packed
	}
	switch value.(type) {
	case nil, []any, map[string]any:
		return value
	}
	return packed
}

func (p param) readList(value any) (any, []fault) {
	items, isList := value.([]any)
	if !isList {
		return nil, []fault{{p.name, "Input should be a valid list", "list_type"}}
	}
	texts, faults := make([]string, len(items)), []fault(nil)
	for i, item := range items {
		one, what, code := readText(item)
		if code != "" {
			faults = append(faults, fault{fmt.Sprintf("%s.%d", p.name, i), what, code})
			continue
		}
		texts[i] = one.(string)
	}
	return texts, faults
}

func readText(value any) (read any, what, code string) {
	if _, isText := value.(string); !isText {
		return nil, "Input should be a valid string", "string_type"
	}
	return value, "", ""
}

// wholeText is an integer as a text may spell it: 45, +45, 1_000 or 45.0.
var wholeText = regexp.MustCompile(`^([+-]?\d+(?:_\d+)*)(?:\.0+)?$`)

// readInteger is value as an int. One that is too large for that is the largest there is:
// the reference counts on, and refuses only one with an exponent, which cannot be told here.
func readInteger(value any) (read any, what, code string) {
	switch value := value.(type) {
	case bool:
		if value {
			return 1, "", ""
		}
		return 0, "", ""
	case string:
		spelt := wholeText.FindStringSubmatch(strings.TrimSpace(value))
		if spelt == nil {
			return nil, "Input should be a valid integer, unable to parse string as an integer", "int_parsing"
		}
		whole, _ := strconv.Atoi(strings.ReplaceAll(spelt[1], "_", "")) // too large at worst
		return whole, "", ""
	case float64:
		switch {
		case value != math.Trunc(value):
			return nil, "Input should be a valid integer, got a number with a fractional part", "int_from_float"
		case value >= math.MaxInt64:
			return math.MaxInt64, "", ""
		case value <= math.MinInt64:
			return math.MinInt64, "", ""
		}
		return int(value), "", ""
	}
	return nil, "Input should be a valid integer", "int_type"
}

// readNumber is value as a float64. One that is too large for that is without end.
func readNumber(value any) (read any, what, code string) {
	switch value := value.(type) {
	case bool:
		if value {
			return 1.0, "", ""
		}
		return 0.0, "", ""
	case float64:
		return value, "", ""
	case string:
		spelt := strings.TrimSpace(value)
		plain := strings.ReplaceAll(spelt, "_", "")
		parsed, err := strconv.ParseFloat(plain, 64)
		switch {
		case err != nil && !math.IsInf(parsed, 0), strings.ContainsAny(spelt, "xX"),
			strings.HasPrefix(spelt, "_"), strings.HasSuffix(spelt, "_"), strings.Contains(spelt, "__"):
			return nil, "Input should be a valid number, unable to parse string as a number", "float_parsing"
		case math.IsNaN(parsed): // the reference takes it and fails later, when it counts with it
			return nil, "Input should be a finite number", "finite_number"
		}
		return parsed, "", ""
	}
	return nil, "Input should be a valid number", "float_type"
}

// optString is a text that may be left out, or nil.
func optString(req mcpgo.CallToolRequest, key string) *string {
	if value, there := req.GetArguments()[key].(string); there {
		return &value
	}
	return nil
}

// optInt is an integer that may be left out, or nil.
func optInt(req mcpgo.CallToolRequest, key string) *int {
	if value, there := req.GetArguments()[key].(int); there {
		return &value
	}
	return nil
}

// deref is the text, or none at all.
func deref(p *string) string {
	if p == nil {
		return ""
	}
	return *p
}
