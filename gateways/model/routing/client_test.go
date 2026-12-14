package routing

import (
	"net/http"
	"testing"
	"time"
)

func TestNewHTTPClientResponseHeaderTimeoutMatchesTimeout(t *testing.T) {
	for _, want := range []time.Duration{10 * time.Second, 245 * time.Second} {
		c := newHTTPClient("", want)
		tr, ok := c.Transport.(*http.Transport)
		if !ok {
			t.Fatalf("expected *http.Transport, got %T", c.Transport)
		}
		if tr.ResponseHeaderTimeout != want {
			t.Fatalf("ResponseHeaderTimeout = %v, want %v", tr.ResponseHeaderTimeout, want)
		}
		if c.Timeout != want {
			t.Fatalf("Timeout = %v, want %v", c.Timeout, want)
		}
	}
}
