package main

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"encoding/pem"
	"errors"
	"flag"
	"io"
	"log"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"time"

	"github.com/speedshop/agent-plane/gateways/preview/tunnel"
)

type settings struct {
	Origin string `json:"origin"`
	HostID string `json:"host_id"`
	Token  string `json:"token"`
}

func main() {
	config := flag.String("config", "/config", "preview configuration directory")
	dir := flag.String("sockets", "/tmp", "private socket directory")
	flag.Parse()
	if err := run(*config, *dir); err != nil {
		log.Fatal(err)
	}
}

func run(config, dir string) error {
	var cfg settings
	raw, err := os.ReadFile(filepath.Join(config, "settings.json"))
	if err != nil {
		return err
	}
	if json.Unmarshal(raw, &cfg) != nil || !regexp.MustCompile("^[a-f0-9]{64}$").MatchString(cfg.Token) {
		return errors.New("invalid preview settings")
	}
	gateway, err := tls.LoadX509KeyPair(filepath.Join(config, "server.pem"), filepath.Join(config, "server.key"))
	if err != nil {
		return err
	}
	runtime, err := decodePEM(filepath.Join(config, "client.pem"), "CERTIFICATE")
	if err != nil {
		return err
	}
	leaf, err := x509.ParseCertificate(runtime)
	if err != nil {
		return err
	}
	broker, err := publicKey(filepath.Join(config, "broker.pem"))
	if err != nil {
		return err
	}
	operator, err := publicKey(filepath.Join(config, "operator.pem"))
	if err != nil {
		return err
	}
	if bytes.Equal(broker, operator) {
		return errors.New("broker and operator keys must differ")
	}

	registry, err := tunnel.NewRegistry(tunnel.Config{RuntimeLeaf: leaf, GatewayCertificate: gateway, BrokerPublicKey: broker,
		HostID: cfg.HostID, Pulse: pulser(filepath.Join(dir, "broker.sock"), cfg.Token)})
	if err != nil {
		return err
	}
	defer registry.Close()
	handler, err := newBrowser(cfg.Origin, operator, registry)
	if err != nil {
		return err
	}
	private, err := net.Listen("unix", filepath.Join(dir, "preview.sock"))
	if err != nil {
		return err
	}
	defer private.Close()
	ingress, err := net.Listen("unix", filepath.Join(dir, "browser.sock"))
	if err != nil {
		return err
	}
	defer ingress.Close()
	server := &http.Server{Handler: handler, ReadHeaderTimeout: 5 * time.Second, ReadTimeout: 60 * time.Second,
		IdleTimeout: 30 * time.Second, MaxHeaderBytes: 32 << 10}
	defer server.Close()
	stopped := make(chan error, 2)
	go func() { stopped <- registry.Serve(private) }()
	go func() { stopped <- server.Serve(ingress) }()
	return <-stopped
}

func decodePEM(path, kind string) ([]byte, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return nil, err
	}
	block, rest := pem.Decode(data)
	if block == nil || block.Type != kind || len(bytes.TrimSpace(rest)) > 0 {
		return nil, errors.New("invalid preview PEM file")
	}
	return block.Bytes, nil
}

func publicKey(path string) (ed25519.PublicKey, error) {
	data, err := decodePEM(path, "PUBLIC KEY")
	if err != nil {
		return nil, err
	}
	key, err := x509.ParsePKIXPublicKey(data)
	if err != nil {
		return nil, err
	}
	public, ok := key.(ed25519.PublicKey)
	if !ok {
		return nil, errors.New("expected an Ed25519 public key")
	}
	return public, nil
}

func pulser(socket, token string) func(context.Context, string) (string, error) {
	transport := &http.Transport{
		DisableCompression: true, DisableKeepAlives: true, MaxResponseHeaderBytes: 16384, ResponseHeaderTimeout: 3 * time.Second,
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			return (&net.Dialer{}).DialContext(ctx, "unix", socket)
		},
	}
	return func(ctx context.Context, lease string) (string, error) {
		payload, err := json.Marshal(map[string]string{"lease": lease})
		if err != nil {
			return "", err
		}
		req, err := http.NewRequestWithContext(ctx, http.MethodPost, "http://localhost/v1/previews/pulse", bytes.NewReader(payload))
		if err != nil {
			return "", err
		}
		req.Header.Set("Authorization", "Bearer "+token)
		req.Header.Set("Content-Type", "application/json")
		response, err := transport.RoundTrip(req)
		if err != nil {
			return "", err
		}
		defer response.Body.Close()
		if response.StatusCode != http.StatusOK {
			return "", errors.New("preview not authorized")
		}
		data, err := io.ReadAll(io.LimitReader(response.Body, 8193))
		if err != nil {
			return "", err
		}
		var answer struct {
			Pulse string `json:"pulse"`
		}
		if len(data) > 8192 || json.Unmarshal(data, &answer) != nil || answer.Pulse == "" {
			return "", errors.New("invalid preview pulse reply")
		}
		return answer.Pulse, nil
	}
}
