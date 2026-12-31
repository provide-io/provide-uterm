//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os/exec"
	"runtime"
	"strings"
	"time"
	"unicode"

	"github.com/spf13/cobra"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
)

// DefaultOpenURL is the default loopback server URL for `uterm open`.
const DefaultOpenURL = "http://127.0.0.1:8780"

// openBrowserFunc launches a URL in the user's browser; swappable in tests.
var openBrowserFunc = openSystemBrowser

func openSystemBrowser(rawURL string) error {
	var cmd *exec.Cmd
	switch runtime.GOOS {
	case "darwin":
		cmd = exec.Command("open", rawURL)
	case "windows":
		cmd = exec.Command("rundll32", "url.dll,FileProtocolHandler", rawURL)
	default:
		cmd = exec.Command("xdg-open", rawURL)
	}
	return cmd.Start()
}

// requestLoginTicket POSTs /auth/ticket on a loopback server and returns the
// full one-time login URL. Port of provide.uterm.cli.open_browser._request_login_ticket.
func requestLoginTicket(baseURL, token string, client *http.Client) (string, error) {
	parsed, err := url.Parse(baseURL)
	if err != nil || (parsed.Scheme != "http" && parsed.Scheme != "https") || !server.IsLoopbackPeer(parsed.Hostname()) ||
		parsed.User != nil || strings.ContainsAny(baseURL, "?#\\") || strings.IndexFunc(baseURL, unicode.IsSpace) >= 0 {
		return "", errors.New("uterm open only supports loopback server URLs")
	}
	root := strings.TrimRight(baseURL, "/")
	req, err := http.NewRequest(http.MethodPost, root+"/auth/ticket", http.NoBody)
	if err != nil {
		return "", err
	}
	req.Header.Set("Authorization", "Bearer "+token)
	req.Header.Set("User-Agent", "uterm-open/1.0")

	if client == nil {
		client = &http.Client{Timeout: 5 * time.Second}
	}
	local := *client
	local.CheckRedirect = func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }
	resp, err := local.Do(req)
	if err != nil {
		return "", fmt.Errorf("cannot reach server at %s: %w", baseURL, err)
	}
	defer func() { _ = resp.Body.Close() }()

	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return "", fmt.Errorf("ticket request failed (HTTP %d)", resp.StatusCode)
	}

	body, err := io.ReadAll(io.LimitReader(resp.Body, 4097))
	if err != nil || len(body) > 4096 {
		return "", errors.New("invalid ticket response")
	}
	var payload struct {
		URL string `json:"url"`
	}
	if err := json.Unmarshal(body, &payload); err != nil {
		return "", fmt.Errorf("invalid server response: %w", err)
	}
	relURL := payload.URL
	if !strings.HasPrefix(relURL, "/") || strings.HasPrefix(relURL, "//") || strings.Contains(relURL, "\\") || strings.IndexFunc(relURL, unicode.IsControl) >= 0 {
		return "", errors.New("server response missing ticket url")
	}
	return root + relURL, nil
}

func newOpenCmd() *cobra.Command {
	cmd := &cobra.Command{
		Args:         cobra.NoArgs,
		Use:          "open",
		Short:        "open the local /app/ UI in your browser using a one-time loopback ticket",
		Long:         "Mint a one-time loopback login ticket and open /app/ in the default browser.",
		SilenceUsage: true,
		RunE: func(cmd *cobra.Command, _ []string) error {
			rawURL, _ := cmd.Flags().GetString("url")
			tokenFlag, _ := cmd.Flags().GetString("token")
			noBrowser, _ := cmd.Flags().GetBool("no-browser")

			token := strings.TrimSpace(tokenFlag)
			if token == "" {
				if devTok, ok := serverauth.ReadDevToken(""); ok {
					token = devTok
				}
			}
			if token == "" {
				return errors.New("no dev token found; start `uterm server` or pass --token")
			}

			loginURL, err := requestLoginTicket(rawURL, token, nil)
			if err != nil {
				return err
			}
			if _, err := io.WriteString(cmd.OutOrStdout(), loginURL+"\n"); err != nil {
				return err
			}
			if !noBrowser {
				_ = openBrowserFunc(loginURL)
			}
			return nil
		},
	}
	cmd.Flags().String("url", DefaultOpenURL,
		fmt.Sprintf("loopback base URL of the running uterm server (default: %s)", DefaultOpenURL))
	cmd.Flags().String("token", "", "bearer token (defaults to reading the local dev token file)")
	cmd.Flags().Bool("no-browser", false, "print the one-time login URL without launching a browser")
	return cmd
}
