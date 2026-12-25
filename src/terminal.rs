use std::cell::{Cell, RefCell};
use std::os::fd::{AsRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Boundary, Column, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::search::RegexSearch;
use alacritty_terminal::{Term, command::Processor, tty};
use anyhow::{Result, ensure};
use async_channel::Sender;
use warpui::{elements::MouseStateHandle, keymap::Keystroke};

#[cfg(target_os = "macos")]
use crate::proc;

pub(super) fn dropped_paths_text(paths: &[String]) -> Result<String> {
    ensure!(
        !paths.is_empty(),
        "Drop a file or folder to insert its path."
    );
    paths
        .iter()
        .map(|path| {
            ensure!(
                Path::new(path).is_absolute() && !path.chars().any(char::is_control),
                "Dropped paths must be absolute and contain no control characters."
            );
            Ok(
                if path
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
                {
                    path.clone()
                } else {
                    // Quoting literal backslashes outside the string works in fish as well.
                    path.split('\\')
                        .map(crate::ssh::quote)
                        .collect::<Vec<_>>()
                        .join("\\\\")
                },
            )
        })
        .collect::<Result<Vec<_>>>()
        .map(|paths| paths.join(" "))
}

fn known_shell(name: &[u8]) -> bool {
    matches!(
        name,
        b"bash" | b"zsh" | b"sh" | b"fish" | b"dash" | b"ksh" | b"tcsh" | b"nu"
    )
}

#[cfg(target_os = "macos")]
fn idle_shell(pid: i32, foreground: i32) -> bool {
    let mut name = [0u8; 64];
    let len = unsafe { libc::proc_name(foreground, name.as_mut_ptr().cast(), name.len() as u32) };
    if len <= 0 || !known_shell(&name[..len as usize]) {
        return false;
    }
    let child = |pid| {
        let mut children = [0i32; 2];
        let n = unsafe {
            libc::proc_listchildpids(
                pid,
                children.as_mut_ptr().cast(),
                std::mem::size_of_val(&children) as i32,
            )
        };
        (n, children[0])
    };
    // The default macOS PTY launches login, whose child is the interactive shell.
    (foreground == pid || child(pid) == (1, foreground)) && child(foreground).0 == 0
}

#[cfg(target_os = "linux")]
fn idle_shell(pid: i32, foreground: i32) -> bool {
    if pid != foreground {
        return false;
    }
    let process = format!("/proc/{pid}");
    std::fs::read(format!("{process}/comm"))
        .is_ok_and(|name| known_shell(name.strip_suffix(b"\n").unwrap_or(&name)))
        && std::fs::read_dir(format!("{process}/task")).is_ok_and(|mut tasks| {
            tasks.all(|task| {
                task.is_ok_and(|task| {
                    std::fs::read(task.path().join("children"))
                        .is_ok_and(|children| children.iter().all(u8::is_ascii_whitespace))
                })
            })
        })
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct GridSize(pub usize, pub usize, pub [u16; 2]);

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.1
    }
    fn screen_lines(&self) -> usize {
        self.1
    }
    fn columns(&self) -> usize {
        self.0
    }
}

impl GridSize {
    pub fn window(self) -> WindowSize {
        WindowSize {
            num_lines: self.1 as u16,
            num_cols: self.0 as u16,
            cell_width: self.2[0],
            cell_height: self.2[1],
        }
    }
}

#[derive(Clone)]
pub struct Proxy {
    id: u64,
    tx: Sender<(u64, Event)>,
}

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        // The receiver is dropped when Warp closes the owning window.
        let _ = self.tx.try_send((self.id, event));
    }
}

pub struct Session {
    pub(super) remote: bool,
    pub grid: Arc<FairMutex<Term<Proxy>>>,
    pub size: Cell<GridSize>,
    backend: Backend,
}

enum Backend {
    Local {
        sender: EventLoopSender,
        pid: i32,
        master: RawFd,
    },
    Tmux {
        id: u64,
        pid: i32,
        directory: RefCell<Option<PathBuf>>,
        commands: crate::tmux::Commands,
        parser: Box<RefCell<Processor>>,
    },
}

impl Session {
    fn new_grid(proxy: Proxy, size: GridSize) -> Arc<FairMutex<Term<Proxy>>> {
        Arc::new(FairMutex::new(Term::new(
            alacritty_terminal::term::Config {
                kitty_keyboard: true,
                ..Default::default()
            },
            &size,
            proxy,
        )))
    }

    pub fn start(
        id: u64,
        tx: Sender<(u64, Event)>,
        size: GridSize,
        options: tty::Options,
    ) -> anyhow::Result<Self> {
        let proxy = Proxy { id, tx };
        let grid = Self::new_grid(proxy.clone(), size);
        let pty = tty::new(&options, size.window(), id)?;
        let pid = pty.child().id() as i32;
        let master = pty.file().as_raw_fd();
        let io = EventLoop::new(grid.clone(), proxy, pty, true, false)?;
        let sender = io.channel();
        io.spawn();
        Ok(Self {
            remote: false,
            grid,
            size: Cell::new(size),
            backend: Backend::Local {
                sender,
                pid,
                master,
            },
        })
    }

    pub(super) fn tmux(
        pane: &crate::tmux::Pane,
        tx: Sender<(u64, Event)>,
        cell: [u16; 2],
        commands: crate::tmux::Commands,
        remote: bool,
    ) -> Self {
        let proxy = Proxy { id: pane.id, tx };
        let size = GridSize(pane.width, pane.height, cell);
        Self {
            remote,
            grid: Self::new_grid(proxy, size),
            size: Cell::new(size),
            backend: Backend::Tmux {
                id: pane.id,
                pid: pane.pid,
                directory: RefCell::default(),
                commands,
                parser: Box::default(),
            },
        }
    }

    pub fn is_tmux(&self) -> bool {
        matches!(self.backend, Backend::Tmux { .. })
    }

    pub(super) fn update_tmux_directory(&self, path: PathBuf) {
        if let Backend::Tmux { directory, .. } = &self.backend {
            *directory.borrow_mut() = path.is_absolute().then_some(path);
        }
    }

    pub(super) fn tmux_output(&self, bytes: &[u8]) {
        if let Backend::Tmux { parser, .. } = &self.backend {
            parser.borrow_mut().advance(&mut *self.grid.lock(), bytes);
        }
    }

    pub(super) fn tmux_resize(&self, width: usize, height: usize) {
        let size = GridSize(width, height, self.size.get().2);
        if self.size.replace(size) != size {
            self.grid.lock().resize(size);
        }
    }

    pub fn directory(&self) -> Option<PathBuf> {
        if self.remote {
            return None;
        }
        // The login wrapper may be the child while the shell owns the terminal.
        let pid = match self.backend {
            Backend::Local { pid, master, .. } => {
                let foreground = unsafe { libc::tcgetpgrp(master) };
                if foreground > 0 { foreground } else { pid }
            }
            Backend::Tmux {
                pid, ref directory, ..
            } => {
                if let Some(path) = directory.borrow().as_ref() {
                    return Some(path.clone());
                }
                pid
            }
        };
        #[cfg(target_os = "macos")]
        return proc::cwd(pid).ok();
        #[cfg(target_os = "linux")]
        return std::fs::read_link(format!("/proc/{pid}/cwd")).ok();
    }

    pub fn busy(&self) -> bool {
        if self.remote {
            return true;
        }
        let Backend::Local { pid, master, .. } = self.backend else {
            // Without the master PTY, the foreground process group is unknown.
            return true;
        };
        let foreground = unsafe { libc::tcgetpgrp(master) };
        foreground <= 0 || !idle_shell(pid, foreground)
    }

    fn write_bytes(&self, bytes: Vec<u8>) {
        match &self.backend {
            Backend::Local { sender, pid, .. } => {
                if let Err(err) = sender.send(Msg::Input(bytes.into())) {
                    eprintln!("PTY {pid}: {err:?}");
                }
            }
            Backend::Tmux { id, commands, .. } => {
                if let Err(err) = commands.input(*id, &bytes) {
                    eprintln!("Cannot send input to tmux pane %{id}: {err}");
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Find {
    pub query: crate::input::Input,
    pub status: String,
    pub buttons: [MouseStateHandle; 3],
}

impl Find {
    pub fn search(&mut self, session: &Session, advance: bool, forward: bool) {
        let mut term = session.grid.lock();
        let last = term.selection.take().and_then(|s| s.to_range(&term));
        self.status.clear();
        if self.query.as_str().is_empty() {
            return;
        }
        let Ok(mut regex) = RegexSearch::new(&regex_syntax::escape(self.query.as_str())) else {
            self.status = "Search too complex".into();
            return;
        };
        let last = last.filter(|_| advance);
        let top = Point::new(term.topmost_line(), Column(0));
        let mut origin = Point::new(term.bottommost_line(), term.last_column());
        let (mut newest, mut oldest, mut next) = (None, None, None);
        let mut total = 0;
        // Count and navigate the same non-overlapping matches, newest first.
        while let Some(found) = term.regex_search_left(&mut regex, origin, top) {
            total += 1;
            let (start, end) = found.into_inner();
            let hit = (start, end, total);
            newest.get_or_insert(hit);
            oldest = Some(hit);
            if let Some(last) = &last {
                if forward && start > last.end {
                    next = Some(hit);
                } else if !forward && end < last.start {
                    next.get_or_insert(hit);
                }
            }
            if start == top {
                break;
            }
            origin = start.sub(&*term, Boundary::None, 1);
        }
        let wrapped = if last.is_none() || !forward {
            newest
        } else {
            oldest
        };
        if let Some((start, end, reverse_index)) = next.or(wrapped) {
            self.status = format!("{}/{total}", total - reverse_index + 1);
            term.scroll_to_point(start);
            let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
            selection.update(end, Side::Right);
            term.selection = Some(selection);
        } else {
            self.status = "No matches".into();
        }
    }
}
impl Session {
    pub fn resize(&self, size: GridSize) {
        match &self.backend {
            Backend::Local { sender, pid, .. } => {
                if self.size.replace(size) != size {
                    self.grid.lock().resize(size);
                    if let Err(err) = sender.send(Msg::Resize(size.window())) {
                        eprintln!("PTY {pid}: {err:?}");
                    }
                }
            }
            Backend::Tmux { .. } => {
                let GridSize(columns, lines, _) = self.size.get();
                self.size.set(GridSize(columns, lines, size.2));
            }
        }
    }

    pub fn write(&self, text: String) {
        self.write_bytes(text.into_bytes());
    }

    pub fn input(&self, text: String) {
        let mut grid = self.grid.lock();
        grid.selection = None;
        grid.scroll_display(Scroll::Bottom);
        drop(grid);
        self.write(text);
    }

    pub fn paste(&self, text: String) {
        let bracketed = self.grid.lock().mode().contains(TermMode::BRACKETED_PASTE);
        if bracketed {
            self.input(format!(
                "\x1b[200~{}\x1b[201~",
                text.replace(['\x1b', '\x03'], "")
            ));
        } else {
            self.input(text.replace("\r\n", "\r").replace('\n', "\r"));
        }
    }

    pub fn select_all(&self) {
        let mut grid = self.grid.lock();
        let mut selection = Selection::new(
            SelectionType::Simple,
            Point::new(grid.topmost_line(), alacritty_terminal::index::Column(0)),
            Side::Left,
        );
        selection.update(
            Point::new(grid.bottommost_line(), grid.last_column()),
            Side::Right,
        );
        grid.selection = Some(selection);
    }

    pub fn pointer(&self, x: f32, y: f32, event: Pointer, shift: bool) -> Option<PointerAction> {
        let mut grid = self.grid.lock();
        let [width, height] = self.size.get().2.map(f32::from);
        let col = (x / width).floor().clamp(0., (grid.columns() - 1) as f32) as usize;
        let row = (y / height)
            .floor()
            .clamp(0., (grid.screen_lines() - 1) as f32) as usize;
        let mode = *grid.mode();
        if !shift && mode.intersects(TermMode::MOUSE_MODE) {
            let (code, end) = match event {
                Pointer::Press(_) => (0, 'M'),
                Pointer::Middle => (1, 'M'),
                Pointer::Right(_) => (2, 'M'),
                Pointer::Motion if mode.contains(TermMode::MOUSE_MOTION) => (35, 'M'),
                Pointer::Motion => return None,
                Pointer::Release => (0, 'm'),
                Pointer::Drag if mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) => {
                    (32, 'M')
                }
                Pointer::Drag => return None,
                Pointer::Scroll(d) => (if d > 0 { 64 } else { 65 }, 'M'),
            };
            drop(grid);
            let mut bytes = Vec::new();
            let mut report = |end| {
                if mode.contains(TermMode::SGR_MOUSE) {
                    bytes.extend_from_slice(
                        format!("\x1b[<{code};{};{}{end}", col + 1, row + 1).as_bytes(),
                    );
                } else {
                    let utf8 = mode.contains(TermMode::UTF8_MOUSE);
                    let limit = if utf8 { 2015 } else { 223 };
                    if col >= limit || row >= limit {
                        return;
                    }
                    bytes.extend_from_slice(&[27, 91, 77, 32 + if end == 'm' { 3 } else { code }]);
                    for n in [col + 33, row + 33] {
                        if utf8 {
                            bytes.extend_from_slice(
                                char::from_u32(n as u32)
                                    .unwrap()
                                    .encode_utf8(&mut [0; 4])
                                    .as_bytes(),
                            );
                        } else {
                            bytes.push(n as u8);
                        }
                    }
                }
            };
            let repeats = if let Pointer::Scroll(d) = event {
                d.unsigned_abs().min(100)
            } else {
                1
            };
            for _ in 0..repeats {
                report(end);
            }
            // WarpUI has no separate middle- or right-button-up event.
            if matches!(event, Pointer::Middle | Pointer::Right(_)) {
                report('m');
            }
            if !bytes.is_empty() {
                self.write_bytes(bytes);
            }
            return None;
        }
        let point = Point::new(
            alacritty_terminal::index::Line(row as i32 - grid.grid().display_offset() as i32),
            alacritty_terminal::index::Column(col),
        );
        let side = if x % width < width / 2. {
            Side::Left
        } else {
            Side::Right
        };
        match event {
            Pointer::Motion => (),
            Pointer::Middle => return Some(PointerAction::Paste),
            Pointer::Right(position) => {
                let selected = grid
                    .selection
                    .as_ref()
                    .and_then(|s| s.to_range(&grid))
                    .is_some_and(|range| range.contains(point));
                return Some(PointerAction::ContextMenu(position, selected));
            }
            Pointer::Press(count) => {
                let kind = if count == 2 {
                    SelectionType::Semantic
                } else {
                    SelectionType::Simple
                };
                grid.selection = Some(Selection::new(kind, point, side));
            }
            Pointer::Drag | Pointer::Release => {
                if let Some(s) = &mut grid.selection {
                    s.update(point, side);
                }
                if matches!(event, Pointer::Release) {
                    return grid
                        .selection_to_string()
                        .filter(|text| !text.is_empty())
                        .map(PointerAction::Copy);
                }
            }
            Pointer::Scroll(delta)
                if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) && !shift =>
            {
                drop(grid);
                let prefix = if mode.contains(TermMode::APP_CURSOR) {
                    "\x1bO"
                } else {
                    "\x1b["
                };
                self.write(
                    format!("{prefix}{}", if delta > 0 { 'A' } else { 'B' })
                        .repeat(delta.unsigned_abs() as usize),
                );
            }
            Pointer::Scroll(delta) => grid.scroll_display(Scroll::Delta(delta)),
        }
        None
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // A naturally exited shell has already closed its receiver.
        if let Backend::Local { sender, .. } = &self.backend {
            let _ = sender.send(Msg::Shutdown);
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Pointer {
    Motion,
    Middle,
    Right(pathfinder_geometry::vector::Vector2F),
    Press(u32),
    Drag,
    Release,
    Scroll(i32),
}

#[derive(Debug, PartialEq)]
pub enum PointerAction {
    Copy(String),
    Paste,
    ContextMenu(pathfinder_geometry::vector::Vector2F, bool),
}

pub fn encode(key: &Keystroke, mode: TermMode, base: Option<&str>, text: &str) -> Option<String> {
    let name = key.key.as_str();
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    let modifier = 1 + key.shift as u8 + 2 * key.alt as u8 + 4 * key.ctrl as u8;
    let kitty =
        mode.intersects(TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_ALL_KEYS_AS_ESC);
    if mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC)
        || (kitty
            && (key.ctrl
                || key.alt
                || name == "escape"
                || (key.shift && matches!(name, "enter" | "tab" | "backspace"))))
    {
        let code = match name {
            "enter" => Some(13),
            "numpadenter" => Some(57414),
            "tab" => Some(9),
            "escape" => Some(27),
            "space" => Some(32),
            "backspace" => Some(127),
            _ if name.chars().count() == 1 => {
                name.chars().next().map(|c| c.to_ascii_lowercase() as u32)
            }
            _ => None,
        };
        if let Some(mut code) = code {
            let mut payload = String::new();
            if key.shift && name.chars().count() == 1 {
                if let Some(unshifted) = base
                    .filter(|s| s.chars().count() == 1)
                    .and_then(|s| s.chars().next())
                {
                    code = unshifted as u32;
                }
                let shifted = name.chars().next().unwrap() as u32;
                if mode.contains(TermMode::REPORT_ALTERNATE_KEYS) && code != shifted {
                    payload.push_str(&format!(":{shifted}"));
                }
            }
            let associated = mode.contains(TermMode::REPORT_ASSOCIATED_TEXT)
                && !text.is_empty()
                && !text.chars().any(char::is_control);
            if modifier > 1 || associated {
                payload.push_str(&format!(";{modifier}"));
            }
            if associated {
                for (i, c) in text.chars().enumerate() {
                    payload.push(if i == 0 { ';' } else { ':' });
                    payload.push_str(&(c as u32).to_string());
                }
            }
            return Some(format!("\x1b[{code}{payload}u"));
        }
    }
    if modifier > 1 || kitty {
        let parameter = if modifier > 1 {
            format!(";{modifier}")
        } else {
            String::new()
        };
        let number = match name {
            "insert" => 2,
            "delete" => 3,
            "pageup" => 5,
            "pagedown" => 6,
            "f3" if kitty => 13,
            "f5" => 15,
            "f6" => 17,
            "f7" => 18,
            "f8" => 19,
            "f9" => 20,
            "f10" => 21,
            "f11" => 23,
            "f12" => 24,
            _ => 0,
        };
        if number != 0 {
            return Some(format!("\x1b[{number}{parameter}~"));
        }
        if let Some(n @ 1..=4) = name.strip_prefix('f').and_then(|s| s.parse::<u8>().ok()) {
            return Some(format!("\x1b[1{parameter}{}", char::from(b'P' + n - 1)));
        }
    }
    let sequence = match name {
        "enter" | "numpadenter" => "\r",
        "tab" if key.shift => "\x1b[Z",
        "tab" => "\t",
        "escape" => "\x1b",
        "backspace" if key.alt => "\x1b\x7f",
        "backspace" => "\x7f",
        "delete" => "\x1b[3~",
        "insert" => "\x1b[2~",
        "pageup" => "\x1b[5~",
        "pagedown" => "\x1b[6~",
        "up" | "down" | "right" | "left" | "home" | "end" => {
            let end = match name {
                "up" => 'A',
                "down" => 'B',
                "right" => 'C',
                "left" => 'D',
                "home" => 'H',
                _ => 'F',
            };
            let prefix = if modifier > 1 {
                format!("[1;{modifier}")
            } else if app_cursor && !kitty {
                "O".into()
            } else {
                "[".into()
            };
            return Some(format!("\x1b{prefix}{end}"));
        }
        "f1" => "\x1bOP",
        "f2" => "\x1bOQ",
        "f3" => "\x1bOR",
        "f4" => "\x1bOS",
        "f5" => "\x1b[15~",
        "f6" => "\x1b[17~",
        "f7" => "\x1b[18~",
        "f8" => "\x1b[19~",
        "f9" => "\x1b[20~",
        "f10" => "\x1b[21~",
        "f11" => "\x1b[23~",
        "f12" => "\x1b[24~",
        "space" if key.ctrl => "\0",
        _ if key.ctrl && name.len() == 1 => {
            return Some(char::from(name.as_bytes()[0] & 31).to_string());
        }
        _ => return None,
    };
    Some(sequence.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_paths_are_literal_shell_arguments_without_line_breaks() {
        let paths = ["/tmp/plain".into(), "/tmp/a b' \\\\ $HOME; [*]".into()];
        let arguments = dropped_paths_text(&paths).unwrap();
        let output = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("printf '%s\\n' {arguments}"))
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{}\n", paths.join("\n"))
        );
        assert!(dropped_paths_text(&["/tmp/file\nother".into()]).is_err());
    }
    fn wait_until(mut condition: impl FnMut() -> bool) {
        let start = std::time::Instant::now();
        while !condition() {
            assert!(start.elapsed().as_secs() < 5, "PTY timed out");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn command(script: &str) -> (Session, async_channel::Receiver<(u64, Event)>) {
        let (tx, rx) = async_channel::unbounded();
        let session = Session::start(
            1,
            tx,
            GridSize(80, 10, [8, 18]),
            tty::Options {
                shell: Some(tty::Shell::new(
                    "/bin/sh".into(),
                    vec!["-c".into(), script.into()],
                )),
                ..Default::default()
            },
        )
        .unwrap();
        (session, rx)
    }

    #[test]
    fn command_decorations_follow_history_and_keep_unknown_status() {
        use alacritty_terminal::command::CommandStatus::*;
        use alacritty_terminal::event::VoidListener;

        let mut term = Term::new(Default::default(), &GridSize(10, 4, [8, 18]), VoidListener);
        let mut parser = Processor::default();
        parser.advance(&mut term, b"\x1b]13");
        parser.advance(&mut term, b"3;A\x1b");
        assert_eq!(term.command_status(0), None);
        parser.advance(&mut term, b"\\$ false\r\n\x1b]133;C\x07");
        assert_eq!(term.command_status(0), Some(Running));
        parser.advance(&mut term, b"error\r\n\x1b]133;D;bad\x07");
        assert_eq!(term.command_status(0), Some(Unknown));
        parser.advance(
            &mut term,
            b"\x1b]133;A\x07$ true\r\n\x1b]133;C\x07\x1b]133;D;0\x07",
        );
        parser.advance(
            &mut term,
            b"\x1b]133;A\x07$ \r\n\x1b]133;D;0\x07\x1b]133;A\x07$ ",
        );
        term.resize(GridSize(5, 4, [8, 18]));
        term.scroll_display(Scroll::Top);
        assert_eq!(term.command_status(0), Some(Unknown));
        assert_eq!(term.command_status(3), Some(Exited(0)));
        term.resize(GridSize(18, 5, [8, 18]));
        term.scroll_display(Scroll::Top);
        assert_eq!(
            (0..5)
                .filter_map(|row| term.command_status(row))
                .collect::<Vec<_>>(),
            vec![Unknown, Exited(0), Waiting]
        );
        parser.advance(
            &mut term,
            b"\x1b[?1049h\x1b]133;A\x07\x1b]133;C\x07\x1b]133;D;1\x07",
        );
        assert!((0..5).all(|row| term.command_status(row).is_none()));
        parser.advance(&mut term, b"\x1b[?1049l");
        term.scroll_display(Scroll::Top);
        assert_eq!(term.command_status(0), Some(Unknown));
    }

    fn command_decoration_shell(shell: &str, args: Vec<String>) {
        use alacritty_terminal::command::CommandStatus::*;

        let home = tempfile::tempdir().unwrap();
        let mut integration = crate::shell_integration::Integration::default();
        let (tx, _rx) = async_channel::unbounded();
        let session = Session::start(
            1,
            tx,
            GridSize(80, 24, [8, 18]),
            tty::Options {
                shell: Some(tty::Shell::new(shell.into(), args)),
                env: integration
                    .environment(shell)
                    .unwrap()
                    .into_iter()
                    .chain([("HOME".into(), home.path().to_str().unwrap().into())])
                    .collect(),
                working_directory: Some(home.path().into()),
                ..Default::default()
            },
        )
        .unwrap();
        let statuses = || {
            let term = session.grid.lock();
            (0..24)
                .filter_map(|row| term.command_status(row).map(|status| (row, status)))
                .collect::<Vec<_>>()
        };
        wait_until(|| {
            statuses()
                .last()
                .is_some_and(|&(_, status)| status == Waiting)
        });
        let first = statuses()[0].0;
        session.input("true\r".into());
        wait_until(|| statuses().first() == Some(&(first, Exited(0))));
        wait_until(|| {
            statuses()
                .last()
                .is_some_and(|&(_, status)| status == Waiting)
        });
        let second = statuses().last().unwrap().0;
        session.input("false\r".into());
        wait_until(|| statuses().get(1) == Some(&(second, Exited(1))));
        wait_until(|| {
            statuses()
                .last()
                .is_some_and(|&(_, status)| status == Waiting)
        });
        let third = statuses().last().unwrap().0;
        session.input("sleep 3\r".into());
        wait_until(|| statuses().get(2) == Some(&(third, Running)));
        wait_until(|| statuses().get(2) == Some(&(third, Exited(0))));
    }

    #[test]
    fn command_decorations_bash_pty() {
        command_decoration_shell(
            "/bin/bash",
            vec!["--noprofile".into(), "--norc".into(), "-i".into()],
        );
    }

    #[test]
    fn command_decorations_zsh_pty() {
        if let Ok(shell) = std::env::var("FTERM_TEST_ZSH") {
            command_decoration_shell(&shell, vec!["-i".into()]);
        } else if Path::new("/bin/zsh").is_file() {
            command_decoration_shell("/bin/zsh", vec!["-i".into()]);
        } else {
            eprintln!("Skipping Zsh PTY test: /bin/zsh is not installed");
        }
    }

    #[test]
    fn history_search_is_literal_and_wraps_over_unicode() {
        let (session, rx) = command(
            "printf '中文[1]\\n中文[1]\\n'; i=0; while [ $i -lt 25 ]; do echo fill; i=$((i+1)); done; printf '\\033]2;ready\\007'; read x",
        );
        wait_until(|| matches!(rx.try_recv(),Ok((_,Event::Title(s))) if s=="ready"));
        let mut find = Find {
            query: "中文[1]".into(),
            ..Default::default()
        };
        let position = || {
            let grid = session.grid.lock();
            assert_eq!(grid.selection_to_string().as_deref(), Some("中文[1]"));
            assert!(grid.grid().display_offset() > 0);
            grid.selection
                .as_ref()
                .unwrap()
                .to_range(&grid)
                .unwrap()
                .start
        };
        find.search(&session, false, false);
        let latest = position();
        assert_eq!(find.status, "2/2");
        find.search(&session, true, false);
        assert!(position() < latest);
        assert_eq!(find.status, "1/2");
        find.search(&session, true, false);
        assert_eq!(position(), latest);
        assert_eq!(find.status, "2/2");
        find.search(&session, true, true);
        assert!(position() < latest);
        assert_eq!(find.status, "1/2");
        find.search(&session, true, true);
        assert_eq!(position(), latest);
        assert_eq!(find.status, "2/2");
        find.query = "not found".into();
        find.search(&session, false, false);
        assert_eq!(find.status, "No matches");
        assert!(session.grid.lock().selection.is_none());
    }

    #[test]
    fn history_search_counts_overlapping_wide_matches_consistently() {
        let (session, rx) = command("printf '文文文\\033[10;79H文\\033]2;ready\\007'; read x");
        wait_until(|| matches!(rx.try_recv(),Ok((_,Event::Title(s))) if s=="ready"));
        let mut find = Find {
            query: "文".into(),
            ..Default::default()
        };
        find.search(&session, false, false);
        assert_eq!(find.status, "4/4");
        find.search(&session, true, true);
        assert_eq!(find.status, "1/4");

        find.query = "文文".into();
        find.search(&session, false, false);
        assert_eq!(find.status, "1/1");
        find.search(&session, true, true);
        assert_eq!(find.status, "1/1");
        assert_eq!(
            session.grid.lock().selection_to_string().as_deref(),
            Some("文文")
        );
    }

    #[test]
    fn double_click_selects_terminal_words_and_drag_extends_by_word() {
        let (session, rx) =
            command("printf 'open /tmp/foo.txt, 中文 next\\033]2;ready\\007'; read x");
        wait_until(|| matches!(rx.try_recv(), Ok((_, Event::Title(s))) if s == "ready"));
        let selected = || session.grid.lock().selection_to_string();
        let position = pathfinder_geometry::vector::Vector2F::zero();
        let right = Pointer::Right(position);

        assert_eq!(session.pointer(81., 4., Pointer::Press(2), false), None);
        assert_eq!(
            session.pointer(81., 4., Pointer::Release, false),
            Some(PointerAction::Copy("/tmp/foo.txt".into()))
        );
        assert_eq!(selected().as_deref(), Some("/tmp/foo.txt"));
        assert_eq!(
            session.pointer(41., 4., right, false),
            Some(PointerAction::ContextMenu(position, true))
        );
        assert_eq!(
            session.pointer(137., 4., right, false),
            Some(PointerAction::ContextMenu(position, false))
        );

        session.pointer(81., 4., Pointer::Press(2), false);
        assert_eq!(session.pointer(177., 4., Pointer::Drag, false), None);
        assert_eq!(
            session.pointer(177., 4., Pointer::Release, false),
            Some(PointerAction::Copy("/tmp/foo.txt, 中文".into()))
        );
        assert_eq!(selected().as_deref(), Some("/tmp/foo.txt, 中文"));

        assert_eq!(session.pointer(1., 4., Pointer::Press(1), false), None);
        assert_eq!(session.pointer(13., 4., Pointer::Drag, false), None);
        assert_eq!(
            session.pointer(13., 4., Pointer::Release, false),
            Some(PointerAction::Copy("op".into()))
        );
        assert_eq!(selected().as_deref(), Some("op"));
        assert_eq!(
            session.pointer(1., 4., Pointer::Middle, false),
            Some(PointerAction::Paste)
        );

        session.pointer(1., 4., Pointer::Press(1), false);
        assert_eq!(session.pointer(1., 4., Pointer::Release, false), None);
    }

    #[test]
    fn shift_double_click_selects_locally_in_mouse_reporting_mode() {
        let (session, rx) =
            command("printf '\\033[?1000h\\033[?1006hhello world\\033]2;ready\\007'; read x");
        wait_until(|| matches!(rx.try_recv(), Ok((_, Event::Title(s))) if s == "ready"));
        assert!(session.grid.lock().mode().contains(TermMode::SGR_MOUSE));

        assert_eq!(session.pointer(17., 4., Pointer::Press(2), false), None);
        session.pointer(17., 4., Pointer::Release, false);
        assert!(session.grid.lock().selection.is_none());

        assert_eq!(session.pointer(17., 4., Pointer::Press(2), true), None);
        assert_eq!(
            session.pointer(17., 4., Pointer::Release, true),
            Some(PointerAction::Copy("hello".into()))
        );
        assert_eq!(
            session.grid.lock().selection_to_string().as_deref(),
            Some("hello")
        );
        assert_eq!(
            session.pointer(17., 4., Pointer::Middle, true),
            Some(PointerAction::Paste)
        );
    }

    #[test]
    fn kitty_negotiation_and_mouse_reports_reach_raw_pty() {
        let (session, rx) = command(
            "stty raw -echo; printf '\\033[>1u\\033[?1003h\\033[?1006h\\033]2;ready\\007'; dd bs=1 count=54 2>/dev/null | od -An -tx1; printf '\\033[<u\\033]2;done\\007'; read x",
        );
        wait_until(|| matches!(rx.try_recv(),Ok((_,Event::Title(s))) if s=="ready"));
        let mode = *session.grid.lock().mode();
        let key = Keystroke::parse("ctrl-a").unwrap();
        let sequence = encode(&key, mode, None, "").unwrap();
        assert_eq!(sequence, "\x1b[97;5u");
        session.input(sequence);
        session.pointer(8., 36., Pointer::Motion, false);
        assert_eq!(session.pointer(8., 36., Pointer::Middle, false), None);
        session.pointer(
            8.,
            36.,
            Pointer::Right(pathfinder_geometry::vector::Vector2F::zero()),
            false,
        );
        session.input("\r".into());
        wait_until(|| matches!(rx.try_recv(),Ok((_,Event::Title(s))) if s=="done"));
        let grid = session.grid.lock();
        assert_eq!(encode(&key, *grid.mode(), None, "").unwrap(), "\x01");
        let hex: String = grid
            .renderable_content()
            .display_iter
            .map(|c| c.c)
            .filter(|c| !c.is_whitespace())
            .collect();
        assert!(
            hex.contains(
                "1b5b39373b35751b5b3c33353b323b334d1b5b3c313b323b334d1b5b3c313b323b336d1b5b3c323b323b334d1b5b3c323b323b336d0d"
            ),
            "{hex}"
        );
    }

    #[test]
    fn shifted_key_with_associated_text() {
        let key = Keystroke::parse("shift-!").unwrap();
        let mode = TermMode::REPORT_ALL_KEYS_AS_ESC
            | TermMode::REPORT_ALTERNATE_KEYS
            | TermMode::REPORT_ASSOCIATED_TEXT;
        assert_eq!(
            encode(&key, mode, Some("1"), "!").as_deref(),
            Some("\x1b[49:33;2;33u")
        );
        assert!(encode(&key, TermMode::empty(), Some("1"), "!").is_none());
    }

    #[test]
    fn vim_and_less_receive_mouse_wheel() {
        for (script, quit) in [
            (
                "export TERM=xterm-256color; seq 1 100 | /usr/bin/vim -Nu NONE -i NONE -n -X -c 'set mouse=a ttymouse=sgr' -",
                ":qa!\r",
            ),
            (
                "export TERM=xterm-256color LESSHISTFILE=-; seq 1 100 | /usr/bin/less --mouse -X",
                "q",
            ),
        ] {
            let (session, rx) = command(script);
            wait_until(|| session.grid.lock().mode().intersects(TermMode::MOUSE_MODE));
            let first = || {
                session
                    .grid
                    .lock()
                    .renderable_content()
                    .display_iter
                    .take(10)
                    .map(|c| c.c)
                    .collect::<String>()
            };
            wait_until(|| first().contains('1'));
            let before = first();
            session.pointer(16., 36., Pointer::Scroll(-3), false);
            wait_until(|| first() != before);
            let position = pathfinder_geometry::vector::Vector2F::zero();
            assert_eq!(
                session.pointer(16., 36., Pointer::Right(position), true),
                Some(PointerAction::ContextMenu(position, false))
            );
            session.input(quit.into());
            wait_until(|| matches!(rx.try_recv(), Ok((_, Event::Exit))));
        }
    }

    #[test]
    fn shell_with_background_job_is_not_idle() {
        let (tx, rx) = async_channel::unbounded();
        let mut options = tty::Options {
            shell: Some(tty::Shell::new("/bin/sh".into(), vec![])),
            ..Default::default()
        };
        options.env.insert("SHELL".into(), "/bin/sh".into());
        let session = Session::start(1, tx, GridSize(80, 24, [8, 18]), options).unwrap();
        session.input("printf '\\033]2;idle\\007'\r".into());
        wait_until(|| matches!(rx.try_recv(),Ok((_,Event::Title(s))) if s=="idle"));
        assert!(!session.busy());
        session.input("sleep 3 & printf '\\033]2;busy\\007'\r".into());
        wait_until(|| matches!(rx.try_recv(),Ok((_,Event::Title(s))) if s=="busy"));
        assert!(session.busy());
    }
    #[test]
    fn right_click_respects_mouse_capture_and_shift() {
        let (session, rx) = command(
            "stty raw -echo; printf '\\033[?1000h\\033[?1006h\\033]2;ready\\007'; dd bs=1 count=18 2>/dev/null | od -An -v -tx1; printf '\\033]2;done\\007'; read x",
        );
        wait_until(|| matches!(rx.try_recv(), Ok((_, Event::Title(title))) if title == "ready"));
        let position = pathfinder_geometry::vector::vec2f(8., 36.);
        let right = Pointer::Right(position);
        assert_eq!(
            session.pointer(8., 36., right, true),
            Some(PointerAction::ContextMenu(position, false))
        );
        assert_eq!(session.pointer(8., 36., right, false), None);
        wait_until(|| matches!(rx.try_recv(), Ok((_, Event::Title(title))) if title == "done"));
        let text: String = session
            .grid
            .lock()
            .renderable_content()
            .display_iter
            .map(|c| c.c)
            .collect();
        assert_eq!(
            text.split_whitespace().collect::<Vec<_>>(),
            [
                "1b", "5b", "3c", "32", "3b", "32", "3b", "33", "4d", "1b", "5b", "3c", "32", "3b",
                "32", "3b", "33", "6d",
            ]
        );
    }
    #[test]
    fn independent_pty_output_and_resize() {
        let (tx, rx) = async_channel::unbounded();
        let start = |id| {
            Session::start(
                id,
                tx.clone(),
                GridSize(80, 24, [8, 18]),
                tty::Options {
                    shell: Some(tty::Shell::new(
                        "/bin/sh".into(),
                        vec![
                            "-c".into(),
                            format!(
                                "read line; printf '\\033]2;tab{id}\\007'; stty size; echo MARK{id}"
                            ),
                        ],
                    )),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let sessions = [start(1), start(2)];
        sessions[0].resize(GridSize(83, 25, [8, 18]));
        for s in &sessions {
            s.input("\r".into());
        }
        let timeout = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut titles = [String::new(), String::new()];
        let mut exits = 0;
        while exits < 2 && std::time::Instant::now() < timeout {
            match rx.try_recv() {
                Ok((id, Event::Title(t))) => titles[id as usize - 1] = t,
                Ok((_, Event::Exit)) => exits += 1,
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
                _ => (),
            }
        }
        assert_eq!(exits, 2);
        assert_eq!(titles, ["tab1", "tab2"]);
        for (i, s) in sessions.iter().enumerate() {
            let text: String = s
                .grid
                .lock()
                .renderable_content()
                .display_iter
                .map(|cell| cell.c)
                .collect();
            assert!(text.contains(["25 83", "24 80"][i]), "{text}");
            assert!(text.contains(["MARK1", "MARK2"][i]));
            assert!(!text.contains(["MARK2", "MARK1"][i]));
        }
    }
}
