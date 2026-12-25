//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"encoding/json"
	"html"
	"net/http"
	"os"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// terminalAssets is where the terminal page finds the frontend's files.
const terminalAssets = "/static"

// filesOnly is a directory whose files can be opened and whose directories
// cannot, so nothing below it is ever listed.
type filesOnly struct{ http.Dir }

func (d filesOnly) Open(name string) (http.File, error) {
	file, err := d.Dir.Open(name)
	if err != nil {
		return nil, err
	}
	if info, err := file.Stat(); err != nil || info.IsDir() {
		_ = file.Close()
		return nil, os.ErrNotExist
	}
	return file, nil
}

// TerminalPage serves a bare terminal called title on the socket at wsPath: one
// page at / and the built frontend it loads below /static, for a host that has
// a socket and no server around it. It reports false when frontendDir does not
// hold a build of the terminal. Port of ui.py::terminal_page_html.
func TerminalPage(frontendDir, title, wsPath string) (http.Handler, bool) {
	build := newUIManifests(frontendDir).readVanilla()
	entry, _ := build["src/terminal.ts"].(map[string]any)
	script, ok := entry["file"].(string)
	if !ok {
		return nil, false
	}
	// The page of the build that has the same styles.
	styled, _ := build["terminal.html"].(map[string]any)
	// Marshalling strings never errors, and it writes "<" as \u003c, so the text
	// cannot end the element it is in.
	config, _ := json.Marshal(map[string]string{"wsUrl": wsPath, "title": title})
	page := "<!DOCTYPE html><html lang='en'><head><meta charset='UTF-8'>" +
		"<meta name='viewport' content='width=device-width, initial-scale=1.0, maximum-scale=1.0'>" +
		"<title>" + html.EscapeString(title) + "</title>" +
		styleTags(styled, terminalAssets) + cdnTags(cdnFromUI(serverconfig.DefaultServerConfig().UI)) +
		"<script type='module' src='" + terminalAssets + "/" + html.EscapeString(script) + "'></script>" +
		"</head><body><div id='app'></div><script type='module'>" +
		"await customElements.whenDefined('uterm-terminal');" +
		"const terminal = document.createElement('uterm-terminal');" +
		"terminal.config = " + string(config) + ";" +
		"document.getElementById('app').appendChild(terminal);" +
		"window.demoTerminal = terminal;" +
		"terminal.connect();" +
		"</script></body></html>"

	mux := http.NewServeMux()
	mux.HandleFunc("GET /{$}", func(w http.ResponseWriter, _ *http.Request) { writePage(w, page) })
	files := http.FileServer(filesOnly{http.Dir(frontendDir)})
	mux.Handle("GET "+terminalAssets+"/", http.StripPrefix(terminalAssets+"/", files))
	return mux, true
}
