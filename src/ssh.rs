#[cfg(test)]
mod tests {
    use super::*;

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

#[derive(Clone, Debug, Serialize, Deserialize)]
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

#[derive(Clone, Debug)]
pub(super) struct Transport {
    socket: String,
    host: String,
}

impl Transport {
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
        let mut cmd = Command::new("/usr/bin/ssh");
        cmd.args(self.args(false)).arg(command_line(
            "tmux",
            local.get_args().map(|arg| arg.to_string_lossy()),
        ));
        cmd
    }
}

pub(super) fn command_line(
    program: &str,
    args: impl IntoIterator<Item = impl AsRef<str>>,
) -> String {
    // OpenSSH passes a single command string to the remote login shell.
    let mut line = program.to_owned();
    for arg in args {
        line.push_str(" '");
        for ch in arg.as_ref().chars() {
            match ch {
                '\'' => line.push_str("'\\''"),
                '\\' => line.push_str("'\\\\'"),
                _ => line.push(ch),
            }
        }
        line.push('\'');
    }
    line
}

pub(super) struct Connection {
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
                transport: None,
                stop,
            },
            rx,
        )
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
        std::fs::write(&helper, include_str!("askpass.applescript"))?;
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
        if child.try_wait()?.is_some() {
            use std::io::{Read, Seek};
            let mut log = log;
            log.rewind()?;
            let mut message = String::new();
            log.take(4096).read_to_string(&mut message)?;
            anyhow::bail!("SSH disconnected: {}", message.trim());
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
