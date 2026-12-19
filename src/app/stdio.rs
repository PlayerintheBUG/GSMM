//! Nella TUI ogni `println!` sparso nel codice (download, avvio Java, backup…)
//! romperebbe lo schermo. Durante la TUI stdout/stderr del processo vengono
//! quindi rediretti su un file di log, mentre l'interfaccia disegna
//! direttamente sul terminale (`/dev/tty` su Unix, `CONOUT$` su Windows).

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

/// Apre il terminale vero, indipendente da stdout.
pub fn open_tty() -> io::Result<File> {
    #[cfg(unix)]
    {
        OpenOptions::new().read(true).write(true).open("/dev/tty")
    }
    #[cfg(windows)]
    {
        OpenOptions::new().read(true).write(true).open("CONOUT$")
    }
}

pub struct Redirect {
    #[cfg(unix)]
    saved: (i32, i32),
    #[cfg(unix)]
    log_fd: i32,
    #[cfg(windows)]
    saved: (isize, isize),
    #[cfg(windows)]
    log_handle: isize,
    _log: File,
    active: bool,
}

impl Redirect {
    /// Crea (troncando) il file di log e ci redirige stdout/stderr.
    pub fn to_file(path: &Path) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let log = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)?;
        let mut r = Self::new(log)?;
        r.apply();
        Ok(r)
    }

    #[cfg(unix)]
    fn new(log: File) -> io::Result<Self> {
        use std::os::unix::io::AsRawFd;
        // SAFETY: dup su descrittori standard sempre validi per il processo.
        let (out, err) = unsafe { (libc::dup(1), libc::dup(2)) };
        if out < 0 || err < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            saved: (out, err),
            log_fd: log.as_raw_fd(),
            _log: log,
            active: false,
        })
    }

    #[cfg(windows)]
    fn new(log: File) -> io::Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Console::{
            GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
        };
        // SAFETY: GetStdHandle non ha precondizioni.
        let (out, err) = unsafe {
            (
                GetStdHandle(STD_OUTPUT_HANDLE) as isize,
                GetStdHandle(STD_ERROR_HANDLE) as isize,
            )
        };
        Ok(Self {
            saved: (out, err),
            log_handle: log.as_raw_handle() as isize,
            _log: log,
            active: false,
        })
    }

    /// Redirige stdout/stderr sul file di log.
    pub fn apply(&mut self) {
        if self.active {
            return;
        }
        use std::io::Write;
        let _ = io::stdout().flush();
        let _ = io::stderr().flush();
        #[cfg(unix)]
        // SAFETY: log_fd resta valido finché vive `_log`.
        unsafe {
            libc::dup2(self.log_fd, 1);
            libc::dup2(self.log_fd, 2);
        }
        #[cfg(windows)]
        // SAFETY: log_handle resta valido finché vive `_log`.
        unsafe {
            use windows_sys::Win32::System::Console::{
                SetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
            };
            SetStdHandle(STD_OUTPUT_HANDLE, self.log_handle as _);
            SetStdHandle(STD_ERROR_HANDLE, self.log_handle as _);
        }
        self.active = true;
    }

    /// Ripristina stdout/stderr originali (per i prompt interattivi o all'uscita).
    pub fn restore(&mut self) {
        if !self.active {
            return;
        }
        use std::io::Write;
        let _ = io::stdout().flush();
        let _ = io::stderr().flush();
        #[cfg(unix)]
        // SAFETY: i descrittori salvati sono stati ottenuti con dup().
        unsafe {
            libc::dup2(self.saved.0, 1);
            libc::dup2(self.saved.1, 2);
        }
        #[cfg(windows)]
        // SAFETY: handle originali ottenuti da GetStdHandle.
        unsafe {
            use windows_sys::Win32::System::Console::{
                SetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
            };
            SetStdHandle(STD_OUTPUT_HANDLE, self.saved.0 as _);
            SetStdHandle(STD_ERROR_HANDLE, self.saved.1 as _);
        }
        self.active = false;
    }
}

impl Drop for Redirect {
    fn drop(&mut self) {
        self.restore();
    }
}
