use crate::stream::ConsoleStreamType;
use parking_lot::Mutex;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::sleep;
use std::time::{Duration, Instant};

const FLUSH_INTERVAL: Duration = Duration::from_millis(100);

/// Wakes [`flush_on_write`] when there's something to flush.
#[derive(Clone)]
pub(crate) struct FlushWaker {
    /// Only changed while the buffer is locked.
    pub awake: Arc<AtomicBool>,
    pub sender: mpsc::Sender<bool>,
}

impl FlushWaker {
    pub fn wake(&self, buffer: &[u8]) {
        if !buffer.is_empty() && !self.awake.swap(true, Ordering::Relaxed) {
            let _ = self.sender.send(false);
        }
    }
}

pub struct ConsoleBuffer {
    buffer: Arc<Mutex<Vec<u8>>>,
    stream: ConsoleStreamType,
    waker: Option<FlushWaker>,
}

impl ConsoleBuffer {
    pub fn new(buffer: Arc<Mutex<Vec<u8>>>, stream: ConsoleStreamType) -> Self {
        Self {
            buffer,
            stream,
            waker: None,
        }
    }

    pub(crate) fn with_waker(mut self, waker: Option<FlushWaker>) -> Self {
        self.waker = waker;
        self
    }
}

impl Write for ConsoleBuffer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut buffer = self.buffer.lock();

        buffer.extend_from_slice(data);

        if let Some(waker) = &self.waker {
            waker.wake(&buffer);
        }

        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        flush(&mut self.buffer.lock(), self.stream)
    }
}

pub fn flush(buffer: &mut Vec<u8>, stream: ConsoleStreamType) -> io::Result<()> {
    if buffer.is_empty() {
        return Ok(());
    }

    match stream {
        ConsoleStreamType::Stderr => flush_into(buffer, &mut io::stderr().lock()),
        ConsoleStreamType::Stdout => flush_stdout(buffer),
    }
}

/// [`io::Stdout`] holds back everything after the last newline, so write to the
/// file descriptor directly. Flushing it after each write isn't enough, as that
/// would lose track of what's left when the write would block.
#[cfg(unix)]
fn flush_stdout(buffer: &mut Vec<u8>) -> io::Result<()> {
    use std::fs::File;
    use std::mem::ManuallyDrop;
    use std::os::fd::{AsRawFd, FromRawFd};

    let mut stdout = io::stdout().lock();

    // Anything that was printed without a newline comes first
    match stdout.flush() {
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
        result => result?,
    };

    // SAFETY: The descriptor stays open, as the file is never dropped
    let mut file = ManuallyDrop::new(unsafe { File::from_raw_fd(stdout.as_raw_fd()) });

    flush_into(buffer, &mut *file)
}

#[cfg(not(unix))]
fn flush_stdout(buffer: &mut Vec<u8>) -> io::Result<()> {
    let mut stdout = io::stdout().lock();

    flush_into(buffer, &mut stdout)?;
    stdout.flush()
}

pub(crate) fn flush_into<W: Write>(buffer: &mut Vec<u8>, w: &mut W) -> io::Result<()> {
    let mut written = 0;

    while written < buffer.len() {
        match w.write(&buffer[written..]) {
            Ok(0) => {
                if written > 0 {
                    buffer.drain(..written);
                }

                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "failed to write whole buffer",
                ));
            }
            Ok(n) => {
                written += n;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                break;
            }
            Err(e) => {
                if written > 0 {
                    buffer.drain(..written);
                }

                return Err(e);
            }
        }
    }

    if written > 0 {
        buffer.drain(..written);
    }

    Ok(())
}

/// Flush what was written every 100ms, and sleep while there's nothing to flush.
/// Receives `false` when something was written, and `true` to close.
pub(crate) fn flush_on_write(
    buffer: Arc<Mutex<Vec<u8>>>,
    awake: Arc<AtomicBool>,
    receiver: mpsc::Receiver<bool>,
    mut flush: impl FnMut(&mut Vec<u8>) -> io::Result<()>,
) {
    let mut pending = false;

    loop {
        let mut closed = !pending && !matches!(receiver.recv(), Ok(false));

        // Let more writes come in, so that they're flushed together
        if !closed {
            closed = matches!(
                receiver.recv_timeout(FLUSH_INTERVAL),
                Ok(true) | Err(mpsc::RecvTimeoutError::Disconnected)
            );
        }

        let mut guard = buffer.lock();
        let mut result = flush(&mut guard);

        // Either the stream can't take more yet, or there was an error
        pending = !guard.is_empty();
        awake.store(pending, Ordering::Relaxed);
        drop(guard);

        if closed {
            // Give a slow reader some time to make room
            let deadline = Instant::now() + FLUSH_INTERVAL;

            while result.is_ok() && !buffer.lock().is_empty() && Instant::now() < deadline {
                sleep(FLUSH_INTERVAL / 20);
                result = flush(&mut buffer.lock());
            }

            break;
        }
    }
}

/// Flush the buffer every 100ms, whether or not something was written.
/// [`ConsoleStream`](crate::ConsoleStream) no longer uses this.
pub fn flush_on_loop(
    buffer: Arc<Mutex<Vec<u8>>>,
    stream: ConsoleStreamType,
    receiver: mpsc::Receiver<bool>,
) {
    loop {
        sleep(Duration::from_millis(100));

        let _ = flush(&mut buffer.lock(), stream);

        // Has the thread been closed?
        match receiver.try_recv() {
            Ok(true) | Err(mpsc::TryRecvError::Disconnected) => {
                // Flush once more to capture anything written between the flush
                // above and this shutdown signal, then exit.
                let _ = flush(&mut buffer.lock(), stream);
                break;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Programmable mock writer: each call to `write` consumes one queued
    /// response. `Ok(usize)` is mapped to "wrote that many bytes from the
    /// front of the input slice".
    enum Step {
        WroteAll,
        WroteN(usize),
        WroteZero,
        WouldBlock,
        Interrupted,
        OtherErr(io::ErrorKind),
    }

    struct MockWriter {
        steps: VecDeque<Step>,
        sink: Vec<u8>,
        always_wouldblock: bool,
    }

    impl MockWriter {
        fn new(steps: Vec<Step>) -> Self {
            Self {
                steps: steps.into(),
                sink: Vec::new(),
                always_wouldblock: false,
            }
        }

        fn always_wouldblock() -> Self {
            Self {
                steps: VecDeque::new(),
                sink: Vec::new(),
                always_wouldblock: true,
            }
        }
    }

    impl Write for MockWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.always_wouldblock {
                return Err(io::Error::from(io::ErrorKind::WouldBlock));
            }
            match self
                .steps
                .pop_front()
                .expect("MockWriter ran out of programmed steps")
            {
                Step::WroteAll => {
                    self.sink.extend_from_slice(buf);
                    Ok(buf.len())
                }
                Step::WroteN(n) => {
                    let n = n.min(buf.len());
                    self.sink.extend_from_slice(&buf[..n]);
                    Ok(n)
                }
                Step::WroteZero => Ok(0),
                Step::WouldBlock => Err(io::Error::from(io::ErrorKind::WouldBlock)),
                Step::Interrupted => Err(io::Error::from(io::ErrorKind::Interrupted)),
                Step::OtherErr(kind) => Err(io::Error::from(kind)),
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn interrupted_is_retried_inline() {
        let mut w = MockWriter::new(vec![Step::Interrupted, Step::WroteAll]);
        let mut buffer = b"hi".to_vec();

        flush_into(&mut buffer, &mut w).unwrap();

        assert_eq!(w.sink, b"hi");
        assert!(buffer.is_empty());
    }

    #[test]
    fn wouldblock_leaves_remainder_in_buffer() {
        let mut w = MockWriter::new(vec![Step::WroteN(2), Step::WouldBlock]);
        let mut buffer = b"hello".to_vec();

        flush_into(&mut buffer, &mut w).unwrap();

        assert_eq!(w.sink, b"he");
        assert_eq!(buffer, b"llo");
    }

    #[test]
    fn pure_wouldblock_leaves_buffer_untouched() {
        let mut w = MockWriter::always_wouldblock();
        let mut buffer = b"hello".to_vec();

        flush_into(&mut buffer, &mut w).unwrap();

        assert!(w.sink.is_empty());
        assert_eq!(buffer, b"hello");
    }

    #[test]
    fn successful_write_drains_buffer() {
        let mut w = MockWriter::new(vec![Step::WroteAll]);
        let mut buffer = b"hello".to_vec();

        flush_into(&mut buffer, &mut w).unwrap();

        assert_eq!(w.sink, b"hello");
        assert!(buffer.is_empty());
    }

    // Non-WouldBlock/Interrupted errors are not transient — propagate
    // immediately. BrokenPipe in particular
    // is the #2465 SIGPIPE variant; moon's top-level handler decides how
    // to render it.
    #[test]
    fn other_errors_propagate_immediately() {
        let mut w = MockWriter::new(vec![
            Step::WroteN(2),
            Step::OtherErr(io::ErrorKind::BrokenPipe),
        ]);
        let mut buffer = b"hello".to_vec();

        let err = flush_into(&mut buffer, &mut w).unwrap_err();

        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(w.sink, b"he");
        assert_eq!(buffer, b"llo");
    }

    // Ok(0) from a writer with non-empty input means it can no longer
    // make progress; mirror std::io::Write::write_all's contract.
    #[test]
    fn write_zero_returns_writezero() {
        let mut w = MockWriter::new(vec![Step::WroteZero]);
        let mut buffer = b"x".to_vec();

        let err = flush_into(&mut buffer, &mut w).unwrap_err();

        assert_eq!(err.kind(), io::ErrorKind::WriteZero);
        assert_eq!(buffer, b"x");
    }

    #[test]
    fn empty_input_is_noop() {
        let mut w = MockWriter::new(vec![]);
        let mut buffer = Vec::new();

        flush_into(&mut buffer, &mut w).unwrap();

        assert!(buffer.is_empty());
    }

    #[test]
    fn flush_on_write_retries_until_everything_fits() {
        let mut w = MockWriter::new(vec![
            Step::WroteN(2),
            Step::WouldBlock,
            Step::WouldBlock,
            Step::WroteAll,
        ]);
        let buffer = Arc::new(Mutex::new(b"hello".to_vec()));
        let buffer_clone = Arc::clone(&buffer);
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            flush_on_write(buffer_clone, Default::default(), rx, |buffer| {
                flush_into(buffer, &mut w)
            });
            w.sink
        });

        // Only woken once, and not closed until it's all written
        tx.send(false).unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);

        while !buffer.lock().is_empty() {
            assert!(Instant::now() < deadline, "never flushed");
            sleep(Duration::from_millis(5));
        }

        drop(tx);

        assert_eq!(handle.join().unwrap(), b"hello");
    }

    #[test]
    fn flush_on_write_keeps_retrying_while_closing() {
        let mut w = MockWriter::new(vec![
            Step::WouldBlock,
            Step::WroteN(2),
            Step::WouldBlock,
            Step::WroteAll,
        ]);
        let buffer = Arc::new(Mutex::new(b"hello".to_vec()));
        let (tx, rx) = mpsc::channel();

        tx.send(true).unwrap();
        flush_on_write(buffer, Default::default(), rx, |buffer| {
            flush_into(buffer, &mut w)
        });

        assert_eq!(w.sink, b"hello");
    }

    #[test]
    fn flush_on_write_closes_when_nothing_is_reading() {
        let mut w = MockWriter::always_wouldblock();
        let buffer = Arc::new(Mutex::new(b"hello".to_vec()));
        let (tx, rx) = mpsc::channel();

        tx.send(true).unwrap();
        flush_on_write(Arc::clone(&buffer), Default::default(), rx, |buffer| {
            flush_into(buffer, &mut w)
        });

        assert_eq!(*buffer.lock(), b"hello");
    }

    // This is public, and buffers created outside of a stream don't wake
    // anything, so it must keep finding writes by itself.
    #[test]
    fn flush_on_loop_doesnt_need_to_be_woken() {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let buffer_clone = Arc::clone(&buffer);
        let (tx, rx) = mpsc::channel();
        let handle =
            std::thread::spawn(move || flush_on_loop(buffer_clone, ConsoleStreamType::Stderr, rx));

        ConsoleBuffer::new(Arc::clone(&buffer), ConsoleStreamType::Stderr)
            .write_all(b"\x1b[0m")
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);

        while !buffer.lock().is_empty() {
            assert!(Instant::now() < deadline, "never flushed");
            sleep(Duration::from_millis(5));
        }

        tx.send(true).unwrap();
        handle.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn real_nonblocking_pipe_full_returns_ok_with_remainder() {
        use std::os::fd::FromRawFd;

        let mut fds = [0_i32; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let read_fd = fds[0];
        let write_fd = fds[1];

        // Make the write side non-blocking: writes that would normally
        // park the kernel pipe full instead return EAGAIN.
        unsafe {
            let flags = libc::fcntl(write_fd, libc::F_GETFL, 0);
            assert!(flags >= 0);
            assert_eq!(
                libc::fcntl(write_fd, libc::F_SETFL, flags | libc::O_NONBLOCK),
                0
            );
        }

        let mut writer = unsafe { std::fs::File::from_raw_fd(write_fd) };
        let mut fill = vec![b'x'; 1024 * 1024];
        flush_into(&mut fill, &mut writer).unwrap();
        assert!(!fill.is_empty(), "pipe should fill before 1 MiB is written");

        let original = vec![b'y'; 1024 * 1024];
        let mut buffer = original.clone();

        flush_into(&mut buffer, &mut writer).unwrap();

        assert_eq!(buffer, original);

        drop(writer);
        unsafe { libc::close(read_fd) };
    }

    #[cfg(unix)]
    #[test]
    fn real_nonblocking_pipe_repeated_flushes_drain_into_slow_reader() {
        use std::os::fd::FromRawFd;
        use std::thread;

        let mut fds = [0_i32; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let read_fd = fds[0];
        let write_fd = fds[1];

        unsafe {
            let flags = libc::fcntl(write_fd, libc::F_GETFL, 0);
            assert_eq!(
                libc::fcntl(write_fd, libc::F_SETFL, flags | libc::O_NONBLOCK),
                0
            );
        }

        let payload = vec![b'x'; 1024 * 1024];
        let expected = payload.clone();
        let reader = thread::spawn(move || {
            thread::sleep(Duration::from_millis(150));

            let mut received = Vec::new();
            let mut buf = [0_u8; 8192];

            loop {
                let n = unsafe { libc::read(read_fd, buf.as_mut_ptr() as *mut _, buf.len()) };

                if n <= 0 {
                    break;
                }

                received.extend_from_slice(&buf[..n as usize]);
                thread::sleep(Duration::from_millis(10));
            }

            unsafe { libc::close(read_fd) };
            received
        });

        let mut writer = unsafe { std::fs::File::from_raw_fd(write_fd) };
        let mut buffer = payload;

        for _ in 0..200 {
            flush_into(&mut buffer, &mut writer).unwrap();

            if buffer.is_empty() {
                break;
            }

            thread::sleep(Duration::from_millis(100));
        }

        assert!(buffer.is_empty(), "buffer should eventually drain");

        drop(writer);

        let received = reader.join().expect("reader panicked");
        assert_eq!(received, expected);
    }
}
