package main

import (
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"net"
	"net/http"
	"net/url"
	"regexp"
	"strconv"
	"strings"
	"sync"
	"time"
)

const viewerCookie = "__Host-ap-view"
const loginPath = "/.agent-plane/login"

var routeID = regexp.MustCompile("^[a-f0-9]{32}$")
var hostname = regexp.MustCompile("^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$")

type routes interface {
	Active(string) bool
	Dial(context.Context, string) (net.Conn, error)
}

type viewer struct {
	route     string
	challenge string
	expires   time.Time
}

type browser struct {
	scheme   string
	suffix   string
	operator ed25519.PublicKey
	routes   routes

	mu      sync.Mutex
	viewers map[string]viewer
}

func newBrowser(origin string, key ed25519.PublicKey, registry routes) (*browser, error) {
	invalid := errors.New("invalid preview origin or viewer configuration")
	u, err := url.Parse(origin)
	if err != nil || u.Scheme+"://"+u.Host != origin || len(key) != ed25519.PublicKeySize || registry == nil {
		return nil, invalid
	}
	host := u.Hostname()
	if len(host) > 220 || strings.HasSuffix(u.Host, ":") {
		return nil, invalid
	}
	for _, label := range strings.Split(host, ".") {
		if !hostname.MatchString(label) {
			return nil, invalid
		}
	}
	if port := u.Port(); port != "" {
		n, err := strconv.ParseUint(port, 10, 16)
		if err != nil || n == 0 || strconv.Itoa(int(n)) != port || u.Scheme == "https" && port == "443" || u.Scheme == "http" && port == "80" {
			return nil, invalid
		}
	}
	local := u.Scheme == "http" && host == "localhost" && u.Port() != ""
	remote := u.Scheme == "https" && strings.Contains(host, ".") && !strings.HasSuffix(host, ".localhost") && net.ParseIP(host) == nil
	if !local && !remote {
		return nil, invalid
	}
	return &browser{scheme: u.Scheme, suffix: "." + u.Host, operator: key, routes: registry, viewers: make(map[string]viewer)}, nil
}

func (b *browser) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	id, ok := strings.CutSuffix(r.Host, b.suffix)
	if !ok || !routeID.MatchString(id) || r.URL.IsAbs() || !strings.HasPrefix(r.RequestURI, "/") || !b.routes.Active(id) {
		http.Error(w, "Preview unavailable", http.StatusNotFound)
		return
	}
	origin := b.scheme + "://" + r.Host
	origins := r.Header.Values("Origin")
	upgrade := r.Header.Get("Upgrade")
	requireOrigin := r.Method != "GET" && r.Method != "HEAD" || upgrade != ""
	site := r.Header.Get("Sec-Fetch-Site")
	if (requireOrigin || len(origins) > 0) && (len(origins) != 1 || origins[0] != origin) ||
		(site == "same-site" || site == "cross-site") && r.Header.Get("Sec-Fetch-Mode") != "navigate" ||
		r.Header.Get("Service-Worker") != "" || r.Header.Get("Sec-Fetch-Dest") == "serviceworker" ||
		upgrade != "" && !strings.EqualFold(upgrade, "websocket") || r.Method == "CONNECT" || r.Method == "TRACE" {
		http.Error(w, "Request not allowed", http.StatusForbidden)
		return
	}
	w.Header().Set("Cache-Control", "private, no-store")
	w.Header().Set("Referrer-Policy", "same-origin")
	w.Header().Set("X-Content-Type-Options", "nosniff")
	w.Header().Set("X-Frame-Options", "DENY")
	cookies := r.CookiesNamed(viewerCookie)
	var token string
	if len(cookies) == 1 {
		token = cookies[0].Value
	}
	if r.URL.Path == loginPath && r.Method == "POST" {
		b.login(w, r, id, origin, token)
		return
	}
	b.mu.Lock()
	v := b.viewers[token]
	b.mu.Unlock()
	if v.route != id || v.challenge != "" || !time.Now().Before(v.expires) {
		if r.Method != "GET" || upgrade != "" || (r.Header.Get("Sec-Fetch-Dest") != "" && r.Header.Get("Sec-Fetch-Dest") != "document") {
			http.Error(w, "Sign in to the preview first", http.StatusUnauthorized)
			return
		}
		b.challenge(w, id)
		return
	}
	if r.URL.Path == loginPath {
		http.Redirect(w, r, "/", http.StatusSeeOther)
		return
	}
	b.proxy(w, r, id)
}

func randomToken() string {
	var data [32]byte
	rand.Read(data[:])
	return hex.EncodeToString(data[:])
}

func (b *browser) issue(w http.ResponseWriter, v viewer) bool {
	token := randomToken()
	b.mu.Lock()
	defer b.mu.Unlock()
	if len(b.viewers) >= 1024 {
		now := time.Now()
		for k, entry := range b.viewers {
			if !now.Before(entry.expires) {
				delete(b.viewers, k)
			}
		}
		if len(b.viewers) >= 1024 {
			return false
		}
	}
	b.viewers[token] = v
	http.SetCookie(w, &http.Cookie{Name: viewerCookie, Value: token, Path: "/", HttpOnly: true, Secure: true, SameSite: http.SameSiteLaxMode, Expires: v.expires})
	return true
}

func (b *browser) challenge(w http.ResponseWriter, id string) {
	v := viewer{route: id, challenge: randomToken(), expires: time.Now().Add(2 * time.Minute)}
	if !b.issue(w, v) {
		http.Error(w, "Too many sign-in requests", http.StatusTooManyRequests)
		return
	}
	w.Header().Set("Content-Type", "text/html; charset=utf-8")
	w.Header().Set("Content-Security-Policy", "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; form-action 'self'; base-uri 'none'")
	w.Header().Set("Cross-Origin-Opener-Policy", "same-origin")
	w.WriteHeader(http.StatusUnauthorized)
	if err := loginPage.Execute(w, struct{ ID, Challenge string }{id, v.challenge}); err != nil {
		panic(http.ErrAbortHandler)
	}
}

func (b *browser) login(w http.ResponseWriter, r *http.Request, id, origin, token string) {
	r.Body = http.MaxBytesReader(w, r.Body, 512)
	if r.URL.RawQuery != "" || r.ParseForm() != nil || len(r.PostForm) != 1 || len(r.PostForm["proof"]) != 1 {
		http.Error(w, "Invalid sign-in response", http.StatusBadRequest)
		return
	}
	b.mu.Lock()
	v := b.viewers[token]
	delete(b.viewers, token)
	b.mu.Unlock()
	proof, err := base64.RawURLEncoding.Strict().DecodeString(r.PostForm.Get("proof"))
	message := "ap-preview-view-v1\n" + origin + "\n" + v.challenge
	if v.route != id || v.challenge == "" || !time.Now().Before(v.expires) || err != nil || !ed25519.Verify(b.operator, []byte(message), proof) {
		http.Error(w, "Invalid or expired response. Open the preview again for a new challenge.", http.StatusForbidden)
		return
	}
	if !b.issue(w, viewer{route: id, expires: time.Now().Add(time.Hour)}) {
		http.Error(w, "Too many viewers", http.StatusTooManyRequests)
		return
	}
	http.Redirect(w, r, "/", http.StatusSeeOther)
}
