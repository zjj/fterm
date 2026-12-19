use crate::{
    GridSize, Session, Workspace,
    sftp::{FileKind, file_check_error_message},
};
use alacritty_terminal::{
    grid::{Dimensions, Grid},
    index::{Column, Line},
    term::cell::{Cell, Flags},
};
use pathfinder_geometry::vector::Vector2F;
use std::{
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};
use url::Url;
use warpui::{
    ViewContext,
    r#async::{SpawnedFutureHandle, Timer},
};

#[derive(Clone, Debug, PartialEq)]
enum Target {
    Open(String),
    RemoteFile,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Hit {
    pub pane: u64,
    pub position: Vector2F,
    pub size: GridSize,
    pub cells: Range<usize>,
    pub label: String,
    pub valid: bool,
    text: String,
    osc: bool,
    target: Target,
}

#[derive(Default)]
pub(super) struct Hover {
    pub hit: Option<Hit>,
    check: Option<RemoteCheck>,
    feedback: Option<&'static str>,
}

#[derive(Clone, Debug)]
pub(super) struct RemotePath {
    pub path: String,
    pub confirmed_file: bool,
}

struct RemoteCheck {
    request: Rc<()>,
    task: SpawnedFutureHandle,
}

impl Drop for RemoteCheck {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Hover {
    pub fn invalidate(&mut self) {
        self.check = None;
        self.feedback = None;
        if let Some(hit) = self.hit.as_mut().filter(|hit| hit.is_openable()) {
            hit.valid = false;
        } else {
            self.hit = None;
        }
    }

    pub fn tooltip(&self) -> Option<&str> {
        let hit = self.hit.as_ref()?;
        if hit.valid {
            Some(&hit.label)
        } else {
            self.feedback
        }
    }

    pub fn take_openable(&mut self, pane: u64) -> Option<Hit> {
        if self.hit.as_ref().is_some_and(Hit::is_openable) {
            self.hit.take().filter(|hit| hit.pane == pane)
        } else {
            None
        }
    }

    pub fn remote_path(&self, hit: Hit) -> Option<RemotePath> {
        (hit.target == Target::RemoteFile).then(|| RemotePath {
            confirmed_file: self
                .hit
                .as_ref()
                .is_some_and(|hover| hover.valid && same_hover(Some(hover), Some(&hit))),
            path: hit.label,
        })
    }
}

fn same_hover(old: Option<&Hit>, new: Option<&Hit>) -> bool {
    old == new
        || old.zip(new).is_some_and(|(old, new)| {
            new.target == Target::RemoteFile
                && old.target == new.target
                && old.pane == new.pane
                && old.size == new.size
                && old.cells == new.cells
                && old.text == new.text
        })
}

pub(super) fn open_modifier(cmd: bool, ctrl: bool, shift: bool) -> bool {
    !shift && if cfg!(target_os = "macos") { cmd } else { ctrl }
}

fn trim_token(text: &str) -> &str {
    let mut text = text.trim_start_matches(['(', '[', '{', '"', '\'', '`']);
    loop {
        text = text.trim_end_matches(['.', ',', ';', '!', '?', ':', '"', '\'', '`', '。', '，']);
        let Some((left, right)) = [('(', ')'), ('[', ']'), ('{', '}')]
            .into_iter()
            .find(|(_, right)| text.ends_with(*right))
        else {
            break;
        };
        if text.matches(left).count() >= text.matches(right).count() {
            break;
        }
        text = &text[..text.len() - 1];
    }
    text
}

fn resolve(
    text: &str,
    osc: bool,
    remote: bool,
    cwd: impl FnOnce() -> Option<PathBuf>,
) -> Option<(String, Target)> {
    if text.is_empty() || text.chars().any(char::is_control) {
        return None;
    }
    let mut path = text;
    if (!osc && !text.contains("://") && !text.starts_with("mailto:"))
        || (osc && text.starts_with("file:/"))
    {
        for _ in 0..2 {
            if let Some((base, number)) = path.rsplit_once(':')
                && !number.is_empty()
                && number.bytes().all(|b| b.is_ascii_digit())
            {
                path = base;
            }
        }
    }
    let path = if let Ok(uri) = Url::parse(path) {
        match uri.scheme() {
            "http" | "https"
                if uri.host().is_some() && text.split_once(':')?.1.starts_with("//") =>
            {
                return Some((text.into(), Target::Open(uri.into())));
            }
            "mailto" if !uri.path().is_empty() => {
                return Some((text.into(), Target::Open(uri.into())));
            }
            "file"
                if osc
                    && !remote
                    && uri.host().is_none()
                    && text.split_once(':')?.1.starts_with('/') =>
            {
                uri.to_file_path().ok()?
            }
            _ => return None,
        }
    } else {
        if osc || text.contains(['$', '*', '?', '"', '\'', '`']) {
            return None;
        }
        if remote {
            return (path.starts_with('/') && !path.starts_with("//"))
                .then(|| (path.into(), Target::RemoteFile));
        }
        if let Some(rest) = path.strip_prefix("~/") {
            std::env::home_dir()?.join(rest.trim_start_matches('/'))
        } else if path.starts_with('/') {
            path.into()
        } else if path.contains('/') || Path::new(path).extension().is_some() {
            cwd()?.join(path)
        } else {
            return None;
        }
    };
    let label = path.to_str()?;
    if !path.is_absolute() || label.starts_with("//") || label.chars().any(char::is_control) {
        return None;
    }
    let metadata = path.metadata().ok()?;
    if !metadata.is_file() && !metadata.is_dir() {
        return None;
    }
    let uri = Url::from_file_path(&path).ok()?.into();
    Some((label.to_owned(), Target::Open(uri)))
}

fn candidate(grid: &Grid<Cell>, at: usize) -> Option<(Range<usize>, String, bool)> {
    let cols = grid.columns();
    let count = cols * grid.screen_lines();
    if at >= count {
        return None;
    }
    let cell =
        |i: usize| &grid[Line((i / cols) as i32 - grid.display_offset() as i32)][Column(i % cols)];
    let link = cell(at).hyperlink();
    let belongs = |i| {
        let c = cell(i);
        !c.flags.contains(Flags::HIDDEN)
            && c.hyperlink() == link
            && (link.is_some()
                || c.flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                || (!c.c.is_whitespace() && !matches!(c.c, '<' | '>')))
    };
    if !belongs(at) {
        return None;
    }
    let joined = |i: usize| !i.is_multiple_of(cols) || cell(i - 1).flags.contains(Flags::WRAPLINE);
    let (mut start, mut end) = (at, at + 1);
    while start > 0 && joined(start) && belongs(start - 1) {
        start -= 1;
    }
    while end < count && joined(end) && belongs(end) {
        end += 1;
    }
    if let Some(link) = link {
        return Some((start..end, link.uri().into(), true));
    }
    if (start == 0
        && grid.display_offset() < grid.history_size()
        && grid[Line(-1 - grid.display_offset() as i32)][Column(cols - 1)]
            .flags
            .contains(Flags::WRAPLINE))
        || (end == count && cell(end - 1).flags.contains(Flags::WRAPLINE))
    {
        return None;
    }
    let mut text = String::new();
    for i in start..end {
        let c = cell(i);
        if !c
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            text.push(c.c);
            text.extend(c.zerowidth().unwrap_or_default());
        }
    }
    let token = trim_token(&text);
    let leading = text.find(token)?;
    start += leading;
    end -= unicode_width::UnicodeWidthStr::width(&text[leading + token.len()..]);
    (start..end)
        .contains(&at)
        .then(|| (start..end, token.to_owned(), false))
}

fn cell_at(GridSize(cols, rows, [w, h]): GridSize, position: Vector2F) -> Option<usize> {
    let x = (position.x() / f32::from(w)) as usize;
    let y = (position.y() / f32::from(h)) as usize;
    (x < cols && y < rows).then(|| y * cols + x)
}

impl Session {
    pub(super) fn link_at(&self, pane: u64, position: Vector2F) -> Option<Hit> {
        let size @ GridSize(cols, _, [w, h]) = self.size.get();
        let at = cell_at(size, position)?;
        let position = Vector2F::new(
            (at % cols) as f32 * f32::from(w),
            (at / cols) as f32 * f32::from(h),
        );
        let (cells, text, osc) = candidate(self.grid.lock().grid(), at)?;
        let (label, target) = resolve(&text, osc, self.remote, || self.directory())?;
        Some(Hit {
            pane,
            position,
            size,
            cells,
            label,
            valid: matches!(target, Target::Open(_)),
            target,
            text,
            osc,
        })
    }
}

impl Workspace {
    pub(super) fn hover_link(&mut self, pane: u64, hit: Option<&Hit>, ctx: &mut ViewContext<Self>) {
        if same_hover(self.link.hit.as_ref(), hit)
            || (hit.is_none() && self.link.hit.as_ref().is_some_and(|old| old.pane != pane))
        {
            return;
        }
        self.link = Hover {
            hit: hit.cloned(),
            ..Default::default()
        };
        ctx.notify();
        let Some(hit) = hit.filter(|hit| !hit.is_openable()) else {
            return;
        };
        let Some(source) = self.source else { return };
        let transport = match self.panel.transport(source.workspace) {
            Ok(Some(transport)) => transport,
            Ok(None) => {
                self.link.feedback = Some("The SSH connection is unavailable.");
                return;
            }
            Err(err) => {
                eprintln!("Cannot check a remote file: {err}");
                self.link.feedback = Some(err);
                return;
            }
        };
        let path = hit.label.clone();
        let request = Rc::new(());
        let pending = request.clone();
        let task = ctx.spawn(
            async move {
                Timer::after(Duration::from_millis(200)).await;
                let result = transport.file_kind(&path).await;
                (transport, result)
            },
            move |view, (transport, result), ctx| {
                if !view.link.check.as_ref().is_some_and(|check| Rc::ptr_eq(&check.request, &pending)) {
                    return;
                }
                view.link.check = None;
                if view.source != Some(source) {
                    return;
                }
                let unchanged = view
                    .current()
                    .and_then(|tab| tab.panes.iter().find(|p| p.id == pane))
                    .zip(view.link.hit.as_ref())
                    .is_some_and(|(pane, hit)| hit.unchanged(&pane.session));
                if let Some(hit) = view.link.hit.as_mut().filter(|_| unchanged) {
                    view.link.feedback = match view.panel.transport(source.workspace) {
                        Ok(Some(current)) if current != transport => return,
                        Ok(Some(_)) => match result {
                            Ok(FileKind::Regular) => {
                                hit.label = format!("{}:{}", transport.host(), hit.label);
                                hit.valid = true;
                                None
                            }
                            Ok(FileKind::Missing) => Some("The remote path does not exist."),
                            Ok(FileKind::Other) => Some("The remote path is not a regular file."),
                            Err(err) => {
                                eprintln!("Cannot check a remote file on {}: {err:#}", transport.host());
                                Some(file_check_error_message(&err))
                            }
                        },
                        Ok(None) => Some("The SSH connection is unavailable."),
                        Err(err) => Some(err),
                    };
                    ctx.notify();
                }
            },
        );
        self.link.check = Some(RemoteCheck { request, task });
    }
}

impl Hit {
    pub fn is_openable(&self) -> bool {
        matches!(self.target, Target::Open(_))
    }

    pub fn contains(&self, size: GridSize, position: Vector2F) -> bool {
        self.size == size && cell_at(size, position).is_some_and(|at| self.cells.contains(&at))
    }

    pub fn matches(&self, hit: &Self) -> bool {
        self.valid && self.size == hit.size && self.cells == hit.cells && self.target == hit.target
    }

    pub fn unchanged(&self, session: &Session) -> bool {
        self.size == session.size.get()
            && candidate(session.grid.lock().grid(), self.cells.start).is_some_and(
                |(cells, text, osc)| self.cells == cells && self.text == text && self.osc == osc,
            )
    }

    pub fn open(self, ctx: &mut ViewContext<Workspace>) {
        let Target::Open(uri) = self.target else {
            return;
        };
        ctx.spawn(
            async move {
                #[cfg(target_os = "macos")]
                let opener = "/usr/bin/open";
                #[cfg(target_os = "linux")]
                let opener = "xdg-open";
                std::process::Command::new(opener)
                    .arg(uri)
                    .stdin(std::process::Stdio::null())
                    .status()
                    .map_err(|err| err.to_string())
                    .and_then(|status| {
                        if status.success() {
                            Ok(())
                        } else {
                            Err(status.to_string())
                        }
                    })
            },
            move |view, result, ctx| {
                if let Err(err) = result {
                    view.panel
                        .report_error(format!("Cannot open {}: {err}", self.label));
                    ctx.notify();
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{
        Term,
        event::VoidListener,
        vte::ansi::{Processor, StdSyncHandler},
    };

    #[test]
    fn visible_links_follow_soft_wraps_and_osc_not_display_text() {
        let mut term = Term::new(Default::default(), &GridSize(12, 6, [8, 16]), VoidListener);
        let mut parser = Processor::<StdSyncHandler>::new();
        parser.advance(
            &mut term,
            b"(https://a.b/x(y)).\r\nz\r\n\x1b]8;;mailto:a@b.test\x07https://fake\x1b]8;;\x07",
        );
        assert_eq!(
            candidate(term.grid(), 13),
            Some((1..17, "https://a.b/x(y)".into(), false))
        );
        assert!(candidate(term.grid(), 17).is_none());
        assert_eq!(candidate(term.grid(), 36).unwrap().1, "mailto:a@b.test");
        assert_eq!(trim_token("https://a.b/x,;."), "https://a.b/x");
        parser.advance(&mut term, b"\x1b[2J\x1b[Hhttps://a.b/\r\nsecond");
        assert_eq!(candidate(term.grid(), 3).unwrap().1, "https://a.b/");
        parser.advance(&mut term, b"\x1b[?1049h\x1b[Hhttps://alt");
        assert_eq!(candidate(term.grid(), 2).unwrap().1, "https://alt");
    }

    #[test]
    fn files_require_local_existing_targets_and_supported_schemes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.rs");
        std::fs::write(&path, "").unwrap();
        let cwd = || Some(dir.path().to_owned());
        assert_eq!(
            resolve("main.rs:12:3", false, false, cwd).unwrap().0,
            path.to_str().unwrap()
        );
        assert!(resolve("./main.rs:42", false, true, || panic!()).is_none());
        let file = Url::from_file_path(&path).unwrap();
        assert!(resolve(file.as_str(), true, true, || panic!()).is_none());
        assert!(resolve(file.as_str(), true, false, cwd).is_some());
        assert!(resolve("file://host/tmp", true, false, cwd).is_none());
        let spaced = dir.path().join("a file");
        std::fs::write(&spaced, "").unwrap();
        let file = Url::from_file_path(&spaced).unwrap();
        assert_eq!(
            resolve(file.as_str(), true, false, cwd).unwrap().0,
            spaced.to_str().unwrap()
        );
        assert!(resolve("/tmp", false, false, || panic!()).is_some());
        assert!(resolve("https://a.b", false, true, || panic!()).is_some());
        assert!(resolve("javascript:alert(1)", true, false, cwd).is_none());
        assert!(resolve("./missing", false, false, cwd).is_none());
        assert!(!open_modifier(true, true, true));
        assert!(open_modifier(true, true, false));
        assert!(!open_modifier(false, false, false));
    }

    #[test]
    fn ssh_probes_plain_absolute_paths_without_resolving_a_local_directory() {
        let resolve_remote = |text, osc| resolve(text, osc, true, || panic!("local cwd"));
        assert_eq!(
            resolve_remote("/remote/project/main.rs:12:3", false),
            Some(("/remote/project/main.rs".into(), Target::RemoteFile))
        );
        for path in [
            "main.rs",
            "./main.rs",
            "~/main.rs",
            "//host/main.rs",
            "/project/*.rs",
        ] {
            assert!(resolve_remote(path, false).is_none(), "{path}");
        }
        assert!(resolve_remote("file://other-host/remote/main.rs", true).is_none());
        assert!(matches!(
            resolve_remote("https://example.org/main.rs", false),
            Some((_, Target::Open(_)))
        ));
    }

    #[test]
    fn ssh_hover_reuses_a_verified_hit_only_for_the_same_token_and_does_not_open_it() {
        let candidate = Hit {
            pane: 1,
            position: Vector2F::new(0., 0.),
            size: GridSize(20, 2, [8, 16]),
            cells: 0..9,
            label: "/file.txt".into(),
            valid: false,
            text: "/file.txt".into(),
            osc: false,
            target: Target::RemoteFile,
        };
        let mut verified = candidate.clone();
        verified.label = "host:/file.txt".into();
        verified.valid = true;
        let shifted = Hit {
            position: Vector2F::new(8., 0.),
            ..candidate.clone()
        };
        let replaced = Hit {
            text: "/else.txt".into(),
            ..candidate.clone()
        };
        assert!(same_hover(Some(&verified), Some(&shifted)));
        assert!(!same_hover(Some(&verified), Some(&replaced)));

        let mut hover = Hover {
            hit: Some(verified),
            ..Default::default()
        };
        let path = hover.remote_path(shifted).unwrap();
        assert!(path.confirmed_file);
        assert_eq!(path.path, "/file.txt");
        assert!(!hover.remote_path(replaced).unwrap().confirmed_file);
        let other_pane = Hit {
            pane: 2,
            ..candidate.clone()
        };
        assert!(!hover.remote_path(other_pane).unwrap().confirmed_file);
        assert!(hover.take_openable(1).is_none());
        assert!(hover.hit.as_ref().is_some_and(|hit| hit.valid));
        hover.invalidate();
        assert!(hover.hit.is_none());
        assert!(!hover.remote_path(candidate).unwrap().confirmed_file);
    }
}
