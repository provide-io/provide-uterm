//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"encoding/json"
	"fmt"
	"io"
	"strings"

	"github.com/spf13/cobra"
)

const (
	// DefaultMCPURL is the default server URL emitted by `uterm mcp-config`.
	DefaultMCPURL = "http://127.0.0.1:8780"
	// DefaultMCPRole is the default role emitted by `uterm mcp-config`.
	DefaultMCPRole = "viewer"
)

var validMCPRoles = map[string]struct{}{
	"viewer":   {},
	"operator": {},
	"admin":    {},
}

// BuildMCPConfig returns an `mcpServers` JSON-serializable map for `uterm-mcp`.
// Port of provide.uterm.cli.mcp_config.build_mcp_config.
func BuildMCPConfig(rawURL, role string) map[string]any {
	return map[string]any{
		"mcpServers": map[string]any{
			"uterm": map[string]any{
				"command": "uterm-mcp",
				"args":    []string{"--url", strings.TrimRight(rawURL, "/"), "--role", role},
			},
		},
	}
}

func newMCPConfigCmd() *cobra.Command {
	cmd := &cobra.Command{
		Args:         cobra.NoArgs,
		Use:          "mcp-config",
		Short:        "print copy-pasteable mcpServers JSON for Claude Desktop / Cursor / Antigravity",
		Long:         "Print an mcpServers JSON snippet configured for uterm-mcp.",
		SilenceUsage: true,
		RunE: func(cmd *cobra.Command, _ []string) error {
			rawURL, _ := cmd.Flags().GetString("url")
			role, _ := cmd.Flags().GetString("role")
			if _, ok := validMCPRoles[role]; !ok {
				return fmt.Errorf("invalid --role %q: must be one of viewer, operator, admin", role)
			}
			payload := BuildMCPConfig(rawURL, role)
			blob, err := json.MarshalIndent(payload, "", "  ")
			if err != nil {
				return err
			}
			_, err = io.WriteString(cmd.OutOrStdout(), string(blob)+"\n")
			return err
		},
	}
	cmd.Flags().String("url", DefaultMCPURL,
		fmt.Sprintf("base URL of the provide-uterm server (default: %s)", DefaultMCPURL))
	cmd.Flags().String("role", DefaultMCPRole,
		fmt.Sprintf("default role for the MCP client: viewer, operator, admin (default: %s)", DefaultMCPRole))
	return cmd
}
