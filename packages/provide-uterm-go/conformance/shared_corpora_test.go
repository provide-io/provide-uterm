//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package conformance

import (
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"testing"
)

const (
	worker  = "of the Cloudflare Worker, which is Python and TypeScript"
	library = "of a listener that only the Python and TypeScript libraries offer"
)

// notReplayed are the shared corpora that no test of this module reads, and why.
var notReplayed = map[string]string{
	"apidispatch": worker, "cfattach": worker, "cfconfig": worker, "cfflow": worker, "cfframes": worker,
	"cfguards": worker, "cfjwtclaims": worker, "cfjwtverify": worker, "cfkept": worker, "cfpatterns": worker,
	"cfregistry": worker, "cfresumetoken": worker, "cfshell": worker, "cfsse": worker, "cfstore": worker,
	"cfwebhookcrypto": worker, "sessionauth": worker, "sessionfetch": worker, "sessionio": worker,
	"sessionlifecycle": worker, "socketregistry": worker, "workerroutes": worker, "wssend": worker,

	"sshtransport": library, "telnetserver": library,

	"routebinding": "how the table of routes that Python and TypeScript share is bound to handlers; " +
		"the routes themselves are held by routeaccess_golden",
}

// TestEverySharedCorpusIsReplayed notices a new corpus at once: each is named by a test of
// this module, or stands above with its reason.
func TestEverySharedCorpusIsReplayed(t *testing.T) {
	const suffix = "_golden.json"
	corpora, err := filepath.Glob("../../provide-uterm-ts/testdata/*" + suffix)
	if err != nil || len(corpora) == 0 {
		t.Fatalf("no corpora: %v", err)
	}
	quoted := regexp.MustCompile("[\"`/]([a-z0-9_]+?)(_golden(\\.json)?)?[\"`]")
	named := map[string]bool{}
	err = filepath.WalkDir("..", func(path string, _ fs.DirEntry, err error) error {
		if err != nil || !strings.HasSuffix(path, "_test.go") || path == filepath.Join("..", "conformance", "shared_corpora_test.go") {
			return err
		}
		source, err := os.ReadFile(path)
		for _, match := range quoted.FindAllSubmatch(source, -1) {
			named[string(match[1])] = true
		}
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
	known := map[string]bool{}
	for _, path := range corpora {
		name := strings.TrimSuffix(filepath.Base(path), suffix)
		known[name] = true
		if reason := notReplayed[name]; named[name] == (reason != "") {
			t.Errorf("%s: named by a test %t, reason not to replay it %q", name, named[name], reason)
		}
	}
	for name := range notReplayed {
		if !known[name] {
			t.Errorf("%s: there is no such corpus", name)
		}
	}
}
