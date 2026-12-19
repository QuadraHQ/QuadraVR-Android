use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use super::{CHILD_ENV, JobKind, Settings};

pub struct Job {
    pub kind: JobKind,
    child: Child,
    output: UnixStream,
    pending: Vec<u8>,
    started: Instant,
    sampled: Instant,
    usage: crate::metrics::ProcessUsage,
    pub cpu: Option<f64>,
    pub ram: Option<u64>,
}

impl Job {
    pub fn start(kind: JobKind, settings: &Settings, library: Option<&Path>) -> Result<Self> {
        if kind == JobKind::Roblox && library.is_none() {
            bail!("no Roblox library to launch; open the launcher with quadrahq-vr tui <libroblox.so>");
        }
        let (output, writer) = UnixStream::pair()?;
        output.set_nonblocking(true)?;
        let stderr = OwnedFd::from(writer.try_clone()?);
        let stdout = OwnedFd::from(writer);
        let mut command = Command::new(std::env::current_exe()?);
        command
            .arg(kind.command())
            .env(CHILD_ENV, "1")
            .env("QUADRAHQ_VR_NO_SPLASH", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
        if let Some(library) = library.filter(|_| kind == JobKind::Roblox) {
            command.arg(library).args(["--fps", settings.fps()]);
            if settings.flat {
                command.arg("--flat");
            }
        }
        let child = command.spawn().context("starting the launcher task")?;
        let now = Instant::now();
        let usage = crate::metrics::ProcessUsage::new(child.id());
        Ok(Self {
            kind,
            child,
            output,
            pending: Vec::new(),
            started: now,
            sampled: now,
            usage,
            cpu: None,
            ram: None,
        })
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    pub fn sample(&mut self) {
        let now = Instant::now();
        if now.duration_since(self.sampled) < Duration::from_millis(500) {
            return;
        }
        self.sampled = now;
        (self.cpu, self.ram) = self.usage.sample(now, true, true);
    }

    pub fn read(&mut self, mut line: impl FnMut(&str)) -> Result<Option<ExitStatus>> {
        let mut buffer = [0; 8192];
        for _ in 0..32 {
            let read = match self.output.read(&mut buffer) {
                Ok(0) => {
                    if !self.pending.is_empty() {
                        line(&String::from_utf8_lossy(&self.pending));
                        self.pending.clear();
                    }
                    return Ok(self.child.try_wait()?);
                }
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error).context("reading runtime output"),
            };
            for part in buffer[..read].split_inclusive(|&byte| byte == b'\n') {
                let remaining = 8192usize.saturating_sub(self.pending.len());
                self.pending.extend_from_slice(&part[..part.len().min(remaining)]);
                if part.ends_with(b"\n") {
                    line(String::from_utf8_lossy(&self.pending).trim_end_matches(['\r', '\n']));
                    self.pending.clear();
                }
            }
        }
        Ok(None)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
