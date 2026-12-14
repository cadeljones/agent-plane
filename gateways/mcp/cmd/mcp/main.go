package main

import (
	"context"
	"log"
	"net"
	"net/http"
	"os"
	"os/signal"
	"strings"
	"syscall"
	"time"

	"github.com/speedshop/agent-plane/gateways/mcp"
)

func main() {
	listenAddr := strings.TrimSpace(os.Getenv("MCP_LISTEN_ADDR"))
	if listenAddr == "" {
		listenAddr = "127.0.0.1:8082"
	}

	h, err := mcp.NewHandler(mcp.Config{
		BrokerURL:   os.Getenv("MCP_BROKER_URL"),
		BrokerToken: os.Getenv("MCP_BROKER_TOKEN"),
	})
	if err != nil {
		log.Fatalf("mcp gateway configuration error: %v", err)
	}

	ln, err := listen(listenAddr)
	if err != nil {
		log.Fatalf("mcp gateway listen error: %v", err)
	}

	srv := &http.Server{
		Handler:           h,
		ReadHeaderTimeout: 10 * time.Second,
	}

	ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGINT, syscall.SIGTERM)
	defer stop()

	go func() {
		<-ctx.Done()
		shutdownCtx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		_ = srv.Shutdown(shutdownCtx)
	}()

	log.Printf("mcp gateway listening on %s", listenAddr)
	if err := srv.Serve(ln); err != nil && err != http.ErrServerClosed {
		log.Fatalf("mcp gateway serve error: %v", err)
	}
}

func listen(addr string) (net.Listener, error) {
	if strings.HasPrefix(addr, "unix://") {
		sock := strings.TrimPrefix(addr, "unix://")
		_ = os.Remove(sock)
		return net.Listen("unix", sock)
	}
	return net.Listen("tcp", addr)
}
