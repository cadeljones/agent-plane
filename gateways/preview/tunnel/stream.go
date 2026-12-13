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

func (r *Registry) Dial(ctx context.Context, previewID string) (net.Conn, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	r.mu.Lock()
	rt := r.routes[previewID]
	r.mu.Unlock()
	if rt == nil {
		return nil, ErrRouteUnavailable
	}
	return rt.open(ctx)
}

func (rt *route) open(ctx context.Context) (net.Conn, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if err := rt.availability(); err != nil {
		return nil, err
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
	if err := rt.availability(); err != nil {
		<-rt.streams
		return nil, err
	}
	streamCtx, cancel := context.WithCancelCause(rt.ctx)
	stopOpen := context.AfterFunc(openCtx, func() { cancel(openCtx.Err()) })
	defer stopOpen()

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
	s.responseBody = response.Body
	stopOpen()
	if err := openCtx.Err(); err != nil {
		s.finish(err)
		return nil, err
	}
	if err := rt.availability(); err != nil {
		s.finish(err)
		return nil, err
	}
	if response.StatusCode != http.StatusOK {
		err := fmt.Errorf("open preview stream: unexpected HTTP/2 status %d", response.StatusCode)
		s.finish(err)
		return nil, err
	}

	stopStream := context.AfterFunc(streamCtx, func() { s.finish(context.Cause(streamCtx)) })
	go func() {
		_, err := io.Copy(downWriter, response.Body)
		stopStream()
		s.finish(err)
	}()
	return s, nil
}

type stream struct {
	route        *route
	cancel       context.CancelCauseFunc
	upReader     net.Conn
	upWriter     net.Conn
	downReader   net.Conn
	downWriter   net.Conn
	responseBody io.ReadCloser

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
		if s.responseBody != nil {
			s.responseBody.Close()
		}
		<-s.route.streams
	})
}

func (s *stream) terminalError(fallback error) error {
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
	if err := s.route.availability(); err != nil {
		return 0, err
	}
	n, err := s.downReader.Read(p)
	if cause := s.route.availability(); cause != nil {
		return 0, cause
	}
	if err == io.EOF {
		err = s.terminalError(err)
	}
	return n, err
}

func (s *stream) Write(p []byte) (int, error) {
	if err := s.route.availability(); err != nil {
		return 0, err
	}
	n, err := s.upWriter.Write(p)
	if cause := s.route.availability(); cause != nil {
		return n, cause
	}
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
