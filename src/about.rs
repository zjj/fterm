pub const ICON_PATH: &str = "fterm.png";
pub const ICON_BYTES: &[u8] = include_bytes!("../assets/fterm.png");
pub(super) const REPOSITORY_URL: &str = "https://github.com/zjj/fterm";
pub(super) const CHECK_FOR_UPDATES_LABEL: &str = "Check for Updates…";
#[cfg(target_os = "macos")]
pub const DESCRIPTION: &str = "A local terminal workspace for macOS.";
#[cfg(target_os = "linux")]
pub const DESCRIPTION: &str = "A local terminal workspace for Wayland.";
pub const DETAILS: &[&str] = &[
    "A nod to Mary Shelley's Frankenstein:",
    "fterm stitches WarpUI's interface to Alacritty's terminal core.",
    concat!("License: ", env!("CARGO_PKG_LICENSE")),
    "Works offline. No accounts, cloud services, or telemetry.",
];
pub const LINKS: [(&str, &str, &str); 2] = [
    ("about_github", "github.com/zjj/fterm", REPOSITORY_URL),
    (
        "about_issue",
        "Report an issue",
        "https://github.com/zjj/fterm/issues/new",
    ),
];

pub fn open_link(url: &str) -> bool {
    #[cfg(target_os = "macos")]
    return warpui::platform::mac::Window::open_url(url);
    #[cfg(target_os = "linux")]
    return warpui::windowing::winit::delegate::open_url_in_system(url);
}

#[cfg(target_os = "macos")]
pub fn install_menu(builder: &mut warpui::platform::AppBuilder) {
    use crate::workspace;
    use warpui::{
        keymap::Keystroke,
        platform::{
            TerminationMode,
            mac::AppExt,
            menu::{CustomMenuItem, Menu, MenuBar, MenuItem, MenuItemPropertyChanges},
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
                MenuItem::Custom(CustomMenuItem::new(
                    CHECK_FOR_UPDATES_LABEL,
                    workspace::check_for_updates,
                    |_, ctx| MenuItemPropertyChanges {
                        disabled: Some(workspace::update_check_is_blocked(ctx)),
                        ..Default::default()
                    },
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
        NSApplication, NSImage, NSLinkAttributeName,
    };
    use objc2_foundation::{NSData, NSDictionary, NSMutableAttributedString, NSRange, NSString};

    let mtm = MainThreadMarker::new().expect("About menu runs on the AppKit main thread");
    let app = NSApplication::sharedApplication(mtm);
    let name = NSString::from_str(env!("CARGO_PKG_NAME"));
    let version = NSString::from_str(env!("CARGO_PKG_VERSION"));
    let build_number = NSString::from_str("");
    let mut contents = format!("{DESCRIPTION}\n{}", DETAILS.join("\n"));
    let ranges = LINKS.map(|(_, label, url)| {
        contents.push('\n');
        let range = NSRange::new(
            contents.encode_utf16().count(),
            label.encode_utf16().count(),
        );
        contents.push_str(label);
        (range, url)
    });
    let credits = NSMutableAttributedString::initWithString(
        NSMutableAttributedString::alloc(),
        &NSString::from_str(&contents),
    );
    for (range, url) in ranges {
        // AppKit accepts an NSString URL for a link; the range spans its label in UTF-16.
        unsafe {
            credits.addAttribute_value_range(NSLinkAttributeName, &NSString::from_str(url), range);
        }
    }
    let data = NSData::with_bytes(ICON_BYTES);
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
