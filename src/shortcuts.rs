use warpui::keymap::Keystroke;

pub(super) fn is_text_shortcut(key: &Keystroke) -> bool {
    let primary = if cfg!(target_os = "macos") {
        key.cmd && !key.ctrl
    } else {
        key.ctrl && !key.cmd
    };
    primary && !key.alt && !key.meta
}

#[derive(Clone, Copy)]
pub(super) enum AppChord {
    Primary,
    Shifted,
    Alternate,
}

impl AppChord {
    pub(super) fn keystroke(self, key: &str) -> Keystroke {
        let mac = cfg!(target_os = "macos");
        Keystroke {
            key: key.to_owned(),
            cmd: mac,
            ctrl: !mac,
            shift: !mac || !matches!(self, Self::Primary),
            alt: !mac && matches!(self, Self::Alternate),
            ..Default::default()
        }
    }
}

pub(super) fn key_label(key: &Keystroke) -> String {
    if cfg!(target_os = "macos") {
        key.displayed()
    } else {
        key.displayed_expanded()
    }
}

#[derive(Clone, Copy)]
pub(super) enum Binding {
    App(AppChord, &'static str),
    Label(&'static str),
    Platform(&'static str, &'static str),
}

impl Binding {
    pub(super) fn displayed(self) -> String {
        match self {
            Self::App(chord, key) => key_label(&chord.keystroke(key)),
            Self::Label(label) => label.to_owned(),
            Self::Platform(mac, linux) => {
                if cfg!(target_os = "macos") {
                    mac.to_owned()
                } else {
                    linux.to_owned()
                }
            }
        }
    }
}

use AppChord::{Alternate, Primary, Shifted};
use Binding::{App, Label, Platform};

pub(super) type Rows = &'static [(&'static str, &'static [Binding])];

pub(super) const ESC: Binding = Label("Esc");
pub(super) const ENTER: Binding = Platform("Return", "Enter");
pub(super) const SHIFT_ENTER: Binding = Platform("⇧Return", "Shift + Enter");

pub(super) const GROUPS: &[(&str, Rows)] = &[
    (
        "Application",
        &[
            ("New window", &[App(Primary, "n")]),
            ("Show or hide sidebar", &[App(Shifted, "b")]),
            ("Open Settings", &[App(Primary, ",")]),
            ("Quit fterm", &[App(Primary, "q")]),
        ],
    ),
    (
        "Tabs & Panes",
        &[
            ("New tab", &[App(Primary, "t")]),
            ("Previous tab", &[App(Shifted, "[")]),
            ("Next tab", &[App(Shifted, "]")]),
            (
                "Switch to tab 1–8",
                &[Platform("⌘1–8", "Ctrl + Shift + 1–8")],
            ),
            ("Switch to last tab", &[App(Primary, "9")]),
            ("Split pane right", &[App(Primary, "d")]),
            ("Split pane down", &[App(Alternate, "d")]),
            ("Close active pane", &[App(Primary, "w")]),
        ],
    ),
    (
        "Terminal & Search",
        &[
            ("Find in active pane", &[App(Primary, "f")]),
            ("Next match", &[ENTER, App(Primary, "g")]),
            ("Previous match", &[SHIFT_ENTER, App(Alternate, "g")]),
            ("Close terminal search", &[ESC]),
            ("Copy selection or find match", &[App(Primary, "c")]),
            ("Paste into terminal", &[App(Primary, "v")]),
        ],
    ),
    (
        "Text Fields",
        &[
            ("Select all text", &[Platform("⌘A", "Ctrl + A")]),
            ("Cut selected text", &[Platform("⌘X", "Ctrl + X")]),
            (
                "Copy text",
                &[Platform("⌘C", "Ctrl + C / Ctrl + Shift + C")],
            ),
            (
                "Paste text",
                &[Platform("⌘V", "Ctrl + V / Ctrl + Shift + V")],
            ),
            ("Move cursor", &[Label("← / →")]),
            (
                "Move to start or end",
                &[Platform("Home / End, ⌘← / ⌘→", "Home / End")],
            ),
            ("Extend selection", &[Label("Shift + movement key")]),
            ("Delete text", &[Label("Backspace / Delete")]),
        ],
    ),
    (
        "Dialogs & Sidebar Search",
        &[
            ("Switch form fields", &[Label("Tab / Shift + Tab")]),
            ("Submit a form or apply an edited setting", &[ENTER]),
            ("Select the current folder in the picker", &[ENTER]),
            ("Open first sidebar search result", &[ENTER]),
            ("Cancel editing or dismiss a menu", &[ESC]),
            ("Close Settings when not editing", &[ENTER, ESC]),
            ("Cancel close confirmation", &[ENTER, ESC]),
            ("Dismiss error dialog", &[ENTER, ESC]),
            ("Copy error text", &[App(Primary, "c")]),
        ],
    ),
    (
        "Keyboard Hint Mode",
        &[
            ("Activate a hinted item", &[Label("Displayed letters")]),
            ("Remove the last hint letter", &[Label("Backspace")]),
            ("Dismiss hints", &[ESC, Label("Repeat hint shortcut")]),
        ],
    ),
    (
        "tmux",
        &[
            (
                "Focus an adjacent tmux pane",
                &[Label("Ctrl+B, then an arrow key")],
            ),
            ("Split tmux pane right", &[Label("Ctrl+B, then %")]),
            ("Split tmux pane down", &[Label("Ctrl+B, then \"")]),
            ("Cancel the tmux prefix", &[Label("Ctrl+B, then Esc")]),
            ("Send Ctrl+B to the pane", &[Label("Ctrl+B twice")]),
        ],
    ),
    (
        "Mouse Shortcuts",
        &[
            (
                "Open terminal link",
                &[Platform("⌘ + Click", "Ctrl + Click")],
            ),
            (
                "Zoom a plain terminal pane",
                &[Platform("⌘ + Scroll / Ctrl + Scroll", "Ctrl + Scroll")],
            ),
            (
                "Bypass terminal mouse capture",
                &[Label("Shift + mouse action")],
            ),
            ("Paste with the mouse", &[Label("Middle-click")]),
            (
                "Open terminal context menu",
                &[Label("Shift + Right-click")],
            ),
            ("Copy interface text", &[Label("Shift + Right-click")]),
        ],
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listed_app_chords_pass_the_dispatch_filter() {
        for &(_, rows) in GROUPS {
            for &(action, bindings) in rows {
                for &binding in bindings {
                    if let App(chord, key) = binding {
                        assert!(
                            crate::is_app_shortcut(&chord.keystroke(key)),
                            "{action}: {}",
                            binding.displayed()
                        );
                    }
                }
            }
        }
    }
}
