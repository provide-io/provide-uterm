//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/spf13/cobra"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/defaults"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gatewaylogin"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sshgateway"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sshkeytext"
)

const dayS = 86_400

// account is where somebody keeps their keys, and how they are signed in there.
type account struct{ Server, CA, Token, TokenFile string }

func (a *account) flags(cmd *cobra.Command) *cobra.Command {
	f := cmd.Flags()
	f.StringVarP(&a.Server, "server", "s", fmt.Sprintf("http://%s:%d", defaults.ServerHost, defaults.ServerPort), "the server")
	f.StringVar(&a.CA, "ca", "", "the authority of its certificate, if private")
	f.StringVar(&a.Token, "token", "", "your token")
	f.StringVar(&a.TokenFile, "token-file", tokenFileDefault(), "the file of your token")
	return cmd
}

// ask is the answer of the server. One that is a refusal is an error.
func (a *account) ask(ctx context.Context, method, path string, body any) (any, error) {
	token := readTunnelToken(a.Token, a.TokenFile)
	if token == "" {
		return nil, errors.New("sign in first: give --token or --token-file")
	}
	origin, base, err := sshgateway.Target(a.Server)
	if err != nil {
		return nil, err
	}
	client, err := sshgateway.HTTPClient(a.CA)
	if err != nil {
		return nil, err
	}
	status, answer, err := sshgateway.Ask(ctx, client, method, base+"/api/ssh-keys"+path, "Bearer "+token, body)
	switch {
	case err != nil:
		return nil, fmt.Errorf("%s does not answer", origin)
	case status == http.StatusOK:
		return answer, nil
	case status == http.StatusNotFound && method != http.MethodDelete:
		return nil, errors.New("this server has no SSH gateway")
	}
	object, _ := answer.(map[string]any)
	switch detail := object["detail"].(type) {
	case nil:
	case string:
		return nil, errors.New(sshkeytext.WithoutControls(detail))
	default:
		text, _ := json.Marshal(detail) // which was JSON before
		return nil, errors.New(sshkeytext.WithoutControls(string(text)))
	}
	return nil, fmt.Errorf("the server answers %d", status)
}

// newSSHKeyCmd is `uterm ssh-key`, with `add`, `list` and `remove`.
func newSSHKeyCmd() *cobra.Command {
	cmd := &cobra.Command{Use: "ssh-key", Short: "the keys you log in with through an SSH gateway", RunE: needsAction}
	cmd.AddCommand(newSSHKeyAddCmd(), newSSHKeyListCmd(), newSSHKeyRemoveCmd())
	return cmd
}

func newSSHKeyAddCmd() *cobra.Command {
	var (
		at                  account
		name, subject, role string
		days                int
	)
	cmd := at.flags(&cobra.Command{
		Use: "add FILE", Short: "register a public key", Args: cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			if cmd.Flags().Changed("role") && !slices.Contains(gatewaylogin.Roles, role) {
				return usageErrorf("--role must be one of %s, got %q", strings.Join(gatewaylogin.Roles, ", "), role)
			}
			line, key, err := readPublicKey(args[0])
			if err != nil {
				return err
			}
			body := map[string]any{"public_key": key.Text, "name": keyName(name, line, args[0])}
			given := 0
			for _, flag := range []string{"subject", "role", "days"} {
				if cmd.Flags().Changed(flag) {
					given++
				}
			}
			switch given {
			case 0:
			case 3:
				body["subject"], body["role"], body["expires_in_s"] = subject, role, days*dayS
			default:
				return usageErrorf("a key for somebody else needs --subject, --role and --days")
			}
			answer, err := at.ask(cmd.Context(), http.MethodPost, "", body)
			if err != nil {
				return err
			}
			return showSSHKeys(cmd.OutOrStdout(), []any{answer})
		},
	})
	f := cmd.Flags()
	f.StringVar(&name, "name", "", "what to call it (default: the key's comment)")
	f.StringVar(&subject, "subject", "", "for an admin: the person or program the key is for")
	f.StringVar(&role, "role", "", "for an admin: what the key may do: viewer, operator or admin")
	f.IntVar(&days, "days", 0, "for an admin: how long the key is good")
	return cmd
}

// keyName is what a key is called: as said, else by its comment, else by its file.
func keyName(said, line, file string) string {
	if said != "" {
		return said
	}
	_, rest, _ := strings.Cut(strings.TrimSpace(line), " ")
	_, comment, _ := strings.Cut(strings.TrimSpace(rest), " ")
	if name, ok := sshkeytext.CleanName(strings.TrimSpace(comment)); ok {
		return name
	}
	base := filepath.Base(file)
	if stem := strings.TrimSuffix(base, filepath.Ext(base)); stem != "" {
		return stem
	}
	return base
}

func newSSHKeyListCmd() *cobra.Command {
	var (
		at  account
		all bool
	)
	cmd := at.flags(&cobra.Command{
		Use: "list", Short: "show your keys", Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			path := ""
			if all {
				path = "?all=true"
			}
			answer, err := at.ask(cmd.Context(), http.MethodGet, path, nil)
			if err != nil {
				return err
			}
			return showSSHKeys(cmd.OutOrStdout(), answer)
		},
	})
	cmd.Flags().BoolVar(&all, "all", false, "for an admin: those of the tenant or, without one, everybody's")
	return cmd
}

func newSSHKeyRemoveCmd() *cobra.Command {
	var at account
	return at.flags(&cobra.Command{
		Use: "remove KEY", Short: "remove a key and end its connections",
		Long: "Remove a key and end its connections. KEY is its fingerprint, SHA256:..., or the file of the public key.",
		Args: cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			fingerprint := args[0]
			if !strings.HasPrefix(fingerprint, "SHA256:") {
				_, key, err := readPublicKey(fingerprint)
				if err != nil {
					return err
				}
				fingerprint = key.Fingerprint
			}
			if _, err := at.ask(cmd.Context(), http.MethodDelete, "/"+url.PathEscape(fingerprint), nil); err != nil {
				return err
			}
			_, err := fmt.Fprintf(cmd.OutOrStdout(), "removed %s\n", fingerprint)
			return err
		},
	})
}

// readPublicKey is the line in a file, once it is known to be a public key: a private one
// never leaves this machine.
func readPublicKey(path string) (string, sshkeytext.PublicKey, error) {
	file, err := os.Open(expandUser(path))
	if err != nil {
		return "", sshkeytext.PublicKey{}, err
	}
	defer func() { _ = file.Close() }()
	content, err := io.ReadAll(io.LimitReader(file, sshkeytext.MaxLineBytes+1))
	if err != nil {
		return "", sshkeytext.PublicKey{}, err
	}
	line := strings.ToValidUTF8(string(content), string(utf8.RuneError))
	key, err := sshkeytext.Parse(line)
	if err != nil {
		return "", sshkeytext.PublicKey{}, fmt.Errorf("%s: %w", path, err)
	}
	return line, key, nil
}

// sshKeyRow is a key as the server tells it.
type sshKeyRow struct {
	Fingerprint, Name, Role string
	SubjectID               string   `json:"subject_id"`
	TenantID                *string  `json:"tenant_id"`
	ExpiresAt               *float64 `json:"expires_at"`
	Refused                 string
}

// showSSHKeys prints the keys of an answer, two lines for each.
func showSSHKeys(out io.Writer, answer any) error {
	raw, _ := json.Marshal(answer) // which was JSON before
	var keys []sshKeyRow
	if err := json.Unmarshal(raw, &keys); err != nil {
		return errors.New("the server's answer is no list of keys")
	}
	if len(keys) == 0 {
		_, err := fmt.Fprintln(out, "no keys")
		return err
	}
	for _, key := range keys {
		of, until, refused := "", "", ""
		if key.TenantID != nil {
			of = " of " + *key.TenantID
		}
		if key.ExpiresAt != nil {
			until = ", until " + time.Unix(int64(*key.ExpiresAt), 0).UTC().Format(time.DateOnly)
		}
		switch key.Refused {
		case "":
		case "idle_key":
			refused = "; NOT GOOD until its holder signs in"
		case "expired_key":
			refused = "; EXPIRED"
		default:
			refused = "; " + key.Refused
		}
		_, err := fmt.Fprintf(out, "%s\n    %s\n", sshkeytext.WithoutControls(key.Fingerprint+"  "+key.Name),
			sshkeytext.WithoutControls(key.SubjectID+of+" ("+key.Role+")"+until+refused))
		if err != nil {
			return err
		}
	}
	return nil
}
