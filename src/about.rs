pub const DESCRIPTION: &str = "A local terminal workspace for macOS.";
pub const DETAILS: &[&str] = &[
    "A nod to Mary Shelley's Frankenstein:",
    "fterm stitches WarpUI's interface to Alacritty's terminal core.",
    concat!("License: ", env!("CARGO_PKG_LICENSE")),
    "Works offline. No accounts, cloud services, or telemetry.",
];

#[cfg(target_os = "macos")]
pub fn install_menu(builder: &mut warpui::platform::AppBuilder) {
    use warpui::{
        keymap::Keystroke,
        platform::{
            TerminationMode,
            mac::AppExt,
            menu::{CustomMenuItem, Menu, MenuBar, MenuItem},
        },
    };

    builder.set_menu_bar_builder(|_| {
        MenuBar::new(vec![Menu::new(
            env!("CARGO_PKG_NAME"),
            vec![
                MenuItem::Custom(CustomMenuItem::new(
                    "About fterm",
                    |_| show_panel(),
                    |_, _| Default::default(),
                    None,
                )),
                MenuItem::Separator,
                MenuItem::Custom(CustomMenuItem::new(
                    "Open tmux Workspace",
                    crate::open_tmux,
                    |_, _| Default::default(),
                    None,
                )),
                MenuItem::Separator,
                MenuItem::Custom(CustomMenuItem::new(
                    "Quit fterm",
                    |ctx| ctx.terminate_app(TerminationMode::Cancellable, None),
                    |_, _| Default::default(),
                    Some(Keystroke::parse("cmd-q").expect("valid Quit shortcut")),
                )),
            ],
        )])
    });
}

#[cfg(target_os = "macos")]
fn show_panel() {
    use objc2::{AnyThread, MainThreadMarker, runtime::AnyObject};
    use objc2_app_kit::{
        NSAboutPanelOptionApplicationIcon, NSAboutPanelOptionApplicationName,
        NSAboutPanelOptionApplicationVersion, NSAboutPanelOptionCredits, NSAboutPanelOptionVersion,
        NSApplication, NSImage,
    };
    use objc2_foundation::{NSAttributedString, NSData, NSDictionary, NSString};

    let mtm = MainThreadMarker::new().expect("About menu runs on the AppKit main thread");
    let app = NSApplication::sharedApplication(mtm);
    let name = NSString::from_str(env!("CARGO_PKG_NAME"));
    let version = NSString::from_str(env!("CARGO_PKG_VERSION"));
    let build_number = NSString::from_str("");
    let contents = NSString::from_str(&format!("{DESCRIPTION}\n{}", DETAILS.join("\n")));
    let credits = NSAttributedString::initWithString(NSAttributedString::alloc(), &contents);
    let data = NSData::with_bytes(include_bytes!("../assets/fterm.png"));
    let icon = NSImage::initWithData(NSImage::alloc(), &data).expect("valid embedded app icon");

    // Each value matches the AppKit type required by its option key.
    unsafe {
        let options = NSDictionary::<NSString, AnyObject>::from_slices(
            &[
                NSAboutPanelOptionApplicationName,
                NSAboutPanelOptionApplicationVersion,
                NSAboutPanelOptionVersion,
                NSAboutPanelOptionCredits,
                NSAboutPanelOptionApplicationIcon,
            ],
            &[&name, &version, &build_number, &credits, &icon],
        );
        app.orderFrontStandardAboutPanelWithOptions(&options);
    }
}
