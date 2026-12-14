package mcp

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"
)

const (
	mcpTokenPrefix   = "ap_mcp_"
	maxRequestBytes  = 4 << 20
	maxBrokerRespLen = 256 << 10
	maxToolsListLen  = 8 << 20
	defaultTimeout   = 30 * time.Second
)

var hopByHopHeaders = map[string]struct{}{
	"Connection":          {},
	"Keep-Alive":          {},
	"Proxy-Authenticate":  {},
	"Proxy-Authorization": {},
	"Proxy-Connection":    {},
	"Te":                  {},
	"Trailers":            {},
	"Transfer-Encoding":   {},
	"Upgrade":             {},
}

// Config configures the stateless Streamable HTTP MCP gateway handler.
type Config struct {
	BrokerURL      string
	BrokerToken    string
	BrokerClient   *http.Client
	UpstreamClient *http.Client
	Logger         *log.Logger
}

type handler struct {
	brokerEndpoint string
	brokerToken    string
	brokerClient   *http.Client
	upstreamClient *http.Client
	logger         *log.Logger
}

type rpcEnvelope struct {
	JSONRPC string          `json:"jsonrpc"`
	ID      json.RawMessage `json:"id,omitempty"`
	Method  string          `json:"method"`
	Params  json.RawMessage `json:"params,omitempty"`
}

type toolCallParams struct {
	Name string `json:"name"`
}

type brokerAuthorizeRequest struct {
	MCPToken string `json:"mcp_token"`
	Toolkit  string `json:"toolkit"`
	Method   string `json:"method"`
	ToolName string `json:"tool_name,omitempty"`
}

type brokerAuthorizeResponse struct {
	Authorized     bool     `json:"authorized"`
	UpstreamURL    string   `json:"upstream_url"`
	Authorization  string   `json:"authorization,omitempty"`
	AllowedTools   []string `json:"allowed_tools,omitempty"`
	ForbiddenTools []string `json:"forbidden_tools,omitempty"`
}

// NewHandler builds a fail-closed Streamable HTTP MCP gateway handler.
func NewHandler(cfg Config) (http.Handler, error) {
	if strings.TrimSpace(cfg.BrokerURL) == "" {
		return nil, errors.New("broker URL is required")
	}
	if strings.TrimSpace(cfg.BrokerToken) == "" {
		return nil, errors.New("broker token is required")
	}

	brokerEndpoint, brokerClient, err := configureBrokerClient(cfg.BrokerURL, cfg.BrokerClient)
	if err != nil {
		return nil, err
	}

	upstreamClient := cfg.UpstreamClient
	if upstreamClient == nil {
		upstreamClient = &http.Client{
			Timeout: defaultTimeout,
			Transport: &http.Transport{
				Proxy:                 nil,
				ResponseHeaderTimeout: defaultTimeout,
			},
			CheckRedirect: func(*http.Request, []*http.Request) error {
				return http.ErrUseLastResponse
			},
		}
	}

	logger := cfg.Logger
	if logger == nil {
		logger = log.Default()
	}

	return &handler{
		brokerEndpoint: brokerEndpoint,
		brokerToken:    cfg.BrokerToken,
		brokerClient:   brokerClient,
		upstreamClient: upstreamClient,
		logger:         logger,
	}, nil
}

func configureBrokerClient(rawURL string, override *http.Client) (string, *http.Client, error) {
	if strings.HasPrefix(rawURL, "unix://") {
		sockPath := strings.TrimPrefix(rawURL, "unix://")
		if sockPath == "" || !strings.HasPrefix(sockPath, "/") {
			return "", nil, errors.New("invalid unix broker URL")
		}
		client := override
		if client == nil {
			transport := &http.Transport{
				Proxy: nil,
				DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
					var dialer net.Dialer
					return dialer.DialContext(ctx, "unix", sockPath)
				},
				DisableKeepAlives:     true,
				ResponseHeaderTimeout: defaultTimeout,
			}
			client = &http.Client{
				Transport: transport,
				Timeout:   defaultTimeout,
				CheckRedirect: func(*http.Request, []*http.Request) error {
					return http.ErrUseLastResponse
				},
			}
		}
		return "http://localhost/v1/mcp/authorize", client, nil
	}

	parsed, err := url.Parse(rawURL)
	if err != nil || (parsed.Scheme != "http" && parsed.Scheme != "https") || parsed.Host == "" {
		return "", nil, fmt.Errorf("invalid broker URL: %q", rawURL)
	}
	basePath := strings.TrimRight(parsed.Path, "/")
	endpoint := fmt.Sprintf("%s://%s%s/v1/mcp/authorize", parsed.Scheme, parsed.Host, basePath)

	client := override
	if client == nil {
		client = &http.Client{
			Timeout: defaultTimeout,
			Transport: &http.Transport{
				Proxy:                 nil,
				ResponseHeaderTimeout: defaultTimeout,
			},
			CheckRedirect: func(*http.Request, []*http.Request) error {
				return http.ErrUseLastResponse
			},
		}
	}
	return endpoint, client, nil
}

func (h *handler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Cache-Control", "no-store")

	if r.URL.Path == "/health" {
		if r.Method != http.MethodGet {
			http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
			return
		}
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(http.StatusOK)
		_, _ = w.Write([]byte(`{"status":"ok"}`))
		return
	}

	toolkit, ok := extractToolkit(r.URL.Path)
	if !ok {
		http.Error(w, "not found", http.StatusNotFound)
		return
	}
	if r.Method != http.MethodPost {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}

	mcpToken, ok := extractMCPToken(r.Header.Get("Authorization"))
	if !ok {
		h.logger.Printf("mcp denied toolkit=%s reason=missing_or_invalid_token", toolkit)
		http.Error(w, "forbidden", http.StatusForbidden)
		return
	}

	rawBody, err := io.ReadAll(io.LimitReader(r.Body, maxRequestBytes+1))
	if err != nil {
		h.logger.Printf("mcp failed toolkit=%s status=400 reason=body_read_error", toolkit)
		http.Error(w, "bad request", http.StatusBadRequest)
		return
	}
	if len(rawBody) > maxRequestBytes {
		h.logger.Printf("mcp failed toolkit=%s status=413 reason=body_too_large", toolkit)
		http.Error(w, "request entity too large", http.StatusRequestEntityTooLarge)
		return
	}

	var env rpcEnvelope
	if err := json.Unmarshal(rawBody, &env); err != nil || strings.TrimSpace(env.Method) == "" {
		h.logger.Printf("mcp failed toolkit=%s status=400 reason=invalid_jsonrpc", toolkit)
		http.Error(w, "bad request", http.StatusBadRequest)
		return
	}

	toolName := ""
	if env.Method == "tools/call" {
		var params toolCallParams
		if err := json.Unmarshal(env.Params, &params); err != nil || strings.TrimSpace(params.Name) == "" {
			h.logger.Printf("mcp denied toolkit=%s method=%s reason=missing_tool_name", toolkit, env.Method)
			http.Error(w, "bad request", http.StatusBadRequest)
			return
		}
		toolName = strings.TrimSpace(params.Name)
	}

	decision, statusCode, err := h.authorizeWithBroker(r.Context(), brokerAuthorizeRequest{
		MCPToken: mcpToken,
		Toolkit:  toolkit,
		Method:   env.Method,
		ToolName: toolName,
	})
	if err != nil {
		h.logger.Printf("mcp denied toolkit=%s method=%s status=%d reason=%s", toolkit, env.Method, statusCode, err.Error())
		http.Error(w, strings.ToLower(http.StatusText(statusCode)), statusCode)
		return
	}

	if env.Method == "tools/call" {
		if matchesAny(toolName, decision.ForbiddenTools) {
			h.logger.Printf("mcp denied toolkit=%s method=%s tool=%s reason=tool_forbidden", toolkit, env.Method, toolName)
			http.Error(w, "forbidden", http.StatusForbidden)
			return
		}
		if decision.AllowedTools != nil && !matchesAny(toolName, decision.AllowedTools) {
			h.logger.Printf("mcp denied toolkit=%s method=%s tool=%s reason=tool_not_allowed", toolkit, env.Method, toolName)
			http.Error(w, "forbidden", http.StatusForbidden)
			return
		}
	}

	upstreamURL, err := validateUpstreamURL(decision.UpstreamURL)
	if err != nil {
		h.logger.Printf("mcp failed toolkit=%s method=%s status=502 reason=invalid_upstream_url", toolkit, env.Method)
		http.Error(w, "bad gateway", http.StatusBadGateway)
		return
	}

	upstreamReq, err := http.NewRequestWithContext(r.Context(), http.MethodPost, upstreamURL.String(), bytes.NewReader(rawBody))
	if err != nil {
		h.logger.Printf("mcp failed toolkit=%s method=%s status=502 reason=build_request", toolkit, env.Method)
		http.Error(w, "bad gateway", http.StatusBadGateway)
		return
	}
	upstreamReq.ContentLength = int64(len(rawBody))

	copySafeHeaders(upstreamReq.Header, r.Header)
	upstreamReq.Header.Del("Authorization")
	upstreamReq.Header.Del("Proxy-Authorization")
	if upstreamReq.Header.Get("Content-Type") == "" {
		upstreamReq.Header.Set("Content-Type", "application/json")
	}
	upstreamReq.Header.Set("Accept", "application/json, text/event-stream")
	if strings.TrimSpace(decision.Authorization) != "" {
		upstreamReq.Header.Set("Authorization", decision.Authorization)
	}

	resp, err := h.upstreamClient.Do(upstreamReq)
	if err != nil {
		h.logger.Printf("mcp failed toolkit=%s method=%s status=502 reason=upstream_unreachable", toolkit, env.Method)
		http.Error(w, "bad gateway", http.StatusBadGateway)
		return
	}
	defer resp.Body.Close()

	if env.Method == "tools/list" && resp.StatusCode == http.StatusOK {
		h.writeFilteredToolsList(w, resp, toolkit, decision.AllowedTools, decision.ForbiddenTools)
		return
	}

	copySafeHeaders(w.Header(), resp.Header)
	w.WriteHeader(resp.StatusCode)
	_, _ = io.Copy(w, resp.Body)
	h.logger.Printf("mcp forwarded toolkit=%s method=%s status=%d", toolkit, env.Method, resp.StatusCode)
}

func (h *handler) writeFilteredToolsList(w http.ResponseWriter, resp *http.Response, toolkit string, allowed, forbidden []string) {
	body, err := io.ReadAll(io.LimitReader(resp.Body, maxToolsListLen+1))
	if err != nil || len(body) > maxToolsListLen {
		h.logger.Printf("mcp failed toolkit=%s method=tools/list status=502 reason=upstream_read_error", toolkit)
		http.Error(w, "bad gateway", http.StatusBadGateway)
		return
	}

	contentType := strings.ToLower(resp.Header.Get("Content-Type"))
	var filtered []byte
	if strings.Contains(contentType, "text/event-stream") {
		filtered, err = filterToolsListSSE(body, allowed, forbidden)
	} else {
		filtered, err = filterToolsListJSON(body, allowed, forbidden)
	}
	if err != nil {
		h.logger.Printf("mcp failed toolkit=%s method=tools/list status=502 reason=filter_error", toolkit)
		http.Error(w, "bad gateway", http.StatusBadGateway)
		return
	}

	copySafeHeaders(w.Header(), resp.Header)
	w.Header().Del("Content-Length")
	w.Header().Set("Content-Length", strconv.Itoa(len(filtered)))
	w.WriteHeader(resp.StatusCode)
	_, _ = w.Write(filtered)
	h.logger.Printf("mcp forwarded toolkit=%s method=tools/list status=%d", toolkit, resp.StatusCode)
}

func filterToolsListJSON(raw []byte, allowed, forbidden []string) ([]byte, error) {
	var msg map[string]json.RawMessage
	if err := json.Unmarshal(raw, &msg); err != nil {
		return nil, err
	}
	resultRaw, hasResult := msg["result"]
	if !hasResult {
		return raw, nil
	}

	var result map[string]json.RawMessage
	if err := json.Unmarshal(resultRaw, &result); err != nil {
		return nil, err
	}
	toolsRaw, hasTools := result["tools"]
	if !hasTools {
		return raw, nil
	}

	var tools []json.RawMessage
	if err := json.Unmarshal(toolsRaw, &tools); err != nil {
		return nil, err
	}

	kept := make([]json.RawMessage, 0, len(tools))
	for _, toolRaw := range tools {
		var meta struct {
			Name string `json:"name"`
		}
		if err := json.Unmarshal(toolRaw, &meta); err != nil || strings.TrimSpace(meta.Name) == "" {
			continue
		}
		if isToolPermitted(meta.Name, allowed, forbidden) {
			kept = append(kept, toolRaw)
		}
	}

	encodedTools, err := json.Marshal(kept)
	if err != nil {
		return nil, err
	}
	result["tools"] = encodedTools
	encodedResult, err := json.Marshal(result)
	if err != nil {
		return nil, err
	}
	msg["result"] = encodedResult
	return json.Marshal(msg)
}

func filterToolsListSSE(raw []byte, allowed, forbidden []string) ([]byte, error) {
	var out bytes.Buffer
	scanner := bufio.NewScanner(bytes.NewReader(raw))
	scanner.Buffer(make([]byte, 64<<10), maxToolsListLen)
	for scanner.Scan() {
		line := scanner.Text()
		if strings.HasPrefix(line, "data:") {
			payload := strings.TrimSpace(strings.TrimPrefix(line, "data:"))
			if strings.HasPrefix(payload, "{") {
				filtered, err := filterToolsListJSON([]byte(payload), allowed, forbidden)
				if err != nil {
					return nil, err
				}
				out.WriteString("data: ")
				out.Write(filtered)
				out.WriteByte('\n')
				continue
			}
		}
		out.WriteString(line)
		out.WriteByte('\n')
	}
	if err := scanner.Err(); err != nil {
		return nil, err
	}
	return out.Bytes(), nil
}

func isToolPermitted(name string, allowed, forbidden []string) bool {
	if len(allowed) == 0 {
		return false
	}
	if matchesAny(name, forbidden) {
		return false
	}
	return matchesAny(name, allowed)
}

func matchesAny(name string, patterns []string) bool {
	for _, pat := range patterns {
		if globMatch(pat, name) {
			return true
		}
	}
	return false
}

// globMatch matches name against pattern where '*' matches any sequence of
// runes (including '/') and '?' matches any single rune.
func globMatch(pattern, name string) bool {
	p := []rune(pattern)
	s := []rune(name)
	pi, si := 0, 0
	starIdx, matchIdx := -1, 0

	for si < len(s) {
		if pi < len(p) && (p[pi] == '?' || p[pi] == s[si]) {
			pi++
			si++
		} else if pi < len(p) && p[pi] == '*' {
			starIdx = pi
			matchIdx = si
			pi++
		} else if starIdx != -1 {
			pi = starIdx + 1
			matchIdx++
			si = matchIdx
		} else {
			return false
		}
	}

	for pi < len(p) && p[pi] == '*' {
		pi++
	}
	return pi == len(p)
}

func extractToolkit(reqPath string) (string, bool) {
	if !strings.HasPrefix(reqPath, "/mcp/") {
		return "", false
	}
	toolkit := strings.TrimPrefix(reqPath, "/mcp/")
	if toolkit == "" || strings.Contains(toolkit, "/") {
		return "", false
	}
	if !isSafeSlug(toolkit) {
		return "", false
	}
	return toolkit, true
}

func isSafeSlug(s string) bool {
	if len(s) == 0 || len(s) > 128 {
		return false
	}
	for i := 0; i < len(s); i++ {
		c := s[i]
		isAlnum := (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9')
		isSep := c == '-' || c == '_' || c == '.'
		if i == 0 && !isAlnum {
			return false
		}
		if !isAlnum && !isSep {
			return false
		}
	}
	return true
}

func extractMCPToken(header string) (string, bool) {
	if header == "" {
		return "", false
	}
	parts := strings.SplitN(strings.TrimSpace(header), " ", 2)
	if len(parts) != 2 {
		return "", false
	}
	if !strings.EqualFold(parts[0], "bearer") {
		return "", false
	}
	token := strings.TrimSpace(parts[1])
	if !strings.HasPrefix(token, mcpTokenPrefix) || len(token) <= len(mcpTokenPrefix) {
		return "", false
	}
	if strings.ContainsAny(token, " \t\r\n") {
		return "", false
	}
	return token, true
}

func validateUpstreamURL(raw string) (*url.URL, error) {
	parsed, err := url.Parse(strings.TrimSpace(raw))
	if err != nil || (parsed.Scheme != "http" && parsed.Scheme != "https") || parsed.Host == "" {
		return nil, errors.New("invalid upstream URL")
	}
	return parsed, nil
}

func (h *handler) authorizeWithBroker(ctx context.Context, authReq brokerAuthorizeRequest) (brokerAuthorizeResponse, int, error) {
	payload, err := json.Marshal(authReq)
	if err != nil {
		return brokerAuthorizeResponse{}, http.StatusBadGateway, errors.New("marshal_error")
	}

	req, err := http.NewRequestWithContext(ctx, http.MethodPost, h.brokerEndpoint, bytes.NewReader(payload))
	if err != nil {
		return brokerAuthorizeResponse{}, http.StatusBadGateway, errors.New("broker_request_error")
	}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("Accept", "application/json")
	req.Header.Set("Authorization", "Bearer "+h.brokerToken)

	resp, err := h.brokerClient.Do(req)
	if err != nil {
		return brokerAuthorizeResponse{}, http.StatusBadGateway, errors.New("broker_unreachable")
	}
	defer resp.Body.Close()

	body, err := io.ReadAll(io.LimitReader(resp.Body, maxBrokerRespLen))
	if err != nil {
		return brokerAuthorizeResponse{}, http.StatusBadGateway, errors.New("broker_read_error")
	}

	if resp.StatusCode == http.StatusUnauthorized || resp.StatusCode == http.StatusForbidden {
		return brokerAuthorizeResponse{}, http.StatusForbidden, errors.New("broker_refused")
	}
	if resp.StatusCode != http.StatusOK {
		return brokerAuthorizeResponse{}, http.StatusBadGateway, fmt.Errorf("broker_http_%d", resp.StatusCode)
	}

	var parsed brokerAuthorizeResponse
	if err := json.Unmarshal(body, &parsed); err != nil {
		return brokerAuthorizeResponse{}, http.StatusBadGateway, errors.New("broker_invalid_json")
	}
	if !parsed.Authorized || strings.TrimSpace(parsed.UpstreamURL) == "" {
		return brokerAuthorizeResponse{}, http.StatusForbidden, errors.New("broker_unauthorized")
	}

	return parsed, http.StatusOK, nil
}

func copySafeHeaders(dst, src http.Header) {
	connectionTokens := map[string]struct{}{}
	for _, val := range src.Values("Connection") {
		for _, token := range strings.Split(val, ",") {
			if t := http.CanonicalHeaderKey(strings.TrimSpace(token)); t != "" {
				connectionTokens[t] = struct{}{}
			}
		}
	}

	for key, values := range src {
		canon := http.CanonicalHeaderKey(key)
		if _, skip := hopByHopHeaders[canon]; skip {
			continue
		}
		if _, skip := connectionTokens[canon]; skip {
			continue
		}
		for _, v := range values {
			dst.Add(key, v)
		}
	}
}
