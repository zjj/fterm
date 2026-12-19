#[cfg_attr(target_os = "macos", path = "gui/macos.rs")]
#[cfg_attr(target_os = "linux", path = "gui/wayland.rs")]
mod platform;

fn main() -> anyhow::Result<()> {
    if std::env::args().nth(1).as_deref() == Some("--isolated-tmux") {
        // Keep socket paths short enough for macOS and clean them up even if the GUI aborts.
        let dir = tempfile::Builder::new()
            .prefix("fterm-gui-")
            .tempdir_in("/tmp")?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .env("TMUX_TMPDIR", dir.path())
            .env("FTERM_TEST_TMUX_DIR", dir.path())
            .status()?;
        anyhow::ensure!(status.success(), "Native GUI tests failed: {status}");
        return Ok(());
    }
    platform::run()
}
