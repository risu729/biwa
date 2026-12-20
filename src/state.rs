use crate::Result;
use chrono::{DateTime, Utc};
use color_eyre::eyre::Context as _;
use core::time::Duration;
use nix::errno::Errno;
use nix::sys::signal::{self, Signal};
use nix::unistd::Pid;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::{env, process};
use tracing::{debug, warn};

/// A tracked remote project connection.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Connection {
    /// Hostname or IP address of the SSH server.
    pub host: String,
    /// Username for the SSH connection.
    pub user: String,
    /// Port used for the SSH connection.
    pub port: u16,
    /// The full remote project directory path.
    pub remote_dir: String,
    /// Timestamp of the last time this connection was used.
    pub last_used: DateTime<Utc>,
}

/// Persisted connection tracking state.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct State {
    /// All tracked remote project connections.
    pub connections: Vec<Connection>,
}

/// Connections list filename under the state directory.
const CONNECTIONS_FILE: &str = "connections.json";

/// Lock filename for connection state read-modify-write updates.
const CONNECTIONS_LOCK_FILE: &str = "connections.lock";

/// PID filename for the background cleanup daemon.
pub const PID_FILE: &str = "clean.pid";

/// Returns the default biwa state directory based on platform conventions.
#[must_use]
pub fn default_state_dir() -> PathBuf {
    dirs::state_dir()
        .or_else(|| {
            homedir::my_home()
                .ok()
                .flatten()
                .map(|home| home.join(".local/state"))
        })
        .unwrap_or_else(|| {
            warn!("Could not resolve state directory; using cwd/.local/state/biwa");
            env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(".local/state")
        })
        .join("biwa")
}

/// Returns the path to the connections file.
fn connections_file_path(state_dir: &Path) -> PathBuf {
    state_dir.join(CONNECTIONS_FILE)
}

/// Returns the path to the connection state lock file.
fn connections_lock_file_path(state_dir: &Path) -> PathBuf {
    state_dir.join(CONNECTIONS_LOCK_FILE)
}

/// Returns the path to the PID file for the cleanup daemon.
#[must_use]
pub fn pid_file_path(state_dir: &Path) -> PathBuf {
    state_dir.join(PID_FILE)
}

/// Loads persisted state from disk, returning empty state if the file does not exist.
pub fn load_state(state_dir: &Path) -> Result<State> {
    let path = connections_file_path(state_dir);
    if !path.exists() {
        return Ok(State::default());
    }
    let contents = fs::read_to_string(&path)
        .wrap_err_with(|| format!("Failed to read state: {}", path.display()))?;
    serde_json::from_str(&contents)
        .wrap_err_with(|| format!("Failed to parse state: {}", path.display()))
}

/// Saves state to disk atomically by writing to a temporary file first.
pub fn save_state(state_dir: &Path, state: &State) -> Result<()> {
    let path = connections_file_path(state_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .wrap_err_with(|| format!("Failed to create state directory: {}", parent.display()))?;
    }
    let contents = serde_json::to_string_pretty(state).wrap_err("Failed to serialize state")?;
    let tmp_path = state_dir.join(format!("{CONNECTIONS_FILE}.{}.tmp", process::id()));
    fs::write(&tmp_path, &contents)
        .wrap_err_with(|| format!("Failed to write state: {}", tmp_path.display()))?;
    fs::rename(&tmp_path, &path).wrap_err_with(|| {
        format!(
            "Failed to rename state file: {} -> {}",
            tmp_path.display(),
            path.display()
        )
    })?;
    debug!(path = %path.display(), "Saved state");
    Ok(())
}

/// Runs a state mutation while holding the connection state lock.
fn with_state_lock<T>(state_dir: &Path, f: impl FnOnce() -> Result<T>) -> Result<T> {
    let path = connections_lock_file_path(state_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .wrap_err_with(|| format!("Failed to create state directory: {}", parent.display()))?;
    }

    let lock_file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .wrap_err_with(|| format!("Failed to open state lock: {}", path.display()))?;
    lock_file
        .lock()
        .wrap_err_with(|| format!("Failed to lock state: {}", path.display()))?;

    f()
}

/// Records a connection, upserting by `(host, user, port, remote_dir)`.
pub fn record_connection(
    state_dir: &Path,
    host: &str,
    user: &str,
    port: u16,
    remote_dir: &str,
) -> Result<()> {
    with_state_lock(state_dir, || {
        let mut state = load_state(state_dir)?;
        let now = Utc::now();

        if let Some(existing) = state.connections.iter_mut().find(|c| {
            c.host == host && c.user == user && c.port == port && c.remote_dir == remote_dir
        }) {
            existing.last_used = now;
            debug!(
                host,
                user, port, remote_dir, "Updated existing connection in state"
            );
        } else {
            state.connections.push(Connection {
                host: host.to_owned(),
                user: user.to_owned(),
                port,
                remote_dir: remote_dir.to_owned(),
                last_used: now,
            });
            debug!(
                host,
                user, port, remote_dir, "Added new connection to state"
            );
        }

        save_state(state_dir, &state)
    })
}

/// Returns connections that have not been used within the given threshold.
#[must_use]
pub fn stale_connections(state: &State, threshold: Duration) -> Vec<&Connection> {
    let now = Utc::now();
    state
        .connections
        .iter()
        .filter(|c| {
            let age = now.signed_duration_since(c.last_used);
            // Convert chrono::Duration to std::time::Duration for comparison.
            age.to_std().is_ok_and(|std_age| std_age > threshold)
        })
        .collect()
}

/// Removes connections for `remote_dirs` that match the given SSH target.
///
/// `remote_dir` alone is not unique across hosts or accounts; entries for other
/// targets are preserved.
pub fn remove_connections_for_target(
    state_dir: &Path,
    host: &str,
    user: &str,
    port: u16,
    remote_dirs: &[&str],
) -> Result<()> {
    with_state_lock(state_dir, || {
        let mut state = load_state(state_dir)?;
        let before = state.connections.len();
        state.connections.retain(|c| {
            if c.host == host && c.user == user && c.port == port {
                !remote_dirs.contains(&c.remote_dir.as_str())
            } else {
                true
            }
        });
        let removed = before.saturating_sub(state.connections.len());
        if removed > 0 {
            debug!(removed, "Removed connections from state");
            save_state(state_dir, &state)?;
        }
        Ok(())
    })
}

/// Writes the current process PID to the PID file.
///
/// Returns `true` if a daemon was already running (does not write the PID file in that case).
pub fn write_pid_file(state_dir: &Path) -> Result<bool> {
    let path = pid_file_path(state_dir);

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .wrap_err_with(|| format!("Failed to create PID directory: {}", parent.display()))?;
    }

    let pid = process::id();
    let mut removed_stale_pid = false;
    loop {
        match create_pid_file(&path, pid) {
            Ok(()) => {
                debug!(pid, path = %path.display(), "Wrote PID file");
                return Ok(false);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if is_daemon_running(state_dir) {
                    return Ok(true);
                }
                if removed_stale_pid {
                    return Ok(true);
                }
                remove_stale_pid_file(&path)?;
                removed_stale_pid = true;
            }
            Err(e) => {
                return Err(e)
                    .wrap_err_with(|| format!("Failed to write PID file: {}", path.display()));
            }
        }
    }
}

/// Creates a PID file only if it does not already exist.
fn create_pid_file(path: &Path, pid: u32) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(pid.to_string().as_bytes())
}

/// Removes a stale PID file so a fresh daemon can take ownership.
fn remove_stale_pid_file(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => {
            Err(e).wrap_err_with(|| format!("Failed to remove stale PID file: {}", path.display()))
        }
    }
}

/// Removes the PID file.
pub fn remove_pid_file(state_dir: &Path) {
    let path = pid_file_path(state_dir);
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            warn!(error = %e, path = %path.display(), "Failed to remove PID file");
        }
    }
}

/// Returns whether a live process matches the cleanup daemon command line.
#[cfg(target_os = "linux")]
fn process_matches_cleanup_daemon(pid: i32) -> bool {
    let Ok(cmdline) = fs::read(format!("/proc/{pid}/cmdline")) else {
        return false;
    };
    let args: Vec<String> = cmdline
        .split(|b| *b == b'\0')
        .filter(|arg| !arg.is_empty())
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .collect();
    cleanup_daemon_args_match(&args)
}

/// Returns whether a live process matches the cleanup daemon command line.
#[cfg(not(target_os = "linux"))]
const fn process_matches_cleanup_daemon(_pid: i32) -> bool {
    // Non-Linux platforms do not have `/proc/<pid>/cmdline`; preserve the
    // previous PID-file behavior there rather than disabling daemon detection.
    true
}

/// Returns whether command-line arguments look like the detached cleanup daemon.
#[cfg(any(target_os = "linux", test))]
fn cleanup_daemon_args_match(args: &[String]) -> bool {
    let mut args = args.iter();
    args.any(|arg| arg == "clean") && args.any(|arg| arg == "--auto")
}

/// Returns `true` if a cleanup daemon is currently running.
///
/// Uses `kill(pid, 0)` to probe the process. `ESRCH` means the process does
/// not exist. On Linux, a live PID must also have the expected `biwa clean
/// --auto` command line so a stale PID file cannot point at an unrelated
/// process after PID reuse.
#[must_use]
pub fn is_daemon_running(state_dir: &Path) -> bool {
    read_daemon_pid(state_dir).is_some_and(|pid| {
        match signal::kill(Pid::from_raw(pid), None) {
            // ESRCH: no such process — definitely not running.
            Err(Errno::ESRCH) => false,
            // Ok or EPERM means a process exists; verify it is the cleanup daemon.
            Ok(()) | Err(Errno::EPERM) => process_matches_cleanup_daemon(pid),
            Err(e) => {
                warn!(
                    error = %e,
                    pid,
                    "Cannot probe cleanup daemon process; treating PID file as stale"
                );
                false
            }
        }
    })
}

/// Reads the daemon PID from the PID file.
#[must_use]
pub fn read_daemon_pid(state_dir: &Path) -> Option<i32> {
    let path = pid_file_path(state_dir);
    let Ok(contents) = fs::read_to_string(&path) else {
        return None;
    };
    contents.trim().parse::<i32>().ok()
}

/// Kills the running cleanup daemon if one exists.
pub fn kill_daemon(state_dir: &Path) {
    let Some(pid) = read_daemon_pid(state_dir) else {
        return;
    };
    let nix_pid = Pid::from_raw(pid);
    match signal::kill(nix_pid, None) {
        Ok(()) => {
            if !process_matches_cleanup_daemon(pid) {
                warn!(
                    pid,
                    "Cleanup daemon PID points at a different process; removing stale PID file"
                );
                remove_pid_file(state_dir);
                return;
            }
            debug!(pid, "Sending SIGTERM to cleanup daemon");
            match signal::kill(nix_pid, Signal::SIGTERM) {
                Ok(()) => remove_pid_file(state_dir),
                Err(e) => {
                    warn!(
                        error = %e,
                        pid,
                        "Failed to send SIGTERM to cleanup daemon; keeping PID file"
                    );
                }
            }
        }
        Err(Errno::ESRCH) => {
            debug!(pid, "Stale cleanup daemon PID; removing PID file");
            remove_pid_file(state_dir);
        }
        Err(Errno::EPERM) => {
            warn!(
                pid,
                "Cleanup daemon PID cannot be signaled; removing stale PID file"
            );
            remove_pid_file(state_dir);
        }
        Err(e) => {
            warn!(
                error = %e,
                pid,
                "Cannot probe cleanup daemon process; keeping PID file"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serial_test::serial;
    use std::thread;

    #[test]
    #[serial]
    fn record_and_load_connection() {
        let dir = tempfile::tempdir().unwrap();

        record_connection(dir.path(), "host", "user", 22, "/remote/dir").unwrap();
        let state = load_state(dir.path()).unwrap();
        assert_eq!(state.connections.len(), 1);
        let first = state.connections.first().unwrap();
        assert_eq!(first.host, "host");
        assert_eq!(first.remote_dir, "/remote/dir");
    }

    #[test]
    #[serial]
    fn upsert_updates_timestamp() {
        let dir = tempfile::tempdir().unwrap();

        record_connection(dir.path(), "host", "user", 22, "/remote/dir").unwrap();
        let state1 = load_state(dir.path()).unwrap();
        let ts1 = state1.connections.first().unwrap().last_used;

        // Tiny delay so timestamp differs.
        thread::sleep(Duration::from_millis(10));
        record_connection(dir.path(), "host", "user", 22, "/remote/dir").unwrap();
        let state2 = load_state(dir.path()).unwrap();
        assert_eq!(state2.connections.len(), 1);
        assert!(state2.connections.first().unwrap().last_used >= ts1);
    }

    #[test]
    #[serial]
    fn stale_connections_filters_by_age() {
        let mut state = State::default();
        state.connections.push(Connection {
            host: "host".to_owned(),
            user: "user".to_owned(),
            port: 22,
            remote_dir: "/old".to_owned(),
            last_used: Utc::now() - chrono::Duration::days(31),
        });
        state.connections.push(Connection {
            host: "host".to_owned(),
            user: "user".to_owned(),
            port: 22,
            remote_dir: "/new".to_owned(),
            last_used: Utc::now(),
        });
        let stale = stale_connections(&state, Duration::from_hours(30 * 24));
        assert_eq!(stale.len(), 1);
        assert_eq!(stale.first().unwrap().remote_dir, "/old");
    }

    #[test]
    #[serial]
    fn remove_connections_from_state() {
        let dir = tempfile::tempdir().unwrap();

        record_connection(dir.path(), "host", "user", 22, "/dir1").unwrap();
        record_connection(dir.path(), "host", "user", 22, "/dir2").unwrap();
        remove_connections_for_target(dir.path(), "host", "user", 22, &["/dir1"]).unwrap();
        let state = load_state(dir.path()).unwrap();
        assert_eq!(state.connections.len(), 1);
        assert_eq!(state.connections.first().unwrap().remote_dir, "/dir2");
    }

    #[test]
    #[serial]
    fn cleanup_daemon_args_match_accepts_daemon_cmdline() {
        assert!(cleanup_daemon_args_match(&[
            "/tmp/biwa".to_owned(),
            "clean".to_owned(),
            "--auto".to_owned(),
            "--quiet".to_owned()
        ]));
    }

    #[test]
    #[serial]
    fn cleanup_daemon_args_match_rejects_other_commands() {
        assert!(!cleanup_daemon_args_match(&[
            "/tmp/biwa".to_owned(),
            "sync".to_owned()
        ]));
        assert!(!cleanup_daemon_args_match(&[
            "/tmp/biwa".to_owned(),
            "--auto".to_owned(),
            "clean".to_owned()
        ]));
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[serial]
    fn is_daemon_running_ignores_unrelated_live_pid() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path()).unwrap();
        fs::write(pid_file_path(dir.path()), process::id().to_string()).unwrap();

        assert!(!is_daemon_running(dir.path()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[serial]
    fn write_pid_file_replaces_unrelated_live_pid() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path()).unwrap();
        fs::write(pid_file_path(dir.path()), process::id().to_string()).unwrap();

        assert!(!write_pid_file(dir.path()).unwrap());
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[serial]
    fn kill_daemon_never_signals_an_unrelated_live_pid() {
        // PIDs get reused, so a live process that is not `biwa clean --auto`
        // must only cost us the stale PID file — never a SIGTERM.
        //
        // The PID under test is this test binary's own. If the command-line
        // check regresses, this test does not fail: the whole unit-test binary
        // dies with `signal: 15 (SIGTERM)` instead. Treat that opaque failure as
        // a broken `process_matches_cleanup_daemon` guard.
        let dir = tempfile::tempdir().unwrap();
        fs::write(pid_file_path(dir.path()), process::id().to_string()).unwrap();

        kill_daemon(dir.path());

        assert!(!pid_file_path(dir.path()).exists());
        // Reaching this line proves the test process was not signaled.
        assert!(!is_daemon_running(dir.path()));
    }

    #[test]
    #[serial]
    fn kill_daemon_clears_a_stale_pid_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(pid_file_path(dir.path()), i32::MAX.to_string()).unwrap();

        kill_daemon(dir.path());

        assert!(!pid_file_path(dir.path()).exists());
    }

    #[test]
    #[serial]
    fn write_pid_file_replaces_stale_pid() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path()).unwrap();
        fs::write(pid_file_path(dir.path()), i32::MAX.to_string()).unwrap();

        assert!(!write_pid_file(dir.path()).unwrap());
        let pid = fs::read_to_string(pid_file_path(dir.path())).unwrap();
        assert_eq!(pid, process::id().to_string());
    }
}
