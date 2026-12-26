//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package sshgateway lets people log in to a server with ssh: a program of its own that
// holds no list of keys and no sessions, and asks the server about each visitor with a
// pass made for that one question. Port of provide.uterm.gateway's key_files,
// server_client, ssh_server and ssh_visit; docs/ard-ssh-gateway-login.md is the spec.
package sshgateway

import (
	"crypto/ecdsa"
	"crypto/ed25519"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/x509"
	"encoding/pem"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"runtime"
	"strings"

	"golang.org/x/crypto/ssh"
)

const (
	passKeyFile = "gateway_key.pem"
	hostKeyFile = "ssh_host_ed25519_key"

	maxKeyFileBytes = 64 * 1024
	openSSHBlock    = "OPENSSH PRIVATE KEY"
)

// Keys are a gateway's two: Pass signs its passes, and Host tells an SSH client that it
// is at the right gateway. Both are made once, by `uterm gateway init`: a host key that
// changes with every start teaches people to ignore the warning about it.
type Keys struct {
	Pass *ecdsa.PrivateKey
	Host ed25519.PrivateKey
}

// PublicPEM is what the server's configuration holds of Pass.
func (k *Keys) PublicPEM() string {
	der, _ := x509.MarshalPKIXPublicKey(&k.Pass.PublicKey) // which no P-256 key fails at
	return string(pem.EncodeToMemory(&pem.Block{Type: "PUBLIC KEY", Bytes: der}))
}

func (k *Keys) hostSigner() ssh.Signer {
	signer, _ := ssh.NewSignerFromKey(k.Host) // which no Ed25519 key fails at
	return signer
}

// HostKeyLine is what a known_hosts holds of Host, after the name of the gateway.
func (k *Keys) HostKeyLine() string {
	return strings.TrimSpace(string(ssh.MarshalAuthorizedKey(k.hostSigner().PublicKey())))
}

// HostKeyFingerprint is the fingerprint of Host, as ssh shows it.
func (k *Keys) HostKeyFingerprint() string { return ssh.FingerprintSHA256(k.hostSigner().PublicKey()) }

// CreateKeys makes both keys in directory. A file that is there already stays as it is,
// and the error is an fs.ErrExist.
func CreateKeys(directory string) (*Keys, error) {
	if err := os.MkdirAll(directory, 0o700); err != nil {
		return nil, err
	}
	pass, _ := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	_, host, _ := ed25519.GenerateKey(rand.Reader)
	der, _ := x509.MarshalPKCS8PrivateKey(pass)
	hostBlock, _ := ssh.MarshalPrivateKey(host, "")
	first := filepath.Join(directory, passKeyFile)
	if err := writeNew(first, &pem.Block{Type: "PRIVATE KEY", Bytes: der}); err != nil {
		return nil, err
	}
	if err := writeNew(filepath.Join(directory, hostKeyFile), hostBlock); err != nil {
		// Half a gateway would stand in the way of the next attempt.
		_ = os.Remove(first)
		return nil, err
	}
	return &Keys{Pass: pass, Host: host}, nil
}

// writeNew writes to neither a file nor a link that is there already.
func writeNew(path string, block *pem.Block) error {
	file, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
	if err != nil {
		return err
	}
	_, err = file.Write(pem.EncodeToMemory(block))
	if closing := file.Close(); err == nil {
		err = closing
	}
	return err
}

// LoadKeys reads both keys. One that is no such key, or that others can read, is an error.
func LoadKeys(directory string) (*Keys, error) {
	passFile, hostFile := filepath.Join(directory, passKeyFile), filepath.Join(directory, hostKeyFile)
	passPEM, err := readPrivate(passFile)
	if err != nil {
		return nil, err
	}
	hostPEM, err := readPrivate(hostFile)
	if err != nil {
		return nil, err
	}
	parsed := parsePEM(passPEM)
	if parsed == nil {
		return nil, fmt.Errorf("%s holds no private key without a passphrase", passFile)
	}
	pass, ok := parsed.(*ecdsa.PrivateKey)
	if !ok || pass.Curve != elliptic.P256() {
		return nil, fmt.Errorf("%s must hold a P-256 key", passFile)
	}
	parsed = parseOpenSSH(hostPEM)
	if parsed == nil {
		return nil, fmt.Errorf("%s holds no OpenSSH private key without a passphrase", hostFile)
	}
	host, ok := parsed.(*ed25519.PrivateKey)
	if !ok {
		return nil, fmt.Errorf("%s must hold an Ed25519 key", hostFile)
	}
	return &Keys{Pass: pass, Host: *host}, nil
}

// parsePEM is the private key in content, or nil.
func parsePEM(content []byte) (key any) {
	block, _ := pem.Decode(content)
	if block == nil {
		return nil
	}
	var err error
	switch block.Type {
	case "PRIVATE KEY":
		key, err = x509.ParsePKCS8PrivateKey(block.Bytes)
	case "EC PRIVATE KEY":
		key, err = x509.ParseECPrivateKey(block.Bytes)
	case "RSA PRIVATE KEY":
		key, err = x509.ParsePKCS1PrivateKey(block.Bytes)
	}
	if err != nil {
		return nil
	}
	return key
}

// parseOpenSSH is the private key in content if that is OpenSSH's own form, or nil.
func parseOpenSSH(content []byte) any {
	if block, _ := pem.Decode(content); block == nil || block.Type != openSSHBlock {
		return nil
	}
	key, err := ssh.ParseRawPrivateKey(content)
	if err != nil {
		return nil
	}
	return key
}

func readPrivate(path string) ([]byte, error) {
	file, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer func() { _ = file.Close() }()
	// Asked of the open file, so that it is the one that is read.
	found, err := file.Stat()
	switch {
	case err != nil:
		return nil, err
	case !found.Mode().IsRegular():
		return nil, fmt.Errorf("%s is not a file", path)
	case runtime.GOOS != "windows" && found.Mode().Perm()&0o077 != 0:
		return nil, fmt.Errorf("%s can be read by others: chmod 600 %s", path, path)
	case found.Size() > maxKeyFileBytes:
		return nil, fmt.Errorf("%s is too large for a key", path)
	}
	return io.ReadAll(file)
}
