//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
)

func inUI(settings document) document     { return document{"ui": settings} }
func inTunnel(settings document) document { return document{"tunnel": settings} }
func inStore(settings document) document  { return document{"control_plane": settings} }

// headerProof is of a response header that a setting gives.
func headerProof(setting, name, usual string) func(*testing.T) proof {
	return just(proof{
		given: inSecurity(document{setting: usual}), set: inSecurity(document{setting: "changed"}),
		ask: header(name), answers: [2]any{usual, "changed"},
	})
}

// pageProof is of something that the pages say.
func pageProof(set document, text string) func(*testing.T) proof {
	return just(proof{set: set, ask: pageSays(text), answers: [2]any{false, true}})
}

// share makes a tunnel, and returns what the answer says and the cookie that its
// link gives.
func share(s *provenServer) (made document, cookie *http.Cookie) {
	s.Helper()
	made = s.do(ask{path: "/api/tunnels", body: document{"tunnel_type": "terminal"}}).object
	link, _ := made["share_url"].(string)
	given := s.do(ask{path: strings.TrimPrefix(link, s.cfg.Server.PublicBaseURL), anonymous: true})
	for _, cookie := range (&http.Response{Header: given.header}).Cookies() {
		if strings.HasPrefix(cookie.Name, "uterm_tunnel_") {
			return made, cookie
		}
	}
	s.Fatalf("no share: %v, %+v", made, given)
	return nil, nil
}

func inDir(t *testing.T, name string) string {
	t.Helper()
	return filepath.Join(t.TempDir(), name)
}

func isThere(path string) func(*provenServer) any {
	return func(s *provenServer) any {
		return s.soon(func() bool { _, err := os.Stat(path); return err == nil })
	}
}

// audited asks whether the refusal of a caller is written to file.
func audited(file string) func(*provenServer) any {
	return func(s *provenServer) any {
		s.do(ask{path: sessionsPath, claims: document{}, body: document{"session_id": "one"}})
		return isThere(file)(s)
	}
}

// reaped is a proof of how the control plane is swept.
func reaped(given, set document, wanted func(retentionS int) bool, answers [2]any) func(*testing.T) proof {
	return func(*testing.T) proof {
		swept := make(chan int, 100)
		return proof{
			given: inStore(given), set: inStore(set), answers: answers,
			seam: func(deps *server.Deps) {
				deps.Reap = func(_ context.Context, _ float64, retentionS int) (int, error) {
					swept <- retentionS
					return 0, nil
				}
			},
			ask: func(*provenServer) any {
				select {
				case retentionS := <-swept:
					return wanted(retentionS)
				case <-time.After(1500 * time.Millisecond):
					return false
				}
			},
		}
	}
}

var serverProofs = map[string]func(*testing.T) proof{
	"environment": just(proof{
		given: over(exposed, inAuth(document{
			"identity_provider": "webhook", "webhook_idp_url": "https://idp.example.test/resolve",
			"webhook_idp_require_signed_response": false,
		})), set: document{"environment": "dev"},
		ask: running, answers: [2]any{notStarted, "running"},
	}),

	"server.host": just(proof{
		set: exposed, answers: [2]any{false, true},
		ask: func(s *provenServer) any { return strings.HasPrefix(s.srv.Addr(), "0.0.0.0:") },
	}),
	"server.port": just(proof{
		set: inServer(document{"port": 1}), answers: [2]any{false, true},
		ask: func(s *provenServer) any { return strings.HasSuffix(s.srv.Addr(), ":1") },
	}),
	"server.public_base_url": just(proof{
		set: inServer(document{"public_base_url": "https://uterm.example.test"}), answers: [2]any{false, true},
		ask: func(s *provenServer) any {
			made, _ := share(s)
			return strings.HasPrefix(made["control_url"].(string), "https://uterm.example.test/")
		},
	}),
	"server.title": pageProof(inServer(document{"title": "The Bridge"}), "The Bridge"),
	"server.allowed_origins": just(proof{
		set: inServer(document{"allowed_origins": []any{"https://a.example.test"}}), answers: [2]any{403, 101},
		ask: func(s *provenServer) any {
			s.worker("w1")
			_, status := s.dial("/ws/browser/w1/term", ask{header: map[string]string{"Origin": "https://a.example.test"}}.headers())
			return status
		},
	}),
	"server.max_sessions": just(proof{
		given: oneSession("auto_start", false), set: inServer(document{"max_sessions": 1}), answers: [2]any{true, false},
		ask: func(s *provenServer) any {
			s.do(ask{path: sessionsPath, body: document{"session_id": "two", "auto_start": false}})
			_, made := s.registry.GetDefinition(context.Background(), "two")
			return made
		},
	}),

	"control_plane.backend": func(t *testing.T) proof {
		file := inDir(t, "plane.db")
		return proof{
			given: inStore(document{"database_url": "sqlite:///" + file}), set: inStore(document{"backend": "sqlite"}),
			ask: isThere(file), answers: [2]any{false, true},
		}
	},
	"control_plane.database_url": func(t *testing.T) proof {
		file := inDir(t, "plane.db")
		return proof{
			given: inStore(document{"backend": "sqlite", "database_url": "sqlite:///" + inDir(t, "another.db")}),
			set:   inStore(document{"database_url": "sqlite:///" + file}),
			ask:   isThere(file), answers: [2]any{false, true},
		}
	},
	"control_plane.reap_interval_s": reaped(nil, document{"reap_interval_s": 1},
		func(int) bool { return true }, [2]any{false, true}),
	"control_plane.reap_retention_s": reaped(document{"reap_interval_s": 1}, document{"reap_retention_s": 77},
		func(retentionS int) bool { return retentionS == 77 }, [2]any{false, true}),

	"ui.app_path": just(proof{
		set: inUI(document{"app_path": "/desk"}), ask: status(ask{path: "/desk/"}), answers: [2]any{404, 200},
	}),
	"ui.assets_path":            pageProof(inUI(document{"assets_path": "/parts"}), `"assets_path":"/parts"`),
	"ui.xterm_cdn":              pageProof(inUI(document{"xterm_cdn": "https://x.example.test"}), "https://x.example.test"),
	"ui.fitaddon_cdn":           pageProof(inUI(document{"fitaddon_cdn": "https://x.example.test"}), "https://x.example.test"),
	"ui.fonts_cdn":              pageProof(inUI(document{"fonts_cdn": "https://x.example.test"}), "https://x.example.test"),
	"ui.xterm_cdn_integrity":    pageProof(inUI(document{"xterm_cdn_integrity": "sha384-one"}), "sha384-one"),
	"ui.fitaddon_cdn_integrity": pageProof(inUI(document{"fitaddon_cdn_integrity": "sha384-one"}), "sha384-one"),

	"profiles.directory": func(t *testing.T) proof {
		dir := inDir(t, "kept")
		return proof{
			set: document{"profiles": document{"directory": dir}}, answers: [2]any{false, true},
			ask: func(s *provenServer) any {
				s.do(ask{path: "/api/profiles", body: document{"name": "one", "connector_type": "shell"}})
				kept, _ := os.ReadDir(dir)
				return len(kept) > 0
			},
		}
	},

	"security.mode": just(proof{
		set: inSecurity(document{"mode": "dev"}), ask: header("X-Frame-Options"), answers: [2]any{"DENY", ""},
	}),
	"security.dev_mode_acknowledged": just(proof{
		given: over(exposed, inSecurity(document{"mode": "dev"})), set: inSecurity(document{"dev_mode_acknowledged": true}),
		ask: running, answers: [2]any{notStarted, "running"},
	}),
	"security.csp":                    headerProof("csp", "Content-Security-Policy", "default-src 'self'"),
	"security.hsts":                   headerProof("hsts", "Strict-Transport-Security", "max-age=1"),
	"security.x_frame_options":        headerProof("x_frame_options", "X-Frame-Options", "DENY"),
	"security.x_content_type_options": headerProof("x_content_type_options", "X-Content-Type-Options", "nosniff"),
	"security.referrer_policy":        headerProof("referrer_policy", "Referrer-Policy", "no-referrer"),
	"security.permissions_policy":     headerProof("permissions_policy", "Permissions-Policy", "camera=()"),
	"security.block_private_connector_targets": just(proof{
		set: inSecurity(document{"block_private_connector_targets": true}), answers: [2]any{true, false},
		ask: func(s *provenServer) any {
			s.do(ask{path: sessionsPath, body: document{"session_id": "one", "connector_type": "telnet",
				"connector_config": document{"host": "10.0.0.1", "port": 23}, "auto_start": false}})
			_, made := s.registry.GetDefinition(context.Background(), "one")
			return made
		},
	}),
	"security.ushell_block_private_addresses": func(t *testing.T) proof {
		inside := newEndpoint(t, says{reply: document{"said": "from inside"}})
		return proof{
			set: inSecurity(document{"ushell_block_private_addresses": true}), answers: [2]any{true, false},
			ask: func(s *provenServer) any {
				page := s.startUshell("one")
				// The initial prompt can arrive after hello. Wait for the command's
				// result so neither a late greeting nor silence counts as a refusal.
				want := "from inside"
				if s.cfg.Security.UshellBlockPrivateAddresses {
					want = "security.ushell_block_private_addresses"
				}
				if !page.types("fetch "+inside.URL+"\r", want) {
					s.Fatalf("missing fetch result %q", want)
				}
				return strings.Contains(page.text(), "from inside")
			},
		}
	},
	"security.default_session_visibility": just(proof{
		set: inSecurity(document{"default_session_visibility": "private"}), answers: [2]any{200, 403},
		ask: func(s *provenServer) any {
			s.do(ask{path: sessionsPath, body: document{"session_id": "one", "auto_start": false}})
			return s.do(ask{path: sessionsPath + "/one", claims: document{"sub": "bob"}}).status
		},
	}),

	"tunnel.token_ttl_s": just(proof{
		set: inTunnel(document{"token_ttl_s": 90}), answers: [2]any{false, true},
		ask: func(s *provenServer) any {
			made, _ := share(s)
			left := made["expires_at"].(float64) - float64(time.Now().Unix())
			return left > 60 && left < 120
		},
	}),
	"tunnel.cookie_secure": just(proof{
		set: inTunnel(document{"cookie_secure": false}), answers: [2]any{true, false},
		ask: func(s *provenServer) any { _, cookie := share(s); return cookie.Secure },
	}),
	"tunnel.cookie_samesite": just(proof{
		set: inTunnel(document{"cookie_samesite": "strict"}), answers: [2]any{http.SameSiteLaxMode, http.SameSiteStrictMode},
		ask: func(s *provenServer) any { _, cookie := share(s); return cookie.SameSite },
	}),
	"tunnel.ip_binding": just(proof{
		set: inTunnel(document{"ip_binding": true}), answers: [2]any{200, 401},
		ask: func(s *provenServer) any {
			made, cookie := share(s)
			return s.from("10.9.9.9", sessionsPath+"/"+made["tunnel_id"].(string), cookie)
		},
	}),

	"audit.chain_enabled": func(t *testing.T) proof {
		file := inDir(t, "audit.jsonl")
		return proof{
			given: document{"audit": document{"chain_file": file}}, set: document{"audit": document{"chain_enabled": true}},
			ask: audited(file), answers: [2]any{false, true},
		}
	},
	"audit.chain_file": func(t *testing.T) proof {
		file := inDir(t, "audit.jsonl")
		return proof{
			given: document{"audit": document{"chain_enabled": true, "chain_file": inDir(t, "another.jsonl")}},
			set:   document{"audit": document{"chain_file": file}},
			ask:   audited(file), answers: [2]any{false, true},
		}
	},
	"fanout_allow_unknown_members": just(proof{
		set: document{"fanout_allow_unknown_members": true}, answers: [2]any{400, 200},
		ask: status(ask{path: "/api/fanout/groups", body: document{"name": "all", "worker_ids": []any{"nobody"}}}),
	}),

	"rest_acquire_rate_limit_per_sec": just(limitProof("rest_acquire_rate_limit_per_sec", "acquire")),
	"rest_send_rate_limit_per_sec":    just(limitProof("rest_send_rate_limit_per_sec", "send")),
	"browser_rate_limit_per_sec": just(proof{
		set: document{"browser_rate_limit_per_sec": 1}, answers: [2]any{false, true},
		ask: func(s *provenServer) any {
			s.worker("w1")
			conn, _ := s.dial("/ws/browser/w1/term", ask{}.headers())
			for range 5 {
				frame, _ := controlchannel.EncodeControlFrame(document{"type": "input", "data": "x"})
				if err := conn.Write(context.Background(), websocket.MessageText, []byte(frame)); err != nil {
					s.Fatal(err)
				}
			}
			return s.soon(func() bool { return s.srv.Metrics().Snapshot()["ws_browser_rate_limited_total"] > 0 })
		},
	}),
	"max_workers": just(proof{
		set: document{"max_workers": 1}, answers: [2]any{2, 1},
		ask: func(s *provenServer) any {
			s.worker("w1")
			s.dial("/ws/worker/w2/term", http.Header{"Authorization": {"Bearer " + proofKey}})
			s.soon(func() bool { return s.hub.Registry.Len() == 2 })
			return s.hub.Registry.Len()
		},
	}),
	"max_connections_per_principal": just(proof{
		set: document{"max_connections_per_principal": 1}, answers: [2]any{2, 1},
		ask: func(s *provenServer) any {
			s.worker("w1")
			count := func() int { return s.hub.BrowserCountTotal(context.Background()) }
			s.dial("/ws/browser/w1/term", ask{}.headers())
			s.eventually(func() bool { return count() == 1 })
			s.dial("/ws/browser/w1/term", ask{}.headers())
			s.soon(func() bool { return count() == 2 })
			return count()
		},
	}),
	"worker_frame_on_invalid": just(proof{
		set: document{"worker_frame_on_invalid": "reject"}, answers: [2]any{false, true},
		ask: func(s *provenServer) any {
			frame, _ := controlchannel.EncodeControlFrame(document{"type": "snapshot", "cursor": 5})
			conn := s.worker("w1")
			if err := conn.Write(context.Background(), websocket.MessageText, []byte(frame)); err != nil {
				s.Fatal(err)
			}
			ctx, cancel := context.WithTimeout(context.Background(), s.window)
			defer cancel()
			for {
				if _, _, err := conn.Read(ctx); err != nil {
					return websocket.CloseStatus(err) == websocket.StatusUnsupportedData
				}
			}
		},
	}),
}

// limitProof is of how often something may be done with a lease.
func limitProof(setting, verb string) proof {
	return proof{
		given: over(theOne(document{"input_mode": "hijack"}), document{setting: 1000}), set: document{setting: 1}, answers: [2]any{false, true},
		ask: func(s *provenServer) any {
			s.worker("one")
			_, _ = s.hub.SetWorkerHelloMode(context.Background(), "one", "hijack")
			lease := s.do(ask{path: "/worker/one/hijack/acquire", body: document{"owner": "alice"}})
			again := ask{path: "/worker/one/hijack/acquire", body: document{"owner": "alice"}}
			if verb == "send" {
				id, _ := lease.object["hijack_id"].(string)
				again = ask{path: "/worker/one/hijack/" + id + "/send", body: document{"keys": "x"}}
				if first := s.do(again); first.status != http.StatusOK {
					s.Fatalf("%+v", first)
				}
			}
			return s.do(again).status == http.StatusTooManyRequests
		},
	}
}
