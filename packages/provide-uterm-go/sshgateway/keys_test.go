//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sshgateway

import (
	"bytes"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/rsa"
	"crypto/x509"
	"encoding/pem"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"golang.org/x/crypto/ssh"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gatewaypass"
)

func TestWhatIsMadeCanBeReadAndNobodyElseCanReadIt(t *testing.T) {
	directory := filepath.Join(t.TempDir(), "a", "office")
	made, err := CreateKeys(directory)
	if err != nil {
		t.Fatal(err)
	}
	for path, mode := range map[string]fs.FileMode{
		directory: 0o700, filepath.Join(directory, passKeyFile): 0o600, filepath.Join(directory, hostKeyFile): 0o600,
	} {
		if found, err := os.Stat(path); err != nil || found.Mode().Perm() != mode {
			t.Errorf("%s: %v %v", path, found, err)
		}
	}
	read, err := LoadKeys(directory)
	if err != nil || !read.Pass.Equal(made.Pass) || !read.Host.Equal(made.Host) {
		t.Fatal("other keys", err)
	}
	if public, err := gatewaypass.LoadKey(read.PublicPEM()); err != nil || !public.Equal(&made.Pass.PublicKey) {
		t.Error(err)
	}
	host, _, _, _, err := ssh.ParseAuthorizedKey([]byte(read.HostKeyLine()))
	if err != nil || ssh.FingerprintSHA256(host) != read.HostKeyFingerprint() || host.Type() != ssh.KeyAlgoED25519 {
		t.Error(read.HostKeyLine(), err)
	}
	other := newKeys(t)
	if other.Pass.Equal(made.Pass) || other.Host.Equal(made.Host) {
		t.Error("two gateways have the same keys")
	}
}

func TestNothingIsOverwritten(t *testing.T) {
	for _, there := range []string{passKeyFile, hostKeyFile} {
		for _, link := range []bool{false, true} {
			directory := t.TempDir()
			path, target := filepath.Join(directory, there), filepath.Join(directory, "target")
			var err error
			if link {
				err = os.Symlink(target, path)
			} else {
				err = os.WriteFile(path, []byte("mine"), 0o600)
			}
			if err != nil {
				t.Fatal(err)
			}
			if _, err := CreateKeys(directory); !errors.Is(err, fs.ErrExist) || !strings.Contains(err.Error(), there) {
				t.Errorf("%s: %v", there, err)
			}
			if found, _ := os.ReadDir(directory); len(found) != 1 {
				t.Errorf("%s: there is more: %v", there, found)
			}
			if content, _ := os.ReadFile(path); !link && string(content) != "mine" {
				t.Errorf("%s was written to", there)
			}
		}
	}
	file := filepath.Join(t.TempDir(), "file")
	if err := os.WriteFile(file, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := CreateKeys(filepath.Join(file, "office")); err == nil {
		t.Error("made a directory in a file")
	}
}

func TestAFileThatHoldsSomethingElseIsRefused(t *testing.T) {
	encoded := func(kind string, der []byte, _ error) []byte {
		return pem.EncodeToMemory(&pem.Block{Type: kind, Bytes: der})
	}
	small, _ := ecdsa.GenerateKey(elliptic.P384(), rand.Reader)
	p384, _ := x509.MarshalPKCS8PrivateKey(small)
	sec1, _ := x509.MarshalECPrivateKey(small)
	bits, _ := rsa.GenerateKey(rand.Reader, 2048)
	keys := newKeys(t)
	pass, _ := x509.MarshalPKCS8PrivateKey(keys.Pass)
	openSSH, _ := ssh.MarshalPrivateKey(small, "")
	locked, _ := ssh.MarshalPrivateKeyWithPassphrase(keys.Host, "", []byte("open sesame"))
	const (
		noPass = " holds no private key without a passphrase"
		notP   = " must hold a P-256 key"
		noHost = " holds no OpenSSH private key without a passphrase"
	)
	for name, tc := range map[string]struct {
		file    string
		content []byte
		said    string
	}{
		"nothing":               {passKeyFile, nil, noPass},
		"another curve":         {passKeyFile, encoded("PRIVATE KEY", p384, nil), notP},
		"another curve in SEC1": {passKeyFile, encoded("EC PRIVATE KEY", sec1, nil), notP},
		"RSA":                   {passKeyFile, encoded("RSA PRIVATE KEY", x509.MarshalPKCS1PrivateKey(bits), nil), notP},
		"damaged":               {passKeyFile, encoded("PRIVATE KEY", pass[:40], nil), noPass},
		"locked":                {passKeyFile, encoded("ENCRYPTED PRIVATE KEY", pass, nil), noPass},
		"no host key":           {hostKeyFile, []byte("x"), noHost},
		"no OpenSSH key":        {hostKeyFile, encoded("PRIVATE KEY", pass, nil), noHost},
		"a locked host key":     {hostKeyFile, pem.EncodeToMemory(locked), noHost},
		"another kind":          {hostKeyFile, pem.EncodeToMemory(openSSH), " must hold an Ed25519 key"},
		"too large":             {hostKeyFile, bytes.Repeat([]byte("x"), maxKeyFileBytes+1), " is too large for a key"},
	} {
		directory := filepath.Join(t.TempDir(), "keys")
		if _, err := CreateKeys(directory); err != nil {
			t.Fatal(err)
		}
		path := filepath.Join(directory, tc.file)
		if err := os.WriteFile(path, tc.content, 0o600); err != nil {
			t.Fatal(err)
		}
		if _, err := LoadKeys(directory); err == nil || err.Error() != path+tc.said {
			t.Errorf("%s: %v", name, err)
		}
	}
}

func TestAKeyThatOthersCanReachOrThatIsNoFileIsRefused(t *testing.T) {
	for _, name := range []string{passKeyFile, hostKeyFile} {
		for _, mode := range []fs.FileMode{0o640, 0o604, 0o620, 0o601} {
			directory := filepath.Join(t.TempDir(), "keys")
			if _, err := CreateKeys(directory); err != nil {
				t.Fatal(err)
			}
			path := filepath.Join(directory, name)
			if err := os.Chmod(path, mode); err != nil {
				t.Fatal(err)
			}
			if _, err := LoadKeys(directory); err == nil || err.Error() != path+" can be read by others: chmod 600 "+path {
				t.Errorf("%s %v: %v", name, mode, err)
			}
			if err := os.Remove(path); err != nil {
				t.Fatal(err)
			}
			if _, err := LoadKeys(directory); !errors.Is(err, fs.ErrNotExist) {
				t.Error(err)
			}
			if err := os.Mkdir(path, 0o700); err != nil {
				t.Fatal(err)
			}
			if _, err := LoadKeys(directory); err == nil || err.Error() != path+" is not a file" {
				t.Error(err)
			}
		}
	}
}
