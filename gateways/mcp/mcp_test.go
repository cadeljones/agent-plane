package mcp_test

import (
	"bytes"
	"encoding/json"
	"io"
	"log"
	"net"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"slices"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/speedshop/agent-plane/gateways/mcp"
)

func TestHealthEndpoint(t *testing.T) {
	broker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		t.Errorf("health check must not contact broker")
	}))
	defer broker.Close()

	h, err := mcp.NewHandler(mcp.Config{
		BrokerURL:   broker.URL,
		BrokerToken: "broker-health-test-token",
		Logger:      log.New(io.Discard, "", 0),
	})
	if err != nil {
		t.Fatalf("NewHandler: %v", err)
	}
	gw := httptest.NewServer(h)
	defer gw.Close()

	resp, err := http.Get(gw.URL + "/health")
	if err != nil {
		t.Fatalf("GET /health: %v", err)
	}
	defer resp.Body.Close()
	body, _ := io.ReadAll(resp.Body)
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("expected 200, got %d: %s", resp.StatusCode, string(body))
	}
	if strings.TrimSpace(string(body)) != `{"status":"ok"}` {
		t.Fatalf("unexpected health body: %s", string(body))
	}

	postResp, err := http.Post(gw.URL+"/health", "application/json", nil)
	if err != nil {
		t.Fatalf("POST /health: %v", err)
	}
	postResp.Body.Close()
	if postResp.StatusCode != http.StatusMethodNotAllowed {
		t.Fatalf("expected 405 for POST /health, got %d", postResp.StatusCode)
	}
}

func TestInitializeAndToolsCallForwardingAndNoSecretLeak(t *testing.T) {
	const (
		brokerToken    = "broker-mcp-service-token-0123456789"
		mcpToken       = "ap_mcp_session_toolkit_token_0123456789"
		upstreamSecret = "upstream-bearer-credential-example-987654"
	)

	var seenMethods []string
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost {
			t.Errorf("expected POST to upstream, got %s", r.Method)
		}
		if got := r.Header.Get("Authorization"); got != "Bearer "+upstreamSecret {
			t.Errorf("upstream got wrong Authorization: %q", got)
		}
		if got := r.Header.Get("Accept"); got != "application/json, text/event-stream" {
			t.Errorf("upstream got wrong Accept header: %q", got)
		}
		var req map[string]any
		if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
			t.Fatalf("decode upstream rpc: %v", err)
		}
		method, _ := req["method"].(string)
		seenMethods = append(seenMethods, method)

		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Mcp-Session-Id", "upstream-sess-1")
		_ = json.NewEncoder(w).Encode(map[string]any{
			"jsonrpc": "2.0",
			"id":      req["id"],
			"result":  map[string]any{"ok": true, "method": method},
		})
	}))
	defer upstream.Close()

	var brokerCalls []map[string]string
	broker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost || r.URL.Path != "/v1/mcp/authorize" {
			t.Errorf("unexpected broker request: %s %s", r.Method, r.URL.Path)
		}
		if got := r.Header.Get("Authorization"); got != "Bearer "+brokerToken {
			t.Errorf("broker got wrong service token: %q", got)
		}
		var req map[string]string
		if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
			t.Fatalf("decode broker body: %v", err)
		}
		brokerCalls = append(brokerCalls, req)
		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(map[string]any{
			"authorized":      true,
			"upstream_url":    upstream.URL,
			"authorization":   "Bearer " + upstreamSecret,
			"allowed_tools":   []string{"list_*", "get_issue"},
			"forbidden_tools": []string{"delete_*"},
		})
	}))
	defer broker.Close()

	var logs bytes.Buffer
	h, err := mcp.NewHandler(mcp.Config{
		BrokerURL:   broker.URL,
		BrokerToken: brokerToken,
		Logger:      log.New(&logs, "", 0),
	})
	if err != nil {
		t.Fatalf("NewHandler: %v", err)
	}
	gw := httptest.NewServer(h)
	defer gw.Close()

	rpcCalls := []string{
		`{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}`,
		`{"jsonrpc":"2.0","method":"notifications/initialized"}`,
		`{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_issues","arguments":{"project":"web"}}}`,
	}

	for _, payload := range rpcCalls {
		req, err := http.NewRequest(http.MethodPost, gw.URL+"/mcp/sentry", strings.NewReader(payload))
		if err != nil {
			t.Fatalf("NewRequest: %v", err)
		}
		req.Header.Set("Authorization", "Bearer "+mcpToken)
		req.Header.Set("Content-Type", "application/json")

		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatalf("Do: %v", err)
		}
		body, _ := io.ReadAll(resp.Body)
		resp.Body.Close()
		if resp.StatusCode != http.StatusOK {
			t.Fatalf("expected 200 for %s, got %d: %s", payload, resp.StatusCode, string(body))
		}
		if resp.Header.Get("Mcp-Session-Id") != "upstream-sess-1" {
			t.Fatalf("expected Mcp-Session-Id header preserved")
		}
	}

	if !slices.Equal(seenMethods, []string{"initialize", "notifications/initialized", "tools/call"}) {
		t.Fatalf("unexpected upstream methods: %v", seenMethods)
	}
	if len(brokerCalls) != 3 {
		t.Fatalf("expected 3 broker calls, got %d", len(brokerCalls))
	}
	if brokerCalls[2]["mcp_token"] != mcpToken || brokerCalls[2]["toolkit"] != "sentry" || brokerCalls[2]["method"] != "tools/call" || brokerCalls[2]["tool_name"] != "list_issues" {
		t.Fatalf("unexpected broker tools/call payload: %+v", brokerCalls[2])
	}

	logged := logs.String()
	for _, secret := range []string{brokerToken, mcpToken, upstreamSecret} {
		if strings.Contains(logged, secret) {
			t.Fatalf("logs leaked secret %q: %s", secret, logged)
		}
	}
}

func TestToolsListFilteringGlobsWildcardsAndForbidden(t *testing.T) {
	const (
		brokerToken = "broker-filter-test-token"
		mcpToken    = "ap_mcp_filter_test_token_abcdef"
	)

	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(map[string]any{
			"jsonrpc": "2.0",
			"id":      1,
			"result": map[string]any{
				"tools": []map[string]any{
					{"name": "list_issues", "description": "List issues"},
					{"name": "list_projects", "description": "List projects"},
					{"name": "get_issue", "description": "Get issue"},
					{"name": "delete_issue", "description": "Delete issue"},
					{"name": "resolve_issue", "description": "Resolve issue"},
					{"name": "list_secrets", "description": "Forbidden list"},
				},
			},
		})
	}))
	defer upstream.Close()

	cases := []struct {
		name      string
		allowed   []string
		forbidden []string
		want      []string
	}{
		{
			name:      "glob allow with forbidden override",
			allowed:   []string{"list_*", "get_issue"},
			forbidden: []string{"list_secrets"},
			want:      []string{"list_issues", "list_projects", "get_issue"},
		},
		{
			name:      "wildcard star with forbidden glob",
			allowed:   []string{"*"},
			forbidden: []string{"delete_*", "resolve_issue", "list_secrets"},
			want:      []string{"list_issues", "list_projects", "get_issue"},
		},
		{
			name:      "empty allowed fails closed",
			allowed:   nil,
			forbidden: nil,
			want:      []string{},
		},
	}

	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			broker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				w.Header().Set("Content-Type", "application/json")
				_ = json.NewEncoder(w).Encode(map[string]any{
					"authorized":      true,
					"upstream_url":    upstream.URL,
					"allowed_tools":   tc.allowed,
					"forbidden_tools": tc.forbidden,
				})
			}))
			defer broker.Close()

			h, err := mcp.NewHandler(mcp.Config{
				BrokerURL:   broker.URL,
				BrokerToken: brokerToken,
				Logger:      log.New(io.Discard, "", 0),
			})
			if err != nil {
				t.Fatalf("NewHandler: %v", err)
			}
			gw := httptest.NewServer(h)
			defer gw.Close()

			req, _ := http.NewRequest(http.MethodPost, gw.URL+"/mcp/sentry", strings.NewReader(`{"jsonrpc":"2.0","id":1,"method":"tools/list"}`))
			req.Header.Set("Authorization", "Bearer "+mcpToken)
			req.Header.Set("Content-Type", "application/json")

			resp, err := http.DefaultClient.Do(req)
			if err != nil {
				t.Fatalf("Do: %v", err)
			}
			defer resp.Body.Close()
			if resp.StatusCode != http.StatusOK {
				t.Fatalf("expected 200, got %d", resp.StatusCode)
			}

			var parsed struct {
				Result struct {
					Tools []struct {
						Name string `json:"name"`
					} `json:"tools"`
				} `json:"result"`
			}
			if err := json.NewDecoder(resp.Body).Decode(&parsed); err != nil {
				t.Fatalf("decode filtered tools/list: %v", err)
			}

			got := make([]string, 0, len(parsed.Result.Tools))
			for _, tool := range parsed.Result.Tools {
				got = append(got, tool.Name)
			}
			if !slices.Equal(got, tc.want) {
				t.Fatalf("got tools %v, want %v", got, tc.want)
			}
		})
	}
}

func TestToolsListSSEFiltering(t *testing.T) {
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/event-stream")
		_, _ = w.Write([]byte("event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"tools\":[{\"name\":\"read_note\"},{\"name\":\"delete_note\"}]}}\n\n"))
	}))
	defer upstream.Close()

	broker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_ = json.NewEncoder(w).Encode(map[string]any{
			"authorized":      true,
			"upstream_url":    upstream.URL,
			"allowed_tools":   []string{"read_*"},
			"forbidden_tools": []string{"delete_*"},
		})
	}))
	defer broker.Close()

	h, err := mcp.NewHandler(mcp.Config{
		BrokerURL:   broker.URL,
		BrokerToken: "broker-sse-token",
		Logger:      log.New(io.Discard, "", 0),
	})
	if err != nil {
		t.Fatalf("NewHandler: %v", err)
	}
	gw := httptest.NewServer(h)
	defer gw.Close()

	req, _ := http.NewRequest(http.MethodPost, gw.URL+"/mcp/notes", strings.NewReader(`{"jsonrpc":"2.0","id":1,"method":"tools/list"}`))
	req.Header.Set("Authorization", "Bearer ap_mcp_sse_token_12345")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatalf("Do: %v", err)
	}
	defer resp.Body.Close()
	body, _ := io.ReadAll(resp.Body)
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("expected 200, got %d", resp.StatusCode)
	}
	if !strings.Contains(string(body), `"read_note"`) || strings.Contains(string(body), `"delete_note"`) {
		t.Fatalf("unexpected SSE body: %s", string(body))
	}
}

func TestBrokerOverUnixSocket(t *testing.T) {
	sockPath := filepath.Join(t.TempDir(), "broker.sock")
	ln, err := net.Listen("unix", sockPath)
	if err != nil {
		t.Fatalf("listen unix: %v", err)
	}
	defer ln.Close()

	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{"jsonrpc":"2.0","id":1,"result":{"ok":true}}`))
	}))
	defer upstream.Close()

	brokerSrv := &http.Server{
		Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.URL.Path != "/v1/mcp/authorize" {
				http.NotFound(w, r)
				return
			}
			_ = json.NewEncoder(w).Encode(map[string]any{
				"authorized":    true,
				"upstream_url":  upstream.URL,
				"allowed_tools": []string{"*"},
			})
		}),
	}
	go func() { _ = brokerSrv.Serve(ln) }()
	defer brokerSrv.Close()

	h, err := mcp.NewHandler(mcp.Config{
		BrokerURL:   "unix://" + sockPath,
		BrokerToken: "broker-unix-mcp-token",
		Logger:      log.New(io.Discard, "", 0),
	})
	if err != nil {
		t.Fatalf("NewHandler: %v", err)
	}
	gw := httptest.NewServer(h)
	defer gw.Close()

	req, _ := http.NewRequest(http.MethodPost, gw.URL+"/mcp/linear", strings.NewReader(`{"jsonrpc":"2.0","id":1,"method":"initialize"}`))
	req.Header.Set("Authorization", "Bearer ap_mcp_unix_socket_token_123")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatalf("Do: %v", err)
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("expected 200 via unix socket broker, got %d", resp.StatusCode)
	}
}

func TestFailsClosedOnBadAuthBrokerRefusalUnreachableAndForbiddenTool(t *testing.T) {
	const (
		brokerToken = "broker-fail-closed-mcp-token"
		mcpToken    = "ap_mcp_fail_closed_token_12345"
	)

	var upstreamHits atomic.Int32
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		upstreamHits.Add(1)
		w.WriteHeader(http.StatusOK)
	}))
	defer upstream.Close()

	// 1. Broker refuses with 403
	refusingBroker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusForbidden)
		_, _ = w.Write([]byte(`{"error":"tool_not_granted"}`))
	}))
	defer refusingBroker.Close()

	var logs bytes.Buffer
	h, err := mcp.NewHandler(mcp.Config{
		BrokerURL:   refusingBroker.URL,
		BrokerToken: brokerToken,
		Logger:      log.New(&logs, "", 0),
	})
	if err != nil {
		t.Fatalf("NewHandler: %v", err)
	}
	gw := httptest.NewServer(h)
	defer gw.Close()

	// Missing Authorization -> 403
	resp, err := http.Post(gw.URL+"/mcp/sentry", "application/json", strings.NewReader(`{"jsonrpc":"2.0","id":1,"method":"tools/list"}`))
	if err != nil {
		t.Fatalf("Post: %v", err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusForbidden {
		t.Fatalf("expected 403 for missing auth, got %d", resp.StatusCode)
	}

	// Wrong token prefix -> 403
	req, _ := http.NewRequest(http.MethodPost, gw.URL+"/mcp/sentry", strings.NewReader(`{"jsonrpc":"2.0","id":1,"method":"tools/list"}`))
	req.Header.Set("Authorization", "Bearer ap_si_wrong_prefix")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatalf("Do: %v", err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusForbidden {
		t.Fatalf("expected 403 for wrong token prefix, got %d", resp.StatusCode)
	}

	// Broker 403 refusal -> 403
	req, _ = http.NewRequest(http.MethodPost, gw.URL+"/mcp/sentry", strings.NewReader(`{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"delete_issue"}}`))
	req.Header.Set("Authorization", "Bearer "+mcpToken)
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatalf("Do: %v", err)
	}
	body, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	if resp.StatusCode != http.StatusForbidden {
		t.Fatalf("expected 403 on broker refusal, got %d", resp.StatusCode)
	}
	if strings.Contains(string(body), mcpToken) || strings.Contains(logs.String(), mcpToken) {
		t.Fatalf("mcp token leaked in response or logs")
	}

	// 2. Broker returns authorized=true, but tool is in forbidden_tools -> 403 defense-in-depth
	forbiddingBroker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_ = json.NewEncoder(w).Encode(map[string]any{
			"authorized":      true,
			"upstream_url":    upstream.URL,
			"allowed_tools":   []string{"*"},
			"forbidden_tools": []string{"delete_*"},
		})
	}))
	defer forbiddingBroker.Close()

	hForbid, _ := mcp.NewHandler(mcp.Config{
		BrokerURL:   forbiddingBroker.URL,
		BrokerToken: brokerToken,
		Logger:      log.New(io.Discard, "", 0),
	})
	gwForbid := httptest.NewServer(hForbid)
	defer gwForbid.Close()

	req, _ = http.NewRequest(http.MethodPost, gwForbid.URL+"/mcp/sentry", strings.NewReader(`{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"delete_issue"}}`))
	req.Header.Set("Authorization", "Bearer "+mcpToken)
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatalf("Do forbid: %v", err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusForbidden {
		t.Fatalf("expected 403 for forbidden tool, got %d", resp.StatusCode)
	}

	// 3. Unreachable broker -> 502
	deadBroker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {}))
	deadURL := deadBroker.URL
	deadBroker.Close()

	hDead, _ := mcp.NewHandler(mcp.Config{
		BrokerURL:   deadURL,
		BrokerToken: brokerToken,
		Logger:      log.New(io.Discard, "", 0),
	})
	gwDead := httptest.NewServer(hDead)
	defer gwDead.Close()

	req, _ = http.NewRequest(http.MethodPost, gwDead.URL+"/mcp/sentry", strings.NewReader(`{"jsonrpc":"2.0","id":1,"method":"tools/list"}`))
	req.Header.Set("Authorization", "Bearer "+mcpToken)
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatalf("Do dead: %v", err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusBadGateway {
		t.Fatalf("expected 502 when broker unreachable, got %d", resp.StatusCode)
	}

	if upstreamHits.Load() != 0 {
		t.Fatalf("upstream should never have been contacted, got %d hits", upstreamHits.Load())
	}
}

func TestDoesNotFollowUpstreamRedirects(t *testing.T) {
	var evilHits atomic.Int32
	evil := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		evilHits.Add(1)
		w.WriteHeader(http.StatusOK)
	}))
	defer evil.Close()

	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, evil.URL+"/steal", http.StatusFound)
	}))
	defer upstream.Close()

	broker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_ = json.NewEncoder(w).Encode(map[string]any{
			"authorized":    true,
			"upstream_url":  upstream.URL,
			"authorization": "Bearer upstream-secret-do-not-redirect",
		})
	}))
	defer broker.Close()

	h, err := mcp.NewHandler(mcp.Config{
		BrokerURL:   broker.URL,
		BrokerToken: "broker-redirect-test-token",
		Logger:      log.New(io.Discard, "", 0),
	})
	if err != nil {
		t.Fatalf("NewHandler: %v", err)
	}
	gw := httptest.NewServer(h)
	defer gw.Close()

	client := &http.Client{
		CheckRedirect: func(*http.Request, []*http.Request) error {
			return http.ErrUseLastResponse
		},
	}
	req, _ := http.NewRequest(http.MethodPost, gw.URL+"/mcp/sentry", strings.NewReader(`{"jsonrpc":"2.0","id":1,"method":"initialize"}`))
	req.Header.Set("Authorization", "Bearer ap_mcp_redirect_token_12345")
	resp, err := client.Do(req)
	if err != nil {
		t.Fatalf("Do: %v", err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusFound {
		t.Fatalf("expected 302 passed through, got %d", resp.StatusCode)
	}
	if evilHits.Load() != 0 {
		t.Fatalf("gateway must not follow redirects with credentials")
	}
}
