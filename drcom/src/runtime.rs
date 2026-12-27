use std::{
    cell::Cell,
    fmt,
    fs::{File, OpenOptions},
    io::{self, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

pub fn signals() -> io::Result<()> {
    for sig in [libc::SIGTERM, libc::SIGINT] {
        // SAFETY: the handler is a static C function which only sets a lock-free flag.
        if unsafe { libc::signal(sig, stop as *const () as libc::sighandler_t) } == usize::MAX {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

pub fn stopping() -> bool {
    STOP.load(Ordering::Relaxed)
}

pub fn pause(duration: Duration) {
    let end = Instant::now() + duration;
    while !stopping() {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        thread::sleep(left.min(Duration::from_millis(500)));
    }
}

pub fn boot_delay(seconds: u64) -> u64 {
    std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split('.').next()?.parse().ok())
        .map_or(0, |uptime| seconds.saturating_sub(uptime))
}

#[cfg(target_os = "linux")]
pub fn daemon() -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut pid = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open("/tmp/dogcom.pid")?;
    pid.try_lock()?;
    // SAFETY: no other threads have started. Preserve the caller's working directory.
    if unsafe { libc::daemon(1, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    pid.set_len(0)?;
    writeln!(pid, "{}", std::process::id())?;
    Ok(pid)
}

pub struct Log {
    file: Option<File>,
    managed_size: Option<Cell<u64>>,
    verbose: bool,
}

impl Log {
    pub fn new(path: Option<&Path>, verbose: bool) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let file = path.map(|p| options.open(p)).transpose()?;
        let managed_size = match (&file, path) {
            (Some(file), Some(p)) if p == Path::new("/tmp/drcom.log") => {
                let metadata = file.metadata()?;
                #[cfg(unix)]
                if std::os::unix::fs::MetadataExt::nlink(&metadata) != 1 {
                    return Err(io::Error::other("Expected a private log file"));
                }
                Some(Cell::new(metadata.len()))
            }
            _ => None,
        };
        Ok(Self {
            file,
            managed_size,
            verbose,
        })
    }

    pub fn event(&self, text: fmt::Arguments) {
        if self.verbose || self.file.is_none() {
            let _ = writeln!(io::stdout().lock(), "{text}");
        }
        if let Some(mut file) = self.file.as_ref() {
            #[cfg(unix)]
            let timestamp = {
                let mut t = std::mem::MaybeUninit::<libc::tm>::uninit();
                // SAFETY: time() accepts NULL and localtime_r fills t on success.
                let now = unsafe { libc::time(std::ptr::null_mut()) };
                if unsafe { libc::localtime_r(&now, t.as_mut_ptr()) }.is_null() {
                    now.to_string()
                } else {
                    // SAFETY: checked localtime_r succeeded above.
                    let t = unsafe { t.assume_init() };
                    format!(
                        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                        t.tm_year + 1900,
                        t.tm_mon + 1,
                        t.tm_mday,
                        t.tm_hour,
                        t.tm_min,
                        t.tm_sec
                    )
                }
            };
            #[cfg(not(unix))]
            let timestamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let line = format!("[{timestamp}] {text}\n");
            // Bound RAM usage on OpenWrt's tmpfs. Custom files remain append-only.
            if let Some(size) = &self.managed_size {
                let next = size.get().saturating_add(line.len() as u64);
                if next > 256 * 1024 {
                    if file.set_len(0).is_err() {
                        return;
                    }
                    size.set(line.len() as u64);
                } else {
                    size.set(next);
                }
            }
            let _ = file.write_all(line.as_bytes());
        }
    }

    pub fn trace(&self, text: fmt::Arguments) {
        if self.verbose {
            let _ = writeln!(io::stdout().lock(), "{text}");
        }
    }
}
