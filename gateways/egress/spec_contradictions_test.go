package egress_test

import (
	"encoding/json"
	"io"
	"log"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/speedshop/agent-plane/gateways/egress"
)

// Skipped-for-CI regression tests tracking direct spec contradictions in Egress Gateway.
// Each test is linked to its corresponding `:failing` Varar rule in test/varar/*.steps.rb.
// Remove `t.Skip(...)` as each contradiction is fixed and flip the Varar rule back to `:implemented`.

// CAP-SANDBOX-STAND-INS, SEC-P01-CREDENTIALS-IN-BROKER, SEC-P03-BROKERED-INJECTION
func TestEgressGatewayDoesNotReceiveRawUpstreamSecretsFromBroker(t *testing.T) {
	if os.Getenv("RUN_VARAR_FAILING") != "1" {
		t.Skip("TRACKED IN VARAR (CAP-SANDBOX-STAND-INS, SEC-P01-CREDENTIALS-IN-BROKER, SEC-P03-BROKERED-INJECTION): Egress gateway receives raw upstream authorization secrets from Broker /v1/stand_ins/egress and calls upstream directly")
	}

	var upstreamSawRawSecretFromGateway atomic.Bool
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") == "Bearer raw-upstream-secret" {
			upstreamSawRawSecretFromGateway.Store(true)
		}
		w.WriteHeader(http.StatusOK)
	}))
	defer upstream.Close()

	broker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(map[string]any{
			"authorized":    true,
			"authorization": "Bearer raw-upstream-secret",
		})
	}))
	defer broker.Close()

	h, err := egress.NewHandler(egress.Config{
		BrokerURL:   broker.URL,
		BrokerToken: "broker-egress-test-token",
		UpstreamURL: upstream.URL,
		Logger:      log.New(io.Discard, "", 0),
	})
	if err != nil {
		t.Fatalf("NewHandler: %v", err)
	}
	proxy := httptest.NewServer(h)
	defer proxy.Close()

	req, err := http.NewRequest(http.MethodGet, proxy.URL+"/repos/acme/web-app", strings.NewReader(""))
	if err != nil {
		t.Fatalf("NewRequest: %v", err)
	}
	req.Header.Set("Authorization", "Bearer ap_si_test_stand_in")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatalf("Do: %v", err)
	}
	defer resp.Body.Close()

	if upstreamSawRawSecretFromGateway.Load() {
		t.Fatalf("egress gateway must not receive or inject raw upstream credentials; credential injection belongs in Broker")
	}
}
