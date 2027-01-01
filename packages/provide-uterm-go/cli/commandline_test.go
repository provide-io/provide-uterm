//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"encoding/json"
	"os"
	"slices"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
	"github.com/spf13/cobra"
	"github.com/spf13/pflag"
)

// takenArgument is one thing that a command takes, as the list of the reference says it.
type takenArgument struct {
	Name     string   `json:"name"`
	Short    string   `json:"short"`
	Takes    string   `json:"takes"`
	Required bool     `json:"required"`
	Default  string   `json:"default"`
	Choices  []string `json:"choices"`
}

// commandsByPath are all commands below cmd and cmd itself, each by the words that lead to it.
func commandsByPath(cmd *cobra.Command, path string, into map[string]*cobra.Command) map[string]*cobra.Command {
	into[path] = cmd
	for _, one := range cmd.Commands() {
		commandsByPath(one, strings.TrimSpace(path+" "+one.Name()), into)
	}
	return into
}

// takenBy says what cmd takes: the words of its usage, and its options.
func takenBy(cmd *cobra.Command) []takenArgument {
	var taken []takenArgument
	for _, word := range strings.Fields(cmd.Use)[1:] {
		if word == "...]" || word == "[flags]" || word == "--" {
			continue
		}
		if name, requiredRest := strings.CutSuffix(word, "..."); requiredRest {
			taken = append(taken, takenArgument{Name: name, Takes: "rest", Required: true})
			continue
		}
		if name, isRest := strings.CutPrefix(word, "["); isRest {
			taken = append(taken, takenArgument{Name: name, Takes: "rest"})
			continue
		}
		taken = append(taken, takenArgument{Name: word, Takes: "value", Required: true})
	}
	cmd.Flags().VisitAll(func(flag *pflag.Flag) {
		one := takenArgument{Name: "--" + flag.Name, Takes: "value", Default: flag.DefValue}
		if flag.Shorthand != "" {
			one.Short = "-" + flag.Shorthand
		}
		// pflag renders the absence of repeatable values as an empty slice.
		if flag.Value.Type() == "stringArray" && flag.DefValue == "[]" {
			one.Default = ""
		}
		if flag.Value.Type() == "bool" {
			one.Takes, one.Default = "nothing", ""
		}
		one.Required = flag.Annotations[cobra.BashCompOneRequiredFlag] != nil
		taken = append(taken, one)
	})
	return taken
}

// TestCommandsTakeWhatTheReferenceTakes holds the parser to
// commandline_golden.json, the list of what each command of the reference takes.
func TestCommandsTakeWhatTheReferenceTakes(t *testing.T) {
	raw, err := os.ReadFile(sharedcorpus.Path(t, "commandline_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var list struct {
		Commands []struct {
			Command   string          `json:"command"`
			Arguments []takenArgument `json:"arguments"`
		} `json:"commands"`
		Differences []struct {
			Ports   []string `json:"ports"`
			Command string   `json:"command"`
			Name    string   `json:"name"`
			Why     string   `json:"why"`
		} `json:"differences"`
	}
	if err := json.Unmarshal(raw, &list); err != nil {
		t.Fatal(err)
	}
	if len(list.Commands) != 22 {
		t.Fatalf("the list has %d commands", len(list.Commands))
	}
	root := NewRootCmd()
	root.InitDefaultHelpCmd()
	root.InitDefaultVersionFlag()
	ours := commandsByPath(root, "", map[string]*cobra.Command{})
	added := map[string][]string{}
	for _, one := range list.Differences {
		if !slices.Contains(one.Ports, "go") {
			continue
		}
		if one.Name != "" {
			added[one.Command] = append(added[one.Command], one.Name)
			continue
		}
		if ours[one.Command] == nil {
			t.Errorf("there is no %q, which the list says there is besides", one.Command)
		}
		delete(ours, one.Command)
	}
	for _, reference := range list.Commands {
		cmd := ours[reference.Command]
		if cmd == nil {
			t.Errorf("there is no command %q", reference.Command)
			continue
		}
		delete(ours, reference.Command)
		taken := takenBy(cmd)
		for _, name := range added[reference.Command] {
			at := slices.IndexFunc(taken, func(one takenArgument) bool { return one.Name == name })
			if at < 0 {
				t.Errorf("%q has no %s, which the list says it has besides", reference.Command, name)
				continue
			}
			taken = slices.Delete(taken, at, at+1)
		}
		for _, wanted := range reference.Arguments {
			at := slices.IndexFunc(taken, func(one takenArgument) bool { return one.Name == wanted.Name })
			if at < 0 {
				t.Errorf("%q does not take %s", reference.Command, wanted.Name)
				continue
			}
			got := taken[at]
			taken = slices.Delete(taken, at, at+1)
			compareTaken(t, cmd, wanted, got)
		}
		for _, one := range taken {
			t.Errorf("%q takes %s, which the reference does not", reference.Command, one.Name)
		}
	}
	for name := range ours {
		t.Errorf("there is a command %q, which the reference does not have", name)
	}
}

// compareTaken compares all but the name. A number always has a default here, so none is 0;
// and the default file of the token is in the home of whoever asks, so the list has none.
func compareTaken(t *testing.T, cmd *cobra.Command, wanted, got takenArgument) {
	t.Helper()
	if wanted.Default == "" && (got.Default == "0" || got.Name == "--token-file") {
		got.Default = ""
	}
	if got.Short != wanted.Short || got.Takes != wanted.Takes || got.Required != wanted.Required || got.Default != wanted.Default {
		t.Errorf("%s: got %+v, the reference has %+v", cmd.CommandPath(), got, wanted)
	}
	// cobra knows no choices: the help names them.
	for _, choice := range wanted.Choices {
		if flag := cmd.Flags().Lookup(strings.TrimPrefix(wanted.Name, "--")); !strings.Contains(flag.Usage, choice) {
			t.Errorf("%s: the help of %s does not name %q", cmd.CommandPath(), wanted.Name, choice)
		}
	}
}
