package tunnel

import (
	"crypto/ed25519"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"strings"
	"testing"
	"time"
)

func TestVerifyLeaseRejectsNonExactTokens(t *testing.T) {
	pub, key, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	now := time.Unix(5000, 0)
	valid := leaseFields(4999, 5100)
	token := signedJSON(t, key, "ap-preview+jwt", valid)
	if claims, err := verifyLease(token, pub, testHost, now); err != nil || claims.ID != testID {
		t.Fatalf("valid lease = %+v, %v", claims, err)
	}
	reject := func(t *testing.T, token string) {
		t.Helper()
		if _, err := verifyLease(token, pub, testHost, now); err == nil {
			t.Fatal("invalid lease accepted")
		}
	}
	for name, mutate := range map[string]func(map[string]any){
		"host":          func(m map[string]any) { m["aud"] = "another-host" },
		"case variant":  func(m map[string]any) { m["Aud"] = m["aud"]; delete(m, "aud") },
		"extra claim":   func(m map[string]any) { m["scope"] = "report" },
		"numeric ID":    func(m map[string]any) { m["jti"] = 1024 },
		"uppercase ID":  func(m map[string]any) { m["jti"] = strings.ToUpper(testID) },
		"placement ID":  func(m map[string]any) { m["sub"] = "1234" },
		"null session":  func(m map[string]any) { m["session_id"] = nil },
		"missing scope": func(m map[string]any) { delete(m, "project") },
		"blank scope":   func(m map[string]any) { m["compartment"] = " " },
		"low port":      func(m map[string]any) { m["port"] = 80 },
		"high port":     func(m map[string]any) { m["port"] = 65536 },
		"decimal port":  func(m map[string]any) { m["port"] = json.Number("3000.0") },
		"audience":      func(m map[string]any) { m["audience"] = "public" },
		"future issue":  func(m map[string]any) { m["iat"] = 5001 },
		"long lifetime": func(m map[string]any) { m["exp"] = 8600 },
	} {
		t.Run(name, func(t *testing.T) {
			fields := leaseFields(4999, 5100)
			mutate(fields)
			reject(t, signedJSON(t, key, "ap-preview+jwt", fields))
		})
	}
	body, err := json.Marshal(valid)
	if err != nil {
		t.Fatal(err)
	}
	for name, token := range map[string]string{
		"duplicate claim": signedRaw(key, `{"alg":"EdDSA","typ":"ap-preview+jwt"}`, `{"aud":"lab",`+string(body[1:])),
		"extra header":    signedRaw(key, `{"alg":"EdDSA","typ":"ap-preview+jwt","kid":"other"}`, string(body)),
		"wrong alg":       signedRaw(key, `{"alg":"none","typ":"ap-preview+jwt"}`, string(body)),
		"wrong type":      signedJSON(t, key, "ap-preview-pulse+jwt", valid),
		"trailing data":   signedRaw(key, `{"alg":"EdDSA","typ":"ap-preview+jwt"}`, string(body)+" true"),
		"newline":         token + "\n",
		"padding":         token + "=",
		"oversize":        strings.Repeat("a", maxLeaseBytes+1),
	} {
		t.Run(name, func(t *testing.T) { reject(t, token) })
	}
	otherPub, _, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := verifyLease(token, otherPub, testHost, now); err == nil {
		t.Fatal("lease signed by a different key accepted")
	}
}

func TestVerifyPulseBindsExactLeaseAndLifetime(t *testing.T) {
	pub, key, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	now := time.Unix(5000, 0)
	lease := signedJSON(t, key, "ap-preview+jwt", leaseFields(4998, 5010))
	claims, err := verifyLease(lease, pub, testHost, now)
	if err != nil {
		t.Fatal(err)
	}
	digest := sha256.Sum256([]byte(lease))
	pulse := func(host, id, hash string, iat, exp int64) string {
		return signedJSON(t, key, "ap-preview-pulse+jwt", map[string]any{
			"aud": host, "sub": id, "lease_sha256": hash, "iat": iat, "exp": exp,
		})
	}
	hash := hex.EncodeToString(digest[:])
	valid := pulse(testHost, testID, hash, 4999, 5010)
	if until, err := verifyPulse(valid, pub, testHost, lease, claims, now); err != nil || until.Unix() != 5010 {
		t.Fatalf("valid pulse = %v, %v", until, err)
	}
	otherLease := signedJSON(t, key, "ap-preview+jwt", leaseFields(4999, 5010))
	if _, err := verifyPulse(valid, pub, testHost, otherLease, claims, now); err == nil {
		t.Fatal("pulse accepted on different compact lease for the same preview")
	}
	for name, token := range map[string]string{
		"wrong host":         pulse("elsewhere", testID, hash, 4999, 5010),
		"wrong preview":      pulse(testHost, strings.Repeat("c", 32), hash, 4999, 5010),
		"uppercase hash":     pulse(testHost, testID, strings.ToUpper(hash), 4999, 5010),
		"before lease":       pulse(testHost, testID, hash, 4997, 5010),
		"after lease":        pulse(testHost, testID, hash, 4999, 5011),
		"expired":            pulse(testHost, testID, hash, 4999, 5000),
		"over pulse maximum": pulse(testHost, testID, hash, 5000, 5016),
	} {
		t.Run(name, func(t *testing.T) {
			wideClaims := claims
			if name == "over pulse maximum" {
				wideClaims.Expires = 5100
			}
			if _, err := verifyPulse(token, pub, testHost, lease, wideClaims, now); err == nil {
				t.Fatal("invalid pulse accepted")
			}
		})
	}
}
