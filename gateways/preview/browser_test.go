package main

import (
	"bufio"
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"regexp"
	"strings"
	"testing"
	"time"
)

const id = "a371643f87a34977a21de8309349d232"
const other = "11111111111111111111111111111111"
const suffix = ".localhost:19451"
const site = "http://" + id + suffix

type fixtures struct {
	connected bool
	requests  chan *http.Request
}

func (f *fixtures) Active(route string) bool {
	return f.connected && (route == id || route == other)
}

func (f *fixtures) Dial(_ context.Context, route string) (net.Conn, error) {
	if !f.Active(route) {
		return nil, errors.New("no route")
	}
	client, server := net.Pipe()
	go func() {
		defer server.Close()
		server.SetDeadline(time.Now().Add(3 * time.Second))
		req, err := http.ReadRequest(bufio.NewReader(server))
		if err != nil {
			return
		}
		f.requests <- req
		io.WriteString(server, "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nSet-Cookie: app=abc; HttpOnly; Path=/\r\nSet-Cookie: other=attack; Domain=localhost\r\nSet-Cookie: "+viewerCookie+"=stolen; Secure; Path=/\r\nAlt-Svc: h3=\":8888\"\r\nCache-Control: public\r\n\r\nhello")
	}()
	return client, nil
}

func setup(t *testing.T) (*browser, *fixtures, ed25519.PrivateKey) {
	t.Helper()
	public, key, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	routes := &fixtures{connected: true, requests: make(chan *http.Request, 8)}
	b, err := newBrowser("http://localhost:19451", public, routes)
	if err != nil {
		t.Fatal(err)
	}
	return b, routes, key
}

func request(method, path string, cookie *http.Cookie) *http.Request {
	req := httptest.NewRequest(method, path, nil)
	req.Host = id + suffix
	if cookie != nil {
		req.AddCookie(cookie)
	}
	return req
}

func perform(t *testing.T, b *browser, r *http.Request, status int) *httptest.ResponseRecorder {
	t.Helper()
	w := httptest.NewRecorder()
	b.ServeHTTP(w, r)
	if w.Code != status {
		t.Fatalf("got %d, want %d", w.Code, status)
	}
	return w
}

func challenge(t *testing.T, b *browser, key ed25519.PrivateKey) (*http.Cookie, string) {
	t.Helper()
	w := perform(t, b, request("GET", "/", nil), 401)
	cookies := w.Result().Cookies()
	if len(cookies) != 1 || cookies[0].Name != viewerCookie || !cookies[0].Secure || !cookies[0].HttpOnly || cookies[0].Domain != "" || cookies[0].Path != "/" {
		t.Fatal("expected private host-only cookie")
	}
	cmd := regexp.MustCompile("ap preview login " + id + " ([a-f0-9]{64})").FindStringSubmatch(w.Body.String())
	if len(cmd) != 2 {
		t.Fatal("no challenge")
	}
	if _, err := hex.DecodeString(cmd[1]); err != nil {
		t.Fatal(err)
	}
	signed := ed25519.Sign(key, []byte("ap-preview-view-v1\n"+site+"\n"+cmd[1]))
	return cookies[0], base64.RawURLEncoding.EncodeToString(signed)
}

func submitProof(cookie *http.Cookie, proof string) *http.Request {
	body := url.Values{"proof": {proof}}.Encode()
	req := httptest.NewRequest("POST", loginPath, strings.NewReader(body))
	req.Host = id + suffix
	req.AddCookie(cookie)
	req.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	req.Header.Set("Origin", site)
	return req
}

func TestLoginBoundToBrowserAndOrigin(t *testing.T) {
	b, fixture, key := setup(t)
	cookie, proof := challenge(t, b, key)
	wrong, _ := challenge(t, b, key)
	perform(t, b, submitProof(wrong, proof), 403)
	cross := submitProof(cookie, proof)
	cross.Header.Set("Origin", "http://"+other+suffix)
	perform(t, b, cross, 403)
	result := perform(t, b, submitProof(cookie, proof), 303).Result()
	viewer := result.Cookies()[0]
	if viewer.Value == cookie.Value || result.Header.Get("Location") != "/" {
		t.Fatal("sign-in did not rotate the credential")
	}
	perform(t, b, submitProof(cookie, proof), 403)
	cross = request("GET", "/", viewer)
	cross.Host = other + suffix
	perform(t, b, cross, 401)
	cross.Host = "elsewhere.invalid"
	perform(t, b, cross, 404)
	for _, test := range []struct{ method, header, value string }{
		{"GET", "Upgrade", "websocket"}, {"GET", "Service-Worker", "script"}, {"POST", "Origin", "null"},
		{"GET", "Sec-Fetch-Site", "same-site"}, {"GET", "Origin", "https://elsewhere.invalid"},
	} {
		r := request(test.method, "/app", viewer)
		r.Header.Set(test.header, test.value)
		perform(t, b, r, 403)
	}
	fixture.connected = false
	perform(t, b, request("GET", "/", viewer), 404)
	if len(fixture.requests) != 0 {
		t.Fatal("an unauthorized request reached the app")
	}
}

func TestAppAndGatewayCredentialsStaySeparate(t *testing.T) {
	b, fixture, key := setup(t)
	cookie, proof := challenge(t, b, key)
	viewer := perform(t, b, submitProof(cookie, proof), 303).Result().Cookies()[0]
	req := request("GET", "/a?b=c", viewer)
	req.AddCookie(&http.Cookie{Name: "app", Value: "abc"})
	req.AddCookie(&http.Cookie{Name: "CF_Authorization", Value: "private"})
	for _, name := range []string{"Authorization", "Cf-Access-Jwt-Assertion", "Tailscale-User-Login", "X-Forwarded-Host", "X-Forwarded-Proto"} {
		req.Header.Set(name, "private")
	}
	w := perform(t, b, req, 200)
	if w.Body.String() != "hello" || w.Header().Get("Alt-Svc") != "" || w.Header().Get("Cache-Control") != "private, no-store" {
		t.Fatal("unexpected app response")
	}
	cookies := w.Result().Cookies()
	if len(cookies) != 1 || cookies[0].Name != "app" || !cookies[0].HttpOnly {
		t.Fatal("unsafe Set-Cookie")
	}
	got := <-fixture.requests
	if got.RequestURI != "/a?b=c" || got.Host != id+suffix || got.Header.Get("Cookie") != "app=abc" || got.Header.Get("X-Forwarded-Proto") != "http" || got.Header.Get("X-Forwarded-Host") != got.Host {
		t.Fatal("unexpected upstream target or cookies")
	}
	for _, values := range got.Header {
		for _, v := range values {
			if strings.Contains(v, "private") || strings.Contains(v, viewer.Value) {
				t.Fatal("private header reached app")
			}
		}
	}
}

func TestLoginExpiryAndConfiguration(t *testing.T) {
	b, fixture, key := setup(t)
	for _, origin := range []string{"http://example.org", "http://localhost:0", "https://*.example.org", "https://127.0.0.1", "https://example.org/path", "http://localhost:8123/"} {
		if _, err := newBrowser(origin, b.operator, fixture); err == nil {
			t.Fatalf("accepted %s", origin)
		}
	}
	cookie, proof := challenge(t, b, key)
	expired := b.viewers[cookie.Value]
	expired.expires = time.Now().Add(-time.Second)
	b.viewers[cookie.Value] = expired
	perform(t, b, submitProof(cookie, proof), 403)
}
