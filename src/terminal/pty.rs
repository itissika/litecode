//! portable-pty wrappers (always-on TerminalHub backend for human interactive terminals).

use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use portable_pty::{Child, CommandBuilder, MasterPty, NativePtySystem, PtySize, PtySystem};

use super::error::{TerminalError, TerminalResult};
use super::shell::ShellSpec;

/// Kill a child and its whole process group so no descendant outlives the call
/// (2.7). Falls back to plain `child.kill()` when the group kill is unavailable.
fn kill_process_group(child: &mut (dyn Child + Send + Sync)) -> TerminalResult<()> {
    let pid = child.process_id();
    if let Some(pid) = pid {
        #[cfg(unix)]
        {
            let _ = unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
        }
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .output();
        }
    }
    let _ = child.kill();
    Ok(())
}

/// Longest valid UTF-8 prefix of `pending`. A trailing incomplete sequence
/// (at most 3 bytes, `error_len == None`) stays in `pending` for the next
/// read. A genuinely invalid byte (`error_len == Some`) is emitted as U+FFFD
/// so the reader cannot stall on it.
fn drain_utf8(pending: &mut Vec<u8>) -> String {
    let mut out = String::new();
    loop {
        if pending.is_empty() {
            break;
        }
        match std::str::from_utf8(pending) {
            Ok(text) => {
                out.push_str(text);
                pending.clear();
                break;
            }
            Err(err) => {
                let valid = err.valid_up_to();
                if valid > 0 {
                    out.push_str(std::str::from_utf8(&pending[..valid]).expect("valid utf-8"));
                }
                match err.error_len() {
                    None => {
                        pending.drain(..valid);
                        break;
                    }
                    Some(error_len) => {
                        out.push('\u{FFFD}');
                        pending.drain(..valid + error_len);
                    }
                }
            }
        }
    }
    out
}

/// EOF / read-error flush: remaining bytes are lossy so a torn sequence at
/// the end of the stream still reaches the consumer.
fn flush_utf8(pending: &mut Vec<u8>) -> String {
    let out = String::from_utf8_lossy(pending).into_owned();
    pending.clear();
    out
}

fn emit_chunk(chunk: &str, on_data: &Option<Arc<dyn Fn(&str) + Send + Sync>>) {
    if chunk.is_empty() {
        return;
    }
    if let Some(cb) = on_data {
        cb(chunk);
    }
}

pub(crate) struct PtySession {
    pub id: String,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
    exit_code: Arc<Mutex<Option<u32>>>,
    alive: Arc<AtomicBool>,
    /// Dropped on close to join the reader.
    _reader: Option<JoinHandle<()>>,
}

impl PtySession {
    pub fn spawn_interactive(
        id: String,
        shell: &ShellSpec,
        cwd: &Path,
        cols: u16,
        rows: u16,
        on_data: Option<Arc<dyn Fn(&str) + Send + Sync>>,
        on_exit: Option<Arc<dyn Fn(Option<u32>) + Send + Sync>>,
    ) -> TerminalResult<Self> {
        let pty_system = NativePtySystem::default();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| TerminalError::Spawn(e.to_string()))?;

        let mut cmd = CommandBuilder::new(&shell.program);
        for a in &shell.args {
            cmd.arg(a);
        }
        cmd.cwd(cwd);

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| TerminalError::Spawn(e.to_string()))?;

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| TerminalError::Io(e.to_string()))?;
        let writer = Arc::new(Mutex::new(
            pair.master
                .take_writer()
                .map_err(|e| TerminalError::Io(e.to_string()))?,
        ));

        let exit_code = Arc::new(Mutex::new(None));
        let alive = Arc::new(AtomicBool::new(true));

        let exit_r = Arc::clone(&exit_code);
        let alive_r = Arc::clone(&alive);
        let id_r = id.clone();

        let reader = std::thread::Builder::new()
            .name(format!("pty-read-{id_r}"))
            .spawn(move || {
                let mut buf = [0u8; 4096];
                let mut pending: Vec<u8> = Vec::new();
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => {
                            emit_chunk(&flush_utf8(&mut pending), &on_data);
                            break;
                        }
                        Ok(n) => {
                            pending.extend_from_slice(&buf[..n]);
                            emit_chunk(&drain_utf8(&mut pending), &on_data);
                        }
                        Err(_) => {
                            emit_chunk(&flush_utf8(&mut pending), &on_data);
                            break;
                        }
                    }
                }
                alive_r.store(false, Ordering::SeqCst);
                if let Some(ref cb) = on_exit {
                    let code = *exit_r.lock().expect("exit lock");
                    cb(code);
                }
            })
            .map_err(|e| TerminalError::Spawn(e.to_string()))?;

        Ok(PtySession {
            id,
            writer,
            master: Mutex::new(pair.master),
            child: Mutex::new(child),
            exit_code,
            alive,
            _reader: Some(reader),
        })
    }

    pub fn write(&self, data: &[u8]) -> TerminalResult<()> {
        if !self.alive.load(Ordering::SeqCst) {
            return Err(TerminalError::Closed(self.id.clone()));
        }
        let mut w = self
            .writer
            .lock()
            .map_err(|_| TerminalError::Io("writer lock poisoned".into()))?;
        w.write_all(data)
            .map_err(|e| TerminalError::Io(e.to_string()))?;
        w.flush().map_err(|e| TerminalError::Io(e.to_string()))?;
        Ok(())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> TerminalResult<()> {
        let master = self
            .master
            .lock()
            .map_err(|_| TerminalError::Io("master lock poisoned".into()))?;
        master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| TerminalError::Io(e.to_string()))
    }

    pub fn exit_code(&self) -> Option<u32> {
        *self.exit_code.lock().expect("exit lock")
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub fn kill(&self) -> TerminalResult<()> {
        let mut child = self
            .child
            .lock()
            .map_err(|_| TerminalError::Io("child lock poisoned".into()))?;
        kill_process_group(child.as_mut())
    }

    pub fn try_reap(&self) {
        let mut child = match self.child.lock() {
            Ok(c) => c,
            Err(_) => return,
        };
        if let Ok(Some(status)) = child.try_wait() {
            let code = status.exit_code();
            *self.exit_code.lock().expect("exit lock") = Some(code);
            self.alive.store(false, Ordering::SeqCst);
        }
    }

    fn wait_join(&mut self) {
        let _ = self.kill();
        for _ in 0..100 {
            self.try_reap();
            if !self.alive.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if let Some(handle) = self._reader.take() {
            for _ in 0..150 {
                if handle.is_finished() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if handle.is_finished() {
                let _ = handle.join();
            } else {
                tracing::warn!(
                    "pty reader did not exit after close; detaching to avoid hang (2.7)"
                );
            }
        }
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.wait_join();
    }
}

#[cfg(test)]
mod tests {
    use super::drain_utf8;

    #[test]
    fn drain_utf8_keeps_a_cjk_character_split_across_chunks() {
        let mut pending = vec![0xE4, 0xBD];
        assert_eq!(drain_utf8(&mut pending), "");
        assert_eq!(pending, vec![0xE4, 0xBD]);
        pending.push(0xA0);
        pending.extend_from_slice(b"ab");
        assert_eq!(drain_utf8(&mut pending), "你ab");
        assert!(pending.is_empty());
    }
}
