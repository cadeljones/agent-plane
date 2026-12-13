package main

import (
	"context"
	"errors"
	"io"
	"log"
	"net"
	"net/http"
	"net/http/httputil"
	"strings"
	"time"
)

func privateCookie(name string) bool {
	return strings.EqualFold(name, viewerCookie) || strings.EqualFold(name, "CF_Authorization")
}

func (b *browser) proxy(w http.ResponseWriter, r *http.Request, id string) {
	proxy := httputil.ReverseProxy{
		Transport: &http.Transport{
			DisableKeepAlives:      true,
			DisableCompression:     true,
			MaxResponseHeaderBytes: 64 << 10,
			ResponseHeaderTimeout:  30 * time.Second,
			DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
				return b.routes.Dial(ctx, id)
			},
		},
		Rewrite: func(p *httputil.ProxyRequest) {
			req := p.Out
			req.URL.Scheme = "http"
			req.URL.Host = "sandbox.invalid"
			req.Host = p.In.Host
			req.Trailer = nil
			req.Header.Del("Authorization")
			req.Header.Del("Cookie")
			for _, cookie := range p.In.Cookies() {
				if !privateCookie(cookie.Name) {
					req.AddCookie(cookie)
				}
			}
			for name := range req.Header {
				key := strings.ToLower(name)
				if strings.HasPrefix(key, "cf-") || strings.HasPrefix(key, "x-forwarded-") || strings.HasPrefix(key, "tailscale-") {
					req.Header.Del(name)
				}
			}
			req.Header.Set("X-Forwarded-Host", req.Host)
			req.Header.Set("X-Forwarded-Proto", b.scheme)
		},
		ModifyResponse: func(res *http.Response) error {
			if res.StatusCode == 101 && !strings.EqualFold(res.Header.Get("Upgrade"), "websocket") {
				return errors.New("unsupported protocol upgrade")
			}
			res.Trailer = nil
			cookies := res.Header.Values("Set-Cookie")
			res.Header.Del("Set-Cookie")
			for _, line := range cookies {
				cookie, err := http.ParseSetCookie(line)
				if err == nil && !privateCookie(cookie.Name) && cookie.Domain == "" && cookie.Valid() == nil {
					res.Header.Add("Set-Cookie", cookie.String())
				}
			}
			for _, key := range []string{"Alt-Svc", "Clear-Site-Data", "Cache-Control", "Report-To", "Reporting-Endpoints", "Referrer-Policy", "Service-Worker-Allowed", "Strict-Transport-Security", "X-Frame-Options"} {
				res.Header.Del(key)
			}
			res.Header.Add("Content-Security-Policy", "frame-ancestors 'none'")
			return nil
		},
		ErrorLog: log.New(io.Discard, "", 0),
		ErrorHandler: func(w http.ResponseWriter, _ *http.Request, _ error) {
			http.Error(w, "The preview server is unavailable", http.StatusBadGateway)
		},
	}
	proxy.ServeHTTP(w, r)
}
