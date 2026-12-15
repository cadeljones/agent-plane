package routing_test

import (
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"sync/atomic"
	"testing"

	"github.com/speedshop/agent-plane/gateways/model/routing"
)

// Skipped-for-CI regression tests tracking direct spec contradictions in Model Gateway.
// Each test is linked to its corresponding `:failing` Varar rule in test/varar/*.steps.rb.
// Remove `t.Skip(...)` as each contradiction is fixed and flip the Varar rule back to `:implemented`.

// CAP-MODEL-GATEWAY-BROKERED-EGRESS, SEC-P01-CREDENTIALS-IN-BROKER, SEC-P03-BROKERED-INJECTION
func TestModelGatewayDoesNotReceiveRawUpstreamCredentials(t *testing.T) {
	if os.Getenv("RUN_VARAR_FAILING") != "1" {
		t.Skip("TRACKED IN VARAR (CAP-MODEL-GATEWAY-BROKERED-EGRESS, SEC-P01-CREDENTIALS-IN-BROKER, SEC-P03-BROKERED-INJECTION): Model gateway receives raw auth_header from Broker and calls upstream providers directly instead of proxying through Broker")
	}

	var upstreamSawRawAuth atomic.Bool
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") == "Bearer raw-provider-secret" {
			upstreamSawRawAuth.Store(true)
		}
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(http.StatusOK)
		_, _ = io.WriteString(w, `{"id":"chatcmpl-1"}`)
	}))
	defer upstream.Close()

	broker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(routing.ResolvedRoute{
			RouteName:   "openai-api",
			Provider:    "openai",
			UpstreamURL: upstream.URL + "/v1/chat/completions",
			AuthHeader:  "Authorization: Bearer raw-provider-secret",
		})
	}))
	defer broker.Close()

	h, err := routing.NewHandler(routing.Config{
		BrokerURL:   broker.URL,
		BrokerToken: testBrokerToken,
	})
	if err != nil {
		t.Fatalf("NewHandler: %v", err)
	}
	gw := httptest.NewServer(h)
	defer gw.Close()

	req, err := http.NewRequest(http.MethodPost, gw.URL+"/v1/route/chat/completions", bytes.NewBufferString(`{"model":"gpt-5"}`))
	if err != nil {
		t.Fatalf("NewRequest: %v", err)
	}
	req.Header.Set("Content-Type", "application/json")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatalf("Do: %v", err)
	}
	defer resp.Body.Close()

	if upstreamSawRawAuth.Load() {
		t.Fatalf("model gateway must not receive raw auth_header or call upstream providers directly")
	}
}

// CAP-GATEWAY-TOKEN-EXCHANGE
func TestModelGatewayRequiresDualPrincipalTokenExchange(t *testing.T) {
	if os.Getenv("RUN_VARAR_FAILING") != "1" {
		t.Skip("TRACKED IN VARAR (CAP-GATEWAY-TOKEN-EXCHANGE): Model gateway /v1/route/* trusts unauthenticated X-Agent-Plane-Session-Id / X-Agent-Plane-Harness-Id headers with static BrokerToken instead of dual-principal token exchange")
	}

	broker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(routing.ResolvedRoute{
			RouteName:   "openai-api",
			Provider:    "openai",
			UpstreamURL: "http://127.0.0.1:1/v1/chat/completions",
		})
	}))
	defer broker.Close()

	h, err := routing.NewHandler(routing.Config{
		BrokerURL:   broker.URL,
		BrokerToken: testBrokerToken,
	})
	if err != nil {
		t.Fatalf("NewHandler: %v", err)
	}
	gw := httptest.NewServer(h)
	defer gw.Close()

	req, err := http.NewRequest(http.MethodPost, gw.URL+"/v1/route/chat/completions", bytes.NewBufferString(`{"model":"gpt-5"}`))
	if err != nil {
		t.Fatalf("NewRequest: %v", err)
	}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("X-Agent-Plane-Session-Id", "spoofed-session")
	req.Header.Set("X-Agent-Plane-Harness-Id", "pi")

	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatalf("Do: %v", err)
	}
	defer resp.Body.Close()

	if resp.StatusCode != http.StatusUnauthorized {
		t.Fatalf("expected 401 when caller supplies unauthenticated session headers without a signed identity token, got %d", resp.StatusCode)
	}
}

// CAP-MODEL-ROUTE-PRIORITY-AND-POLICY
func TestModelGatewayRetriesWinningRouteOn429InsteadOfFailingOver(t *testing.T) {
	if os.Getenv("RUN_VARAR_FAILING") != "1" {
		t.Skip("TRACKED IN VARAR (CAP-MODEL-ROUTE-PRIORITY-AND-POLICY): Model gateway /v1/route/* fails over to the next route on HTTP 429 instead of retrying the winning route")
	}

	var primaryHits atomic.Int32
	var secondaryHits atomic.Int32

	primary := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if primaryHits.Add(1) == 1 {
			w.Header().Set("Retry-After", "0")
			w.WriteHeader(http.StatusTooManyRequests)
			_, _ = io.WriteString(w, `{"error":"rate_limited"}`)
			return
		}
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(http.StatusOK)
		_, _ = io.WriteString(w, `{"id":"ok-from-primary"}`)
	}))
	defer primary.Close()

	secondary := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		secondaryHits.Add(1)
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(http.StatusOK)
		_, _ = io.WriteString(w, `{"id":"fallback-secondary"}`)
	}))
	defer secondary.Close()

	broker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var req routing.ResolveRequest
		_ = json.NewDecoder(r.Body).Decode(&req)
		w.Header().Set("Content-Type", "application/json")
		if len(req.ExcludeRoutes) > 0 {
			_ = json.NewEncoder(w).Encode(routing.ResolvedRoute{
				RouteName:   "secondary-route",
				Provider:    "openai",
				UpstreamURL: secondary.URL + "/v1/chat/completions",
			})
			return
		}
		_ = json.NewEncoder(w).Encode(routing.ResolvedRoute{
			RouteName:   "primary-route",
			Provider:    "openai",
			UpstreamURL: primary.URL + "/v1/chat/completions",
		})
	}))
	defer broker.Close()

	h, err := routing.NewHandler(routing.Config{
		BrokerURL:   broker.URL,
		BrokerToken: testBrokerToken,
	})
	if err != nil {
		t.Fatalf("NewHandler: %v", err)
	}
	gw := httptest.NewServer(h)
	defer gw.Close()

	req, err := http.NewRequest(http.MethodPost, gw.URL+"/v1/route/chat/completions", bytes.NewBufferString(`{"model":"gpt-5"}`))
	if err != nil {
		t.Fatalf("NewRequest: %v", err)
	}
	req.Header.Set("Content-Type", "application/json")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatalf("Do: %v", err)
	}
	defer resp.Body.Close()

	if secondaryHits.Load() != 0 {
		t.Fatalf("expected 0 hits on secondary route (must retry winning route on 429, not fail over), got %d", secondaryHits.Load())
	}
	if primaryHits.Load() < 2 {
		t.Fatalf("expected winning route to be retried after 429, got %d hits", primaryHits.Load())
	}
}
