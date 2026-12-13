use super::{Dispatcher, DispatcherError, MAX_POLL_RETRIES, read_json};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::json;
use std::{
    io::{self, IsTerminal, Write},
    mem::MaybeUninit,
    ptr,
    sync::{
        atomic::{AtomicI32, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

const INPUT_BYTES: usize = 8192;
const FRAME_BYTES: u64 = 64 * 1024;
const OUTPUT_BYTES: usize = 32768;
const REQUEST_LIMIT: Duration = Duration::from_secs(10);
const DETACH: u8 = 0x1d;
const STDIN: libc::c_int = libc::STDIN_FILENO;
static INTERRUPTED: AtomicI32 = AtomicI32::new(0);

pub(super) fn require_terminal() -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "tui requires terminal stdin and stdout; use --interface rpc for pi or --interface stream-json for claude with redirection"
    );
    Ok(())
}

extern "C" fn interrupt(signal: libc::c_int) {
    INTERRUPTED.store(signal, Ordering::Relaxed);
}

struct RawTerminal {
    original: libc::termios,
    handlers: Vec<(libc::c_int, libc::sigaction)>,
    raw: bool,
}

impl RawTerminal {
    fn open() -> Result<Self> {
        require_terminal()?;
        let mut original = MaybeUninit::uninit();
        cvt(unsafe { libc::tcgetattr(STDIN, original.as_mut_ptr()) })
            .context("reading terminal mode")?;
        let original = unsafe { original.assume_init() };
        let mut terminal = Self {
            original,
            handlers: Vec::with_capacity(4),
            raw: false,
        };
        let mut handler: libc::sigaction = unsafe { std::mem::zeroed() };
        handler.sa_sigaction = interrupt as *const () as libc::sighandler_t;
        unsafe { libc::sigemptyset(&mut handler.sa_mask) };
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
            let mut previous = MaybeUninit::uninit();
            cvt(unsafe { libc::sigaction(signal, &handler, previous.as_mut_ptr()) })
                .context("setting terminal signal handler")?;
            terminal
                .handlers
                .push((signal, unsafe { previous.assume_init() }));
        }
        let mut raw = original;
        unsafe { libc::cfmakeraw(&mut raw) };
        cvt(unsafe { libc::tcsetattr(STDIN, libc::TCSANOW, &raw) })
            .context("setting raw terminal mode")?;
        terminal.raw = true;
        Ok(terminal)
    }
}

impl Drop for RawTerminal {
    fn drop(&mut self) {
        if self.raw {
            while unsafe { libc::tcsetattr(STDIN, libc::TCSAFLUSH, &self.original) } == -1
                && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
            {}
            let mut stdout = io::stdout().lock();
            let _ = stdout.write_all(b"\x1b[?1049l\x1b[?25h\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\x1b[0m");
            let _ = stdout.flush();
        }
        for (signal, handler) in self.handlers.iter().rev() {
            unsafe { libc::sigaction(*signal, handler, ptr::null_mut()) };
        }
    }
}

fn cvt(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

fn read_input(buffer: &mut [u8], stdin_open: bool) -> io::Result<Option<usize>> {
    let mut descriptor = libc::pollfd {
        fd: if stdin_open { STDIN } else { -1 },
        events: libc::POLLIN,
        revents: 0,
    };
    match cvt(unsafe { libc::poll(&mut descriptor, 1, 20) }) {
        Ok(0) => return Ok(None),
        Ok(_) => (),
        Err(error) if error.kind() == io::ErrorKind::Interrupted => return Ok(None),
        Err(error) => return Err(error),
    }
    let count = unsafe { libc::read(STDIN, buffer.as_mut_ptr().cast(), buffer.len()) };
    if count >= 0 {
        Ok(Some(count as usize))
    } else {
        let error = io::Error::last_os_error();
        match error.kind() {
            io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock => Ok(None),
            _ => Err(error),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireFrame {
    offset: u64,
    data: String,
    closed: bool,
}

struct Frame {
    start: u64,
    end: u64,
    data: Vec<u8>,
    closed: bool,
}

type Exchange = std::result::Result<Frame, DispatcherError>;

#[derive(Clone)]
struct Pane {
    dispatcher: Dispatcher,
    path: String,
    harness: String,
}

impl Pane {
    fn exchange(&self, offset: Option<u64>, input: &[u8], eof: bool) -> Exchange {
        let body = json!({ "harness_id": self.harness, "offset": offset, "input": URL_SAFE_NO_PAD.encode(input), "eof": eof });
        let response = self
            .dispatcher
            .post_with_timeout(&self.path, body.to_string(), REQUEST_LIMIT)
            .map_err(DispatcherError::Request)?;
        if !response.status().is_success() {
            return Err(DispatcherError::Status(response.status()));
        }
        let wire: WireFrame = read_json(response, FRAME_BYTES)?;
        let data = URL_SAFE_NO_PAD
            .decode(wire.data)
            .map_err(|_| DispatcherError::InvalidJson)?;
        let start = wire
            .offset
            .checked_sub(data.len() as u64)
            .ok_or(DispatcherError::InvalidJson)?;
        if data.len() > OUTPUT_BYTES || offset.is_some_and(|offset| offset != start) {
            return Err(DispatcherError::InvalidJson);
        }
        Ok(Frame {
            start,
            end: wire.offset,
            data,
            closed: wire.closed,
        })
    }
}

fn render(out: &mut impl Write, offset: &mut Option<u64>, frame: Frame) -> Result<bool> {
    let seen = offset.unwrap_or(frame.start);
    if frame.end < seen {
        return Ok(false);
    }
    ensure!(
        seen >= frame.start,
        "pane output history was lost; reconnect with ap resume"
    );
    out.write_all(&frame.data[(seen - frame.start) as usize..])?;
    out.flush()?;
    *offset = Some(frame.end);
    Ok(frame.closed)
}

pub(super) fn attach(
    dispatcher: Dispatcher,
    path: String,
    harness: String,
    tui: bool,
    launched: bool,
) -> Result<()> {
    let _terminal = if tui {
        Some(RawTerminal::open()?)
    } else {
        None
    };
    let pane = Pane {
        dispatcher,
        path,
        harness,
    };
    let poller = pane.clone();
    let (requests, offsets) = mpsc::channel();
    let (results, frames) = mpsc::channel();
    thread::Builder::new()
        .name("ap-pane-poll".into())
        .spawn(move || {
            for offset in offsets {
                if results.send(poller.exchange(offset, b"", false)).is_err() {
                    break;
                }
            }
        })?;
    let mut offset = None;
    let mut retries = 0;
    let mut buffer = [0; INPUT_BYTES];
    let mut stdin_open = true;
    let mut sent_input = false;
    let mut stdout = io::stdout().lock();
    requests.send(offset).context("starting pane poll")?;
    loop {
        let signal = INTERRUPTED.load(Ordering::Relaxed);
        ensure!(signal == 0, "pane detached after signal {signal}");
        match frames.try_recv() {
            Ok(Ok(frame)) => {
                if render(&mut stdout, &mut offset, frame)? {
                    return Ok(());
                }
                retries = 0;
                requests.send(offset).context("starting pane poll")?;
            }
            Ok(Err(error)) if error.is_retryable() && retries < MAX_POLL_RETRIES => {
                retries += 1;
                requests.send(offset).context("retrying pane poll")?;
            }
            Ok(Err(error)) => return Err(error.for_operation("pane poll")),
            Err(mpsc::TryRecvError::Empty) => (),
            Err(mpsc::TryRecvError::Disconnected) => bail!("pane poll stopped unexpectedly"),
        }

        let Some(count) = read_input(&mut buffer, stdin_open).context("reading pane input")? else {
            continue;
        };
        let detach = tui
            .then(|| buffer[..count].iter().position(|&byte| byte == DETACH))
            .flatten();
        let input = &buffer[..detach.unwrap_or(count)];
        let eof = count == 0 && !tui && (launched || sent_input);
        if count == 0 && tui {
            return Ok(());
        }
        if !input.is_empty() || eof {
            sent_input |= !input.is_empty();
            let frame = pane.exchange(offset, input, eof).map_err(|error| error.for_operation("pane input"))
                .context("pane input could not be confirmed and was not retried; reconnect with ap resume")?;
            if render(&mut stdout, &mut offset, frame)? {
                return Ok(());
            }
        }
        if detach.is_some() {
            return Ok(());
        }
        stdin_open = count != 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_does_not_repeat_bytes_from_an_overlapping_poll() {
        let frame = |start, data: &[u8], closed| Frame {
            start,
            end: start + data.len() as u64,
            data: data.to_vec(),
            closed,
        };
        let mut output = Vec::new();
        let mut offset = None;
        assert!(!render(&mut output, &mut offset, frame(10, b"abc", false)).unwrap());
        assert!(!render(&mut output, &mut offset, frame(10, b"ab", false)).unwrap());
        assert!(render(&mut output, &mut offset, frame(11, b"bcde", true)).unwrap());
        assert_eq!(output, b"abcde");
        assert_eq!(offset, Some(15));
        assert!(render(&mut output, &mut offset, frame(16, b"x", true)).is_err());
    }
}
