//! Defines the [`OutputSink`] trait, its implementations, and controlling-TTY
//! sink helpers ([`TtySink`], [`tty_available`], [`configure_tty_sink`]).

use crossterm::tty::IsTty;
use std::io::{self, IsTerminal, Write};

use crate::Pager;

/// A trait for configuring the output sink for minus.
///
/// By default, minus writes all formatted text and terminal control sequences to
/// [`std::io::stdout`]. By implementing this trait or using the provided implementations,
/// you can redirect minus's output to other sinks such as [`std::io::stderr`], `/dev/tty`
/// (via [`TtySink`] or [`std::fs::File`]), or custom buffers.
///
/// # Implementations
/// minus provides implementations of [`OutputSink`] for:
/// - [`std::io::Stdout`]
/// - [`std::io::Stderr`]
/// - [`std::fs::File`]
/// - [`TtySink`]
/// - [`Vec<u8>`]
/// - [`std::io::Cursor<T>`]
/// - [`std::io::Sink`]
/// - [`Box<T>`] where `T: OutputSink + ?Sized`
pub trait OutputSink: Write + Send + Sync + 'static {
    /// Returns `true` if the sink is connected to a terminal / TTY.
    fn is_tty(&self) -> bool {
        false
    }
}

impl OutputSink for std::io::Stdout {
    fn is_tty(&self) -> bool {
        IsTty::is_tty(self)
    }
}

impl OutputSink for std::io::Stderr {
    fn is_tty(&self) -> bool {
        IsTty::is_tty(self)
    }
}

impl OutputSink for std::fs::File {
    fn is_tty(&self) -> bool {
        IsTty::is_tty(self)
    }
}

impl OutputSink for Vec<u8> {
    fn is_tty(&self) -> bool {
        false
    }
}

impl<T: AsRef<[u8]> + Send + Sync + 'static> OutputSink for std::io::Cursor<T>
where
    Self: Write,
{
    fn is_tty(&self) -> bool {
        false
    }
}

impl OutputSink for std::io::Sink {
    fn is_tty(&self) -> bool {
        false
    }
}

impl<T: OutputSink + ?Sized> OutputSink for Box<T> {
    fn is_tty(&self) -> bool {
        (**self).is_tty()
    }
}

/// A buffered [`OutputSink`] attached to the controlling terminal (`/dev/tty`
/// on Unix, `CONOUT$` via `WriteConsoleW` on Windows).
///
/// On Windows, writing UTF-8 directly to a `std::fs::File` opened on `CONOUT$`
/// goes through `WriteFile` and is decoded with the console's OEM code page
/// (typically CP437), corrupting box-drawing characters and icons. `TtySink`
/// writes UTF-16 via `WriteConsoleW` instead, matching `std::io::Stdout` and
/// `std::io::Stderr`.
pub struct TtySink {
    #[cfg(unix)]
    inner: io::BufWriter<std::fs::File>,
    #[cfg(windows)]
    inner: io::BufWriter<WinConOut>,
    #[cfg(not(any(unix, windows)))]
    inner: io::Sink,
}

impl TtySink {
    /// Open the controlling terminal for output.
    ///
    /// # Errors
    /// Returns an I/O error if no controlling terminal is available (or on
    /// unsupported platforms).
    pub fn open() -> io::Result<Self> {
        #[cfg(unix)]
        {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/tty")?;
            Ok(Self {
                inner: io::BufWriter::new(file),
            })
        }
        #[cfg(windows)]
        {
            // `read(true)` grants `GENERIC_READ`, which `GetConsoleMode`
            // (`IsTty`) requires in order to recognize `CONOUT$` as a terminal.
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("CONOUT$")?;
            Ok(Self {
                inner: io::BufWriter::new(WinConOut::new(file)),
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "controlling terminal is not supported on this platform",
            ))
        }
    }
}

impl Write for TtySink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl OutputSink for TtySink {
    fn is_tty(&self) -> bool {
        #[cfg(unix)]
        {
            IsTty::is_tty(self.inner.get_ref())
        }
        #[cfg(windows)]
        {
            IsTty::is_tty(&self.inner.get_ref().file)
        }
        #[cfg(not(any(unix, windows)))]
        {
            false
        }
    }
}

/// Returns `true` if an interactive terminal sink is available.
///
/// When `allow_stdout` is `false`, `stdout` is skipped so it remains reserved
/// for structured or picker output.
#[must_use]
pub fn tty_available(allow_stdout: bool) -> bool {
    (allow_stdout && io::stdout().is_terminal())
        || io::stderr().is_terminal()
        || TtySink::open().is_ok()
}

/// Point `pager` at an interactive terminal sink.
///
/// Selection order:
/// 1. `stdout` when `allow_stdout` is `true` and it is a terminal (keeps
///    minus's default sink).
/// 2. `stderr` when it is a terminal.
/// 3. The controlling terminal via [`TtySink::open`].
///
/// Returns `false` when no interactive sink could be configured.
#[must_use]
pub fn configure_tty_sink(pager: &Pager, allow_stdout: bool) -> bool {
    if allow_stdout && io::stdout().is_terminal() {
        return true;
    }
    if io::stderr().is_terminal() && pager.set_output_sink(io::stderr()).is_ok() {
        return true;
    }
    TtySink::open().is_ok_and(|tty| pager.set_output_sink(tty).is_ok())
}

#[cfg(windows)]
struct WinConOut {
    file: std::fs::File,
    pending: [u8; 4],
    pending_len: usize,
    utf16_buf: Vec<u16>,
}

#[cfg(windows)]
impl WinConOut {
    const fn new(file: std::fs::File) -> Self {
        Self {
            file,
            pending: [0; 4],
            pending_len: 0,
            utf16_buf: Vec::new(),
        }
    }

    #[allow(clippy::cast_possible_truncation)]
    fn write_str(&mut self, s: &str) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Console::WriteConsoleW;

        // Keep each WriteConsoleW call well below Windows' ~64 KB console heap limit.
        const MAX_CHUNK: usize = 16 * 1024;

        if s.is_empty() {
            return Ok(());
        }

        self.utf16_buf.clear();
        self.utf16_buf.extend(s.encode_utf16());

        let handle = self.file.as_raw_handle();
        for chunk in self.utf16_buf.chunks(MAX_CHUNK) {
            let mut offset = 0;
            while offset < chunk.len() {
                let mut written: u32 = 0;
                let rem = &chunk[offset..];
                let ok = unsafe {
                    WriteConsoleW(
                        handle,
                        rem.as_ptr().cast(),
                        rem.len() as u32,
                        &raw mut written,
                        std::ptr::null(),
                    )
                };
                if ok == 0 {
                    return Err(io::Error::last_os_error());
                }
                if written == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "WriteConsoleW wrote 0 UTF-16 code units",
                    ));
                }
                offset += written as usize;
            }
        }
        Ok(())
    }

    fn write_utf8_bytes(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            match std::str::from_utf8(bytes) {
                Ok(s) => {
                    self.write_str(s)?;
                    break;
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    if valid > 0 {
                        // SAFETY: `from_utf8` guaranteed `bytes[..valid]` is valid UTF-8.
                        let prefix = unsafe { std::str::from_utf8_unchecked(&bytes[..valid]) };
                        self.write_str(prefix)?;
                    }
                    if let Some(bad_len) = e.error_len() {
                        self.write_str("\u{FFFD}")?;
                        bytes = &bytes[valid + bad_len..];
                    } else {
                        let tail = &bytes[valid..];
                        self.pending[..tail.len()].copy_from_slice(tail);
                        self.pending_len = tail.len();
                        break;
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Write for WinConOut {
    fn write(&mut self, mut buf: &[u8]) -> io::Result<usize> {
        let total = buf.len();
        if total == 0 {
            return Ok(0);
        }

        if self.pending_len > 0 {
            let need = (4 - self.pending_len).min(buf.len());
            let mut combined = [0u8; 4];
            combined[..self.pending_len].copy_from_slice(&self.pending[..self.pending_len]);
            combined[self.pending_len..self.pending_len + need].copy_from_slice(&buf[..need]);
            let combined_len = self.pending_len + need;
            let prev_pending = self.pending_len;
            self.pending_len = 0;

            match std::str::from_utf8(&combined[..combined_len]) {
                Ok(s) => {
                    self.write_str(s)?;
                    buf = &buf[need..];
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    if valid > 0 {
                        let prefix =
                            unsafe { std::str::from_utf8_unchecked(&combined[..valid]) };
                        self.write_str(prefix)?;
                        let consumed_from_buf = valid.saturating_sub(prev_pending);
                        buf = &buf[consumed_from_buf..];
                    } else if let Some(bad_len) = e.error_len() {
                        self.write_str("\u{FFFD}")?;
                        let consumed_from_buf = bad_len.saturating_sub(prev_pending);
                        buf = &buf[consumed_from_buf..];
                    } else {
                        self.pending[..combined_len].copy_from_slice(&combined[..combined_len]);
                        self.pending_len = combined_len;
                        return Ok(total);
                    }
                }
            }
        }

        self.write_utf8_bytes(buf)?;
        Ok(total)
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.pending_len > 0 {
            self.pending_len = 0;
            self.write_str("\u{FFFD}")?;
        }
        Ok(())
    }
}
