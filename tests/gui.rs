#[cfg_attr(target_os = "macos", path = "gui/macos.rs")]
#[cfg_attr(target_os = "linux", path = "gui/wayland.rs")]
mod platform;

fn main() -> anyhow::Result<()> {
    platform::run()
}
