//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package connectors

import (
	"context"
	"errors"
	"fmt"

	"golang.org/x/crypto/ssh"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/defaults"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/emulator"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/termsession"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/transports"
)

// sshConfigKeys mirrors SshSessionConnector._VALID_CONFIG_KEYS.
var sshConfigKeys = keySet(
	"host", "port", "username", "password", "encoding",
	"client_keys", "client_key", "client_key_data", "client_key_path",
	"known_hosts", "insecure_no_host_check", "input_mode",
	"hub_overlay", "block_private_connector_targets",
)

// sshClientKeys ports _load_client_keys: every key setting is the key itself.
// A path would be opened with the server's own permissions on behalf of whoever
// wrote the session config, so one is refused under any name.
func sshClientKeys(config map[string]any) ([]ssh.Signer, error) {
	if config["client_key_path"] != nil { // pragma: allowlist secret
		return nil, errors.New("ssh connector_config.client_key_path is not supported")
	}
	var signers []ssh.Signer
	for _, name := range []string{"client_keys", "client_key", "client_key_data"} {
		values, isList := config[name].([]any)
		if !isList || name != "client_keys" {
			values = []any{config[name]}
		}
		for _, value := range values {
			var material []byte
			switch v := value.(type) {
			case nil:
				continue
			case string:
				material = []byte(v)
			case []byte:
				material = v
			}
			signer, err := ssh.ParsePrivateKey(material)
			if err != nil {
				return nil, fmt.Errorf("ssh connector_config.%s must be private key material", name)
			}
			signers = append(signers, signer)
		}
	}
	return signers, nil
}

// sshOptions reads the login a connector_config describes. Host-key policy
// mirrors the Python connector: known_hosts is required, and always checked
// when given, unless insecure_no_host_check is the boolean true.
func sshOptions(sessionID string, config map[string]any) (transports.SSHOptions, error) {
	none := transports.SSHOptions{}
	if err := validateKeys(config, "ssh", sshConfigKeys); err != nil {
		return none, err
	}
	signers, err := sshClientKeys(config)
	if err != nil {
		return none, err
	}
	opts := transports.SSHOptions{
		User:     configStr(config, "username", "guest"),
		Password: configStr(config, "password", ""),
		Signers:  signers,
	}
	if knownHosts := configStr(config, "known_hosts", ""); knownHosts != "" {
		opts.KnownHostsFiles = []string{knownHosts}
		return opts, nil
	}
	if !configBool(config, "insecure_no_host_check", false) {
		return none, fmt.Errorf(
			"ssh_connector requires known_hosts for session %s connecting to %s; "+
				"set connector_config.known_hosts to a known_hosts file path, "+
				"or set insecure_no_host_check=true to disable host key verification",
			screen.PyStrRepr(sessionID), configStr(config, "host", defaults.TelnetHost),
		)
	}
	opts.InsecureSkipHostKeyVerify = true
	return opts, nil
}

func sshEncoding(config map[string]any) (termsession.Options, error) {
	value, present := config["encoding"]
	if !present || value == "utf-8" {
		return termsession.Options{SendEncoding: termsession.EncodingUTF8, ReceiveEncoding: emulator.UTF8}, nil
	}
	if value == "cp437" {
		return termsession.Options{SendEncoding: termsession.EncodingCP437, ReceiveEncoding: emulator.CP437}, nil
	}
	return termsession.Options{}, errors.New("ssh connector_config.encoding must be 'utf-8' or 'cp437'")
}

// newSSH builds an SSH connector over the SSH transport.
func newSSH(sessionID, displayName string, config map[string]any) (*transportConnector, error) {
	opts, err := sshEncoding(config)
	if err != nil {
		return nil, err
	}
	sshOpts, err := sshOptions(sessionID, config)
	if err != nil {
		return nil, err
	}
	host := configStr(config, "host", defaults.TelnetHost)
	port, err := configPort(config, defaults.SSHRemotePort)
	if err != nil {
		return nil, err
	}
	inputMode := configStr(config, "input_mode", "open")

	build := func() *termsession.TransportSession {
		tr := transports.NewSSHTransport()
		connect := func(ctx context.Context) error {
			return tr.Connect(ctx, host, port, transports.ConnectOptions{SSH: sshOpts})
		}
		return termsession.New(tr, connect, opts)
	}
	upstream := []string{"host: " + host, fmt.Sprintf("port: %d", port), "user: " + sshOpts.User}
	return newTransportConnector(sessionID, displayName, "ssh", upstream, inputMode, build), nil
}
