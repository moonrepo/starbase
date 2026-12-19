use crate::buffer::*;
use crate::console_error::ConsoleError;
use parking_lot::Mutex;
use std::fmt;
use std::io::{self, IsTerminal};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{JoinHandle, spawn};
use tracing::trace;

/// Flush right away once this much has been written, instead of waiting.
const FLUSH_SIZE: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
pub enum ConsoleStreamType {
    Stderr,
    #[default]
    Stdout,
}

pub struct ConsoleStream {
    buffer: Arc<Mutex<Vec<u8>>>,
    channel: Option<mpsc::Sender<bool>>,
    waker: Option<FlushWaker>,

    pub(crate) stream: ConsoleStreamType,
    pub(crate) closed: Arc<AtomicBool>,
    pub(crate) handle: Option<JoinHandle<()>>,
    pub(crate) quiet: Option<Arc<AtomicBool>>,
    pub(crate) test_mode: bool,
}

impl ConsoleStream {
    fn internal_new(stream: ConsoleStreamType, with_handle: bool) -> Self {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let buffer_clone = Arc::clone(&buffer);
        let (tx, rx) = mpsc::channel();
        let awake = Arc::new(AtomicBool::new(false));
        let awake_clone = Arc::clone(&awake);

        // Flush the buffer within 100ms of a write
        let handle = if with_handle {
            Some(spawn(move || {
                flush_on_write(buffer_clone, awake_clone, rx, |buffer| {
                    flush(buffer, stream)
                })
            }))
        } else {
            None
        };

        Self {
            buffer,
            waker: Some(FlushWaker {
                awake,
                sender: tx.clone(),
            }),
            channel: Some(tx),
            closed: Arc::new(AtomicBool::new(false)),
            handle,
            stream,
            quiet: None,
            test_mode: false,
        }
    }

    pub fn new(stream: ConsoleStreamType) -> Self {
        Self::internal_new(stream, true)
    }

    pub fn new_testing(stream: ConsoleStreamType) -> Self {
        let mut console = Self::internal_new(stream, false);
        console.test_mode = true;
        console
    }

    pub fn empty(stream: ConsoleStreamType) -> Self {
        Self {
            buffer: Arc::new(Mutex::new(Vec::new())),
            channel: None,
            waker: None,
            closed: Arc::new(AtomicBool::new(false)),
            stream,
            handle: None,
            quiet: None,
            test_mode: false,
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    pub fn is_quiet(&self) -> bool {
        self.quiet
            .as_ref()
            .is_some_and(|quiet| quiet.load(Ordering::Relaxed))
    }

    pub fn is_terminal(&self) -> bool {
        match self.stream {
            ConsoleStreamType::Stderr => io::stderr().is_terminal(),
            ConsoleStreamType::Stdout => io::stdout().is_terminal(),
        }
    }

    pub fn buffer(&self) -> ConsoleBuffer {
        ConsoleBuffer::new(self.buffer.clone(), self.stream).with_waker(self.waker.clone())
    }

    pub fn close(&self) -> Result<(), ConsoleError> {
        trace!(
            "Closing {} stream",
            match self.stream {
                ConsoleStreamType::Stderr => "stderr",
                ConsoleStreamType::Stdout => "stdout",
            }
        );

        self.closed.store(true, Ordering::Release);
        self.flush()?;

        // Send the closed message
        if let Some(channel) = &self.channel {
            let _ = channel.send(true);
        }

        Ok(())
    }

    pub fn flush(&self) -> Result<(), ConsoleError> {
        flush(&mut self.buffer.lock(), self.stream).map_err(|error| ConsoleError::FlushFailed {
            error: Box::new(error),
        })?;

        Ok(())
    }

    pub fn write_raw<F: FnMut(&mut Vec<u8>) -> io::Result<()>>(
        &self,
        mut op: F,
    ) -> Result<(), ConsoleError> {
        let handle_error = |error: io::Error| ConsoleError::WriteFailed {
            error: Box::new(error),
        };

        // When testing just flush immediately
        if self.test_mode || self.is_closed() {
            let mut buffer = Vec::new();

            op(&mut buffer).map_err(handle_error)?;

            flush(&mut buffer, self.stream).map_err(handle_error)?;
        }
        // Otherwise just write to the buffer and flush
        // when its length grows too large
        else {
            let mut buffer = self.buffer.lock();
            let mut result = op(&mut buffer);

            if result.is_ok() && buffer.len() >= FLUSH_SIZE {
                result = flush(&mut buffer, self.stream);
            }

            // Even when it failed, as some of it may have been written
            if let Some(waker) = &self.waker {
                waker.wake(&buffer);
            }

            result.map_err(handle_error)?;
        }

        Ok(())
    }

    pub fn write<T: AsRef<[u8]>>(&self, data: T) -> Result<(), ConsoleError> {
        let data = data.as_ref();

        if data.is_empty() {
            return Ok(());
        }

        self.write_raw(|buffer| {
            buffer.extend_from_slice(data);
            Ok(())
        })
    }

    pub fn write_line<T: AsRef<[u8]>>(&self, data: T) -> Result<(), ConsoleError> {
        let data = data.as_ref();

        self.write_raw(|buffer| {
            if !data.is_empty() {
                buffer.extend_from_slice(data);
            }

            buffer.push(b'\n');
            Ok(())
        })
    }

    pub fn write_line_with_prefix<T: AsRef<str>>(
        &self,
        data: T,
        prefix: &str,
    ) -> Result<(), ConsoleError> {
        let data = data.as_ref();
        let lines = data
            .lines()
            .map(|line| format!("{prefix}{line}"))
            .collect::<Vec<_>>()
            .join("\n");

        self.write_line(lines)
    }

    pub fn write_newline(&self) -> Result<(), ConsoleError> {
        self.write_line("")
    }
}

impl Clone for ConsoleStream {
    fn clone(&self) -> Self {
        Self {
            buffer: Arc::clone(&self.buffer),
            closed: Arc::clone(&self.closed),
            stream: self.stream,
            quiet: self.quiet.clone(),
            test_mode: self.test_mode,
            waker: self.waker.clone(),
            // Ignore for clones
            channel: None,
            handle: None,
        }
    }
}

impl fmt::Debug for ConsoleStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsoleStream")
            .field("buffer", &self.buffer)
            .field("closed", &self.closed)
            .field("stream", &self.stream)
            .field("quiet", &self.quiet)
            .field("test_mode", &self.test_mode)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Console, EmptyReporter};
    use std::io::Write;
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    // Invisible, as it's written to the real stream
    const DATA: &[u8] = b"\x1b[0m";

    fn wait_until_flushed(buffer: &Mutex<Vec<u8>>) {
        let deadline = Instant::now() + Duration::from_secs(5);

        while !buffer.lock().is_empty() {
            assert!(Instant::now() < deadline, "never flushed");
            sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn every_way_to_write_is_flushed() {
        let stream = ConsoleStream::new(ConsoleStreamType::Stderr);

        // Each starts from an idle stream, so each has to wake it
        stream.write(DATA).unwrap();
        wait_until_flushed(&stream.buffer);

        stream.clone().write(DATA).unwrap();
        wait_until_flushed(&stream.buffer);

        stream.buffer().write_all(DATA).unwrap();
        wait_until_flushed(&stream.buffer);

        stream.clone().buffer().write_all(DATA).unwrap();
        wait_until_flushed(&stream.buffer);
    }

    #[test]
    fn a_failed_write_is_flushed() {
        let stream = ConsoleStream::new(ConsoleStreamType::Stderr);

        stream
            .write_raw(|buffer| {
                buffer.extend_from_slice(DATA);
                Err(io::Error::other("failed"))
            })
            .unwrap_err();

        wait_until_flushed(&stream.buffer);
    }

    #[test]
    fn flushes_and_stops_when_dropped_without_closing() {
        let mut stream = ConsoleStream::new(ConsoleStreamType::Stderr);
        let buffer = Arc::clone(&stream.buffer);
        let handle = stream.handle.take().unwrap();

        stream.write(DATA).unwrap();
        drop(stream);
        handle.join().unwrap();

        assert!(buffer.lock().is_empty());
    }

    #[test]
    fn closing_doesnt_wait_for_the_interval() {
        let now = Instant::now();

        for _ in 0..10 {
            Console::<EmptyReporter>::new(false).close().unwrap();
        }

        // Would take a second if each one waited
        assert!(now.elapsed() < Duration::from_millis(500));
    }
}
