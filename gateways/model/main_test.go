package main

import (
	"net/http"
	"testing"
	"time"
)

func TestClientResponseHeaderTimeoutMatchesRequestBudget(t *testing.T) {
	for _, unix := range []bool{false, true} {
		c := client(unix)
		tr, ok := c.Transport.(*http.Transport)
		if !ok {
			t.Fatalf("client(%v): expected *http.Transport, got %T", unix, c.Transport)
		}
		if tr.ResponseHeaderTimeout != 245*time.Second {
			t.Fatalf("client(%v): ResponseHeaderTimeout = %v, want 245s", unix, tr.ResponseHeaderTimeout)
		}
		if c.Timeout != 245*time.Second {
			t.Fatalf("client(%v): Timeout = %v, want 245s", unix, c.Timeout)
		}
	}
}
