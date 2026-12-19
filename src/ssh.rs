#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_exit_distinguishes_failed_login_from_lost_connection() {
        assert_eq!(
            exit_message(false, b"Permission denied.\n", "exit status: 255"),
            "SSH connection failed: Permission denied."
        );
        assert_eq!(
            exit_message(true, b"", "exit status: 255"),
            "SSH disconnected: exit status: 255"
        );
    }

    #[test]
    fn ssh_config_validates_alias_user_and_port_before_launch() {
        let mut config = Config {
            host: "build-box".into(),
            user: String::new(),
            port: None,
        };
        config.validate().unwrap();
        let command = config.master(Path::new("/tmp/example"));
        assert!(!command.get_args().any(|arg| arg == "-l" || arg == "-p"));
        for host in ["", "-v", "name@host", "a b", "host\n"] {
            config.host = host.into();
            assert!(config.validate().is_err());
        }
        config.host = "::1".into();
        config.user = "user".into();
        config.port = Some(0);
        assert!(config.validate().is_err());
        config.port = Some(2222);
        config.validate().unwrap();
    }

    #[test]
    fn remote_tmux_preserves_shell_sensitive_names_and_literal_ids() {
        let ssh = Transport {
            socket: "/tmp/test".into(),
            host: "build".into(),
        };
        let mut local = Command::new("tmux");
        local.args(["-t", "$1", "-s", "dev's project #2;"]);
        let remote = ssh.tmux(&local);
        let line = remote.get_args().last().unwrap().to_str().unwrap();
        assert_eq!(line, "tmux '-t' '$1' '-s' 'dev'\\''s project #2;'");
    }

    #[test]
    fn remote_directory_is_literal_and_relative_to_remote_home() {
        let home = tempfile::tempdir().unwrap();
        let name = "项目 ' $HOME; #";
        std::fs::create_dir(home.path().join(name)).unwrap();
        for (path, valid) in [(format!("~/{name}"), true), ("~/missing".into(), false)] {
            let status = Command::new("sh")
                .args(["-c", &directory_command(&path, false)])
                .env("HOME", home.path())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert_eq!(status.success(), valid);
        }
    }
}

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    pub host: String,
    pub user: String,
    pub port: Option<u16>,
}

impl Config {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.host.is_empty()
                && !self.host.starts_with('-')
                && self
                    .host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_:".contains(&b)),
            "Enter an SSH host or config alias."
        );
        ensure!(
            !self.user.starts_with('-')
                && self
                    .user
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            "Invalid SSH username."
        );
        ensure!(self.port != Some(0), "Port must be 1–65535.");
        Ok(())
    }

    fn master(&self, socket: &Path) -> Command {
        let mut cmd = Command::new("/usr/bin/ssh");
        cmd.args(["-M", "-N", "-T", "-S"])
            .arg(socket)
            .args([
                "-oControlPersist=no",
                "-oForkAfterAuthentication=no",
                "-oConnectTimeout=15",
                "-oServerAliveInterval=15",
                "-oServerAliveCountMax=3",
                "-oNumberOfPasswordPrompts=1",
                "-oRemoteCommand=none",
            ])
            .env("SSH_ASKPASS_REQUIRE", "force")
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        if !self.user.is_empty() {
            cmd.arg("-l").arg(&self.user);
        }
        if let Some(port) = self.port {
            cmd.arg("-p").arg(port.to_string());
        }
        cmd.arg("--").arg(&self.host);
        cmd
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Transport {
    socket: String,
    host: String,
}

pub(super) fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn directory_command(path: &str, interactive: bool) -> String {
    let mut script = if path.starts_with('/') {
        String::from(r#"cd "$1""#)
    } else {
        String::from(r#"cd "$HOME/$1""#)
    };
    if interactive {
        script.push_str(r#" && exec "$SHELL" -l"#);
    }
    let value = path.strip_prefix("~/").unwrap_or(path);
    format!("sh -c {} sh {}", quote(&script), quote(value))
}

impl Transport {
    pub fn has_control_socket(&self) -> bool {
        Path::new(&self.socket).exists()
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn tmux_missing(&self) -> Result<bool> {
        // An SSH failure or a broken executable must not silently change the backend.
        let check = r#"command -v tmux >/dev/null && exit 1
IFS=:
set -f
for dir in $PATH; do
    test -e "${dir:-.}/tmux" && exit 1
done
exit 0"#;
        let output = Command::new("/usr/bin/ssh")
            .args(self.args(false))
            .arg(format!("sh -c {}", quote(check)))
            .stdin(Stdio::null())
            .output()?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => anyhow::bail!(
                "Cannot check remote tmux: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        }
    }

    pub fn shell_args(&self, directory: Option<&str>) -> Vec<String> {
        let mut args = self.args(true);
        if let Some(path) = directory.filter(|p| !matches!(*p, "~" | "~/")) {
            args.push(directory_command(path, true));
        }
        args
    }

    pub fn check_directory(&self, path: &str) -> Result<()> {
        let output = Command::new("/usr/bin/ssh")
            .args(self.args(false))
            .arg(directory_command(path, false))
            .stdin(Stdio::null())
            .output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(())
    }

    pub fn args(&self, interactive: bool) -> Vec<String> {
        // Never start a second connection if the authenticated master is gone.
        [
            "-F",
            "/dev/null",
            "-S",
            &self.socket,
            "-oBatchMode=yes",
            "-oProxyCommand=false",
            if interactive { "-tt" } else { "-T" },
            "--",
            &self.host,
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    }

    pub fn tmux(&self, local: &Command) -> Command {
        // OpenSSH sends a single command string to the remote login shell.
        let mut line = String::from("tmux");
        for arg in local.get_args() {
            line.push(' ');
            line.push_str(&quote(&arg.to_string_lossy()));
        }
        let mut cmd = Command::new("/usr/bin/ssh");
        cmd.args(self.args(false)).arg(line);
        cmd
    }
}

pub(super) struct Connection {
    pub id: uuid::Uuid,
    pub transport: Option<Transport>,
    stop: mpsc::Sender<()>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

impl Connection {
    pub fn start(config: Config) -> (Self, async_channel::Receiver<Result<Transport>>) {
        let (stop, cancel) = mpsc::channel();
        let (tx, rx) = async_channel::unbounded();
        thread::spawn(move || {
            if let Err(err) = run(config, cancel, &tx) {
                let _ = tx.send_blocking(Err(err));
            }
        });
        (
            Self {
                id: uuid::Uuid::new_v4(),
                transport: None,
                stop,
            },
            rx,
        )
    }
}

fn exit_message(connected: bool, stderr: &[u8], status: impl std::fmt::Display) -> String {
    let reason = if connected {
        "SSH disconnected"
    } else {
        "SSH connection failed"
    };
    let text = String::from_utf8_lossy(stderr);
    match text.trim() {
        "" => format!("{reason}: {status}"),
        detail => format!("{reason}: {detail}"),
    }
}

fn run(
    config: Config,
    cancel: mpsc::Receiver<()>,
    tx: &async_channel::Sender<Result<Transport>>,
) -> Result<()> {
    config.validate()?;
    let dir = tempfile::Builder::new()
        .prefix("fterm-")
        .tempdir_in("/tmp")?;
    let socket = dir.path().join("ssh");
    let mut cmd = config.master(&socket);
    #[cfg(target_os = "macos")]
    if std::env::var_os("SSH_ASKPASS").is_none() {
        use std::os::unix::fs::PermissionsExt;
        let helper = dir.path().join("askpass");
        std::fs::write(&helper, include_str!("askpass.js"))?;
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700))?;
        cmd.env("SSH_ASKPASS", helper);
    }
    let log = tempfile::tempfile_in(dir.path())?;
    let mut child = cmd
        .stderr(log.try_clone()?)
        .spawn()
        .context("Cannot start OpenSSH")?;
    let mut ready = false;
    loop {
        if let Some(status) = child.try_wait()? {
            use std::io::{Read, Seek};
            let mut log = log;
            log.rewind()?;
            let mut message = Vec::new();
            log.take(4096).read_to_end(&mut message)?;
            anyhow::bail!(exit_message(ready, &message, status));
        }
        if !ready && socket.exists() {
            ready = true;
            let _ = tx.send_blocking(Ok(Transport {
                socket: socket.display().to_string(),
                host: config.host.clone(),
            }));
        }
        if !matches!(
            cancel.recv_timeout(Duration::from_millis(if ready { 500 } else { 80 })),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            let _ = child.kill();
            child.wait()?;
            return Ok(());
        }
    }
}
