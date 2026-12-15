use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::process::CommandExt,
    },
    process::{Child, Command},
    time::Duration,
};

pub struct Pty {
    master: File,
    child: Child,
    pending: VecDeque<u8>,
}

fn size(cols: usize, rows: usize) -> libc::winsize {
    libc::winsize {
        ws_row: rows as u16,
        ws_col: cols as u16,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

impl Pty {
    pub fn spawn(cmd: &mut Command, cols: usize, rows: usize) -> io::Result<Self> {
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: openpty initializes two distinct owned descriptors, with
        // normal line discipline on the slave, independent of the IDE's raw tty.
        let (master, slave) = unsafe {
            if libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut size(cols, rows),
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            (File::from_raw_fd(master), File::from_raw_fd(slave))
        };
        // SAFETY: both descriptors remain owned by the Files until spawn.
        unsafe {
            for file in [&master, &slave] {
                if libc::fcntl(file.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            if libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        cmd.stdin(slave.try_clone()?)
            .stdout(slave.try_clone()?)
            .stderr(slave);
        // SAFETY: stdin has been mapped to the slave. Only use async-signal-safe
        // operations between fork and exec. Never change the parent's tty group.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as libc::c_ulong, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn()?;
        Ok(Self {
            master,
            child,
            pending: VecDeque::new(),
        })
    }

    pub fn resize(&self, cols: usize, rows: usize) -> io::Result<()> {
        // SAFETY: valid master and winsize for this call.
        if unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &size(cols, rows)) } < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn poll_fd(&self) -> libc::pollfd {
        libc::pollfd {
            fd: self.master.as_raw_fd(),
            events: libc::POLLIN
                | if self.pending.is_empty() {
                    0
                } else {
                    libc::POLLOUT
                },
            revents: 0,
        }
    }

    pub fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.master.read(buf) {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) || e.raw_os_error() == Some(libc::EIO) =>
            {
                Ok(0)
            }
            result => result,
        }
    }

    pub fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.pending.len() + bytes.len() > 2 * 1024 * 1024 {
            return Err(io::Error::other("Ввод терминала больше 2 МиБ"));
        }
        self.pending.extend(bytes);
        if !self.pending.is_empty() {
            match self.master.write(self.pending.as_slices().0) {
                Ok(n) => {
                    self.pending.drain(..n);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    pub fn exited(&mut self) -> io::Result<bool> {
        Ok(self.child.try_wait()?.is_some())
    }

    // Job control puts pipelines into separate process groups. Restrict
    // signalling to the private session created by setsid, including background jobs.
    #[cfg(target_os = "macos")]
    fn jobs(&self) -> Option<Vec<i32>> {
        let sid = self.child.id() as i32;
        let mut pids = vec![0i32; 4096];
        loop {
            // SAFETY: libproc takes a byte capacity and returns a PID count.
            let count = unsafe {
                libc::proc_listallpids(
                    pids.as_mut_ptr().cast(),
                    (pids.len() * size_of::<i32>()) as i32,
                )
            };
            if count <= 0 {
                return None;
            }
            if (count as usize) < pids.len() {
                pids.truncate(count as usize);
                break;
            }
            pids.resize(pids.len() * 2, 0);
        }
        pids.retain(|&pid| pid > 1 && pid != sid && unsafe { libc::getsid(pid) } == sid);
        Some(pids)
    }

    #[cfg(not(target_os = "macos"))]
    fn jobs(&self) -> Option<Vec<i32>> {
        let sid = self.child.id() as i32;
        Some(
            std::fs::read_dir("/proc")
                .ok()?
                .flatten()
                .filter_map(|p| p.file_name().to_str()?.parse::<i32>().ok())
                .filter(|&p| p > 1 && p != sid && unsafe { libc::getsid(p) } == sid)
                .collect(),
        )
    }

    pub fn busy(&self) -> bool {
        let fg = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        fg != self.child.id() as i32 || self.jobs().is_none_or(|jobs| !jobs.is_empty())
    }

    fn signal_jobs(&self, signal: i32) -> bool {
        let sid = self.child.id() as i32;
        let mut jobs = self.jobs().unwrap_or_default();
        let fg = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        if fg > 1 && fg != sid && !jobs.contains(&fg) {
            jobs.push(fg);
        }
        let mut alive = false;
        for pid in jobs {
            // Recheck identity immediately before signalling. No negative
            // PIDs: an unrelated process group must never receive this signal.
            unsafe {
                if libc::getsid(pid) == sid && libc::kill(pid, signal) == 0 {
                    alive = true;
                }
            }
        }
        alive
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        let sid = self.child.id() as i32;
        let jobs = self.signal_jobs(libc::SIGHUP);
        if matches!(self.child.try_wait(), Ok(None)) {
            unsafe {
                libc::kill(sid, libc::SIGHUP);
            }
        }
        if jobs {
            self.signal_jobs(libc::SIGTERM);
        }
        for _ in 0..15 {
            if self.child.try_wait().ok().flatten().is_some()
                && self.jobs().is_some_and(|p| p.is_empty())
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.signal_jobs(libc::SIGKILL);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
