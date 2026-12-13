package tunnel

import (
	"context"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"sync"
	"time"
)

// Dial opens one HTTP/1 byte stream. ctx limits setup, not the returned connection's lifetime.
func (r *Registry) Dial(ctx context.Context, previewID string) (net.Conn, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	r.mu.Lock()
	rt := r.routes[previewID]
	r.mu.Unlock()
	if rt == nil || rt.ctx.Err() != nil {
		return nil, ErrRouteUnavailable
	}

	select {
	case rt.streams <- struct{}{}:
	default:
		return nil, ErrStreamLimit
	}
	openCtx, endOpen := context.WithTimeout(ctx, streamTimeout)
	defer endOpen()
	select {
	case <-openCtx.Done():
		<-rt.streams
		return nil, openCtx.Err()
	case <-rt.ctx.Done():
		<-rt.streams
		return nil, context.Cause(rt.ctx)
	case <-rt.ready:
		return rt.dial(openCtx)
	}
}

func (rt *route) dial(openCtx context.Context) (net.Conn, error) {
	streamCtx, cancel := context.WithCancelCause(rt.ctx)
	stopOpen := context.AfterFunc(openCtx, func() { cancel(openCtx.Err()) })
	defer stopOpen()

	// Separate pipes preserve independent read/write deadlines and let either side be interrupted.
	upReader, upWriter := net.Pipe()
	downReader, downWriter := net.Pipe()
	s := &stream{
		route: rt, cancel: cancel, finished: make(chan struct{}),
		upReader: upReader, upWriter: upWriter, downReader: downReader, downWriter: downWriter,
	}
	request, err := http.NewRequestWithContext(streamCtx, http.MethodPost, "https://"+serverName+"/v1/stream", upReader)
	if err != nil {
		s.finish(err)
		return nil, err
	}
	response, err := rt.client.RoundTrip(request)
	if err != nil {
		if cause := context.Cause(streamCtx); cause != nil {
			err = cause
		}
		s.finish(err)
		return nil, fmt.Errorf("open preview stream: %w", err)
	}
	if !stopOpen() || openCtx.Err() != nil || streamCtx.Err() != nil {
		err := openCtx.Err()
		if err == nil {
			err = context.Cause(streamCtx)
		}
		s.finish(err)
		response.Body.Close()
		return nil, err
	}
	if response.StatusCode != http.StatusOK {
		err := fmt.Errorf("open preview stream: unexpected HTTP/2 status %d", response.StatusCode)
		s.finish(err)
		response.Body.Close()
		return nil, err
	}

	stopStream := context.AfterFunc(streamCtx, func() { s.finish(context.Cause(streamCtx)) })
	go func() {
		_, err := io.Copy(downWriter, response.Body)
		stopStream()
		s.finish(err)
		response.Body.Close()
	}()
	return s, nil
}

type stream struct {
	route      *route
	cancel     context.CancelCauseFunc
	upReader   net.Conn
	upWriter   net.Conn
	downReader net.Conn
	downWriter net.Conn

	once     sync.Once
	finished chan struct{}
	err      error
}

func (s *stream) finish(err error) {
	s.once.Do(func() {
		s.err = err
		close(s.finished)
		s.cancel(err)
		s.downWriter.Close()
		s.upWriter.Close()
		s.upReader.Close()
		<-s.route.streams
	})
}

func (s *stream) terminalError(fallback error) error {
	if cause := context.Cause(s.route.ctx); cause != nil {
		return cause
	}
	select {
	case <-s.finished:
		if s.err != nil {
			return s.err
		}
	default:
	}
	return fallback
}

func (s *stream) Read(p []byte) (int, error) {
	if cause := context.Cause(s.route.ctx); cause != nil {
		return 0, cause
	}
	n, err := s.downReader.Read(p)
	if err == io.EOF {
		err = s.terminalError(err)
	}
	return n, err
}

func (s *stream) Write(p []byte) (int, error) {
	if cause := context.Cause(s.route.ctx); cause != nil {
		return 0, cause
	}
	n, err := s.upWriter.Write(p)
	if errors.Is(err, io.ErrClosedPipe) {
		err = s.terminalError(net.ErrClosed)
	}
	return n, err
}

func (s *stream) Close() error {
	s.finish(net.ErrClosed)
	return nil
}

func (s *stream) LocalAddr() net.Addr  { return s.route.conn.LocalAddr() }
func (s *stream) RemoteAddr() net.Addr { return s.route.conn.RemoteAddr() }

func (s *stream) SetDeadline(t time.Time) error {
	return errors.Join(s.SetReadDeadline(t), s.SetWriteDeadline(t))
}

func (s *stream) SetReadDeadline(t time.Time) error  { return s.downReader.SetReadDeadline(t) }
func (s *stream) SetWriteDeadline(t time.Time) error { return s.upWriter.SetWriteDeadline(t) }
