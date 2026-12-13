package tunnel

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"strings"
	"time"
	"unicode/utf8"
)

const (
	maxLeaseBytes = 8192
	maxPulseBytes = 4096
)

var errInvalidToken = errors.New("invalid preview token")

type leaseClaims struct {
	ID      string
	Issued  int64
	Expires int64
}

func verifyLease(token string, key ed25519.PublicKey, host string, now time.Time) (leaseClaims, error) {
	fields, err := verifyToken(token, key, "ap-preview+jwt", maxLeaseBytes)
	if err != nil {
		return leaseClaims{}, err
	}
	var id, placement, session, aud, audience, project, compartment string
	var port, iat, exp int64
	if !fields.into(map[string]any{
		"aud": &aud, "jti": &id, "sub": &placement, "session_id": &session,
		"project": &project, "compartment": &compartment, "port": &port,
		"audience": &audience, "iat": &iat, "exp": &exp,
	}) || aud != host || audience != "operator" || !validID(id) || !validID(placement) || !validID(session) ||
		!validScope(project) || !validScope(compartment) || port < 1024 || port > 65535 {
		return leaseClaims{}, errInvalidToken
	}
	return leaseClaims{ID: id, Issued: iat, Expires: exp}, lifetime(now, iat, exp, 3600)
}

func verifyPulse(token string, key ed25519.PublicKey, host, lease string, claims leaseClaims, now time.Time) (time.Time, error) {
	fields, err := verifyToken(token, key, "ap-preview-pulse+jwt", maxPulseBytes)
	if err != nil {
		return time.Time{}, err
	}
	var aud, id, digest string
	var iat, exp int64
	hash := sha256.Sum256([]byte(lease))
	if !fields.into(map[string]any{
		"aud": &aud, "sub": &id, "lease_sha256": &digest, "iat": &iat, "exp": &exp,
	}) || aud != host || id != claims.ID || digest != hex.EncodeToString(hash[:]) ||
		iat < claims.Issued || exp > claims.Expires {
		return time.Time{}, errInvalidToken
	}
	return time.Unix(exp, 0), lifetime(now, iat, exp, 15)
}

type pendingIssue int64

func (pendingIssue) Error() string { return "preview token not yet valid" }

func lifetime(now time.Time, iat, exp, max int64) error {
	if iat < 0 || exp <= iat || exp-iat > max || now.Unix() >= exp || iat > now.Unix()+2 {
		return errInvalidToken
	}
	if iat > now.Unix() {
		return pendingIssue(iat)
	}
	return nil
}

func verifyCurrent[T any](ctx context.Context, verify func(time.Time) (T, error)) (T, error) {
	value, err := verify(time.Now())
	if issue, ok := err.(pendingIssue); ok {
		select {
		case <-ctx.Done():
			return value, ctx.Err()
		case <-time.After(time.Until(time.Unix(int64(issue), 0))):
		}
		value, err = verify(time.Now())
	}
	if ctx.Err() != nil {
		return value, ctx.Err()
	}
	return value, err
}

func validID(id string) bool {
	if len(id) != 32 {
		return false
	}
	for _, b := range []byte(id) {
		if !(b >= '0' && b <= '9' || b >= 'a' && b <= 'f') {
			return false
		}
	}
	return true
}

func validScope(s string) bool {
	return strings.TrimSpace(s) != "" && len(s) <= 256
}

func verifyToken(token string, key ed25519.PublicKey, typ string, limit int) (jsonFields, error) {
	if len(token) == 0 || len(token) > limit {
		return nil, errInvalidToken
	}
	for i := range len(token) {
		c := token[i]
		if !(c >= 'A' && c <= 'Z' || c >= 'a' && c <= 'z' || c >= '0' && c <= '9' || c == '-' || c == '_' || c == '.') {
			return nil, errInvalidToken
		}
	}
	lastDot := strings.LastIndexByte(token, '.')
	if lastDot < 0 {
		return nil, errInvalidToken
	}
	message, signature := token[:lastDot], token[lastDot+1:]
	headerPart, payloadPart, ok := strings.Cut(message, ".")
	if !ok {
		return nil, errInvalidToken
	}
	decode := base64.RawURLEncoding.Strict().DecodeString
	sig, err := decode(signature)
	if err != nil || !ed25519.Verify(key, []byte(message), sig) {
		return nil, errInvalidToken
	}
	headerJSON, err := decode(headerPart)
	if err != nil {
		return nil, errInvalidToken
	}
	header, err := parseFields(headerJSON)
	var alg, gotType string
	if err != nil || !header.into(map[string]any{"alg": &alg, "typ": &gotType}) || alg != "EdDSA" || gotType != typ {
		return nil, errInvalidToken
	}
	payloadJSON, err := decode(payloadPart)
	if err != nil {
		return nil, errInvalidToken
	}
	return parseFields(payloadJSON)
}

type jsonFields map[string]json.RawMessage

func parseFields(data []byte) (jsonFields, error) {
	if !utf8.Valid(data) {
		return nil, errInvalidToken
	}
	d := json.NewDecoder(bytes.NewReader(data))
	if tok, err := d.Token(); err != nil || tok != json.Delim('{') {
		return nil, errInvalidToken
	}
	fields := make(jsonFields)
	for d.More() {
		tok, err := d.Token()
		name, ok := tok.(string)
		if err != nil || !ok {
			return nil, errInvalidToken
		}
		if _, duplicate := fields[name]; duplicate {
			return nil, errInvalidToken
		}
		var raw json.RawMessage
		if err := d.Decode(&raw); err != nil {
			return nil, errInvalidToken
		}
		fields[name] = raw
	}
	if tok, err := d.Token(); err != nil || tok != json.Delim('}') {
		return nil, errInvalidToken
	}
	if _, err := d.Token(); err != io.EOF {
		return nil, errInvalidToken
	}
	return fields, nil
}

func (f jsonFields) into(wanted map[string]any) bool {
	if len(f) != len(wanted) {
		return false
	}
	for name, dest := range wanted {
		raw, ok := f[name]
		if !ok || bytes.Equal(raw, []byte("null")) || json.Unmarshal(raw, dest) != nil {
			return false
		}
	}
	return true
}
