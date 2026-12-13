use super::{
    Group, Menu, Store, Tab, TabGroup, Workspace, open, open_window, panes::Layout, settings,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};
use warpui::{
    AppContext, SingletonEntity, ViewContext, WindowId,
    modals::{AlertDialogWithCallbacks, ModalButton},
    platform::{
        AppCallbacks, TerminationMode,
        app::{ApproveTerminateResult, TerminationRequestSource},
    },
};

#[derive(Clone, Copy, Debug)]
pub(super) enum Close {
    Pane(u64),
    Tab(u64),
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    version: u8,
    windows: Vec<Window>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Window {
    groups: Vec<(Option<String>, bool)>,
    tabs: Vec<SavedTab>,
    active: usize,
    hidden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) tmux_session: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct SavedTab {
    name: Option<String>,
    group: Option<usize>,
    focused: usize,
    root: Layout,
}

impl Window {
    fn capture(w: &Workspace) -> Self {
        let (tabs, groups, active) = w.local_layout();
        Self {
            groups: groups
                .iter()
                .map(|g| (g.data.name.clone(), g.data.collapsed))
                .collect(),
            tabs: tabs
                .iter()
                .map(|t| SavedTab {
                    name: t.name.clone(),
                    group: t
                        .group
                        .and_then(|id| groups.iter().position(|g| g.data.id == id)),
                    focused: t.pane_ids().iter().position(|id| *id == t.focused).unwrap(),
                    root: Layout::capture(&t.root, t),
                })
                .collect(),
            active: if tabs.is_empty() {
                0
            } else {
                tabs.iter().position(|tab| tab.id == active).unwrap()
            },
            hidden: w.panel.hidden,
            tmux_session: w.confirmed_tmux_name().map(str::to_owned),
        }
    }
}

impl Workspace {
    pub(super) fn restore(&mut self, saved: Window) -> Result<()> {
        self.groups = saved
            .groups
            .into_iter()
            .map(|(name, collapsed)| Group {
                data: TabGroup {
                    name,
                    collapsed,
                    ..TabGroup::new()
                },
                mouse: Default::default(),
                menu_mouse: Default::default(),
            })
            .collect();
        for tab in saved.tabs {
            let mut panes = Vec::new();
            let root = tab.root.build(&mut |mut path| {
                if let Some(dir) = &path
                    && !dir.is_dir()
                {
                    self.settings_warning =
                        Some(format!("Missing directory: {}. Using home.", dir.display()));
                    path = std::env::home_dir();
                }
                let pane = self.start_in(None, path).ok_or_else(|| {
                    anyhow::anyhow!(
                        "{}",
                        self.error.as_deref().unwrap_or("Cannot restore shell")
                    )
                })?;
                let id = pane.id;
                panes.push(pane);
                Ok(id)
            })?;
            self.tabs.push(Tab {
                id: panes[0].id,
                focused: panes[tab.focused].id,
                panes,
                root,
                tmux_layout: None,
                tmux_title: None,
                name: tab.name,
                group: tab.group.map(|i| self.groups[i].data.id),
                mouse: Default::default(),
                drag: Default::default(),
            });
        }
        if let Some(tab) = self.tabs.get(saved.active) {
            self.active = tab.id;
            self.panel.reveal(self.active);
        }
        self.panel.hidden = saved.hidden;
        Ok(())
    }

    pub(super) fn request_close(&mut self, target: Close, ctx: &mut ViewContext<Self>) {
        let (count, busy) = match target {
            Close::Pane(id) => {
                let Some(i) = self.owner(id) else { return };
                (1, usize::from(self.tabs[i].pane(id).busy()))
            }
            Close::Tab(id) => {
                let Some(i) = self.index(id) else { return };
                let panes = &self.tabs[i].panes;
                (panes.len(), panes.iter().filter(|p| p.busy()).count())
            }
        };
        if count > 1 || busy > 0 {
            self.panel.cancel();
            self.panel.menu = Some(Menu::Confirm(target, count, busy));
        } else {
            self.finish_close(target, ctx);
        }
    }

    pub(super) fn finish_close(&mut self, target: Close, ctx: &mut ViewContext<Self>) {
        if self.tmux.is_some() {
            self.tmux_command(match target {
                Close::Pane(id) => format!("kill-pane -t %{id}"),
                Close::Tab(id) => format!("kill-window -t @{id}"),
            });
            return;
        }
        match target {
            Close::Pane(id) => self.close_pane(id, ctx, true),
            Close::Tab(id) => self.close(id, ctx, true),
        }
    }
}

fn path(ctx: &AppContext) -> PathBuf {
    Store::as_ref(ctx).path.with_file_name("workspace.json")
}

fn load(path: &std::path::Path) -> Result<Vec<Window>> {
    let bytes = match fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        result => result?,
    };
    let snapshot: Snapshot = serde_json::from_slice(&bytes)?;
    validate(&snapshot)?;
    Ok(snapshot.windows)
}

fn validate(snapshot: &Snapshot) -> Result<()> {
    ensure!(snapshot.version == 1, "Unsupported workspace version");
    let mut total = 0;
    for window in &snapshot.windows {
        if let Some(session) = &window.tmux_session {
            ensure!(
                !session.is_empty() && !session.chars().any(char::is_control),
                "Invalid saved tmux session"
            );
        }
        ensure!(
            window.active < window.tabs.len()
                || (window.tabs.is_empty() && window.active == 0 && window.tmux_session.is_some()),
            "Invalid active tab"
        );
        for tab in &window.tabs {
            let count = tab.root.count()?;
            total += count;
            ensure!(
                tab.focused < count && tab.group.is_none_or(|i| i < window.groups.len()),
                "Invalid pane or group"
            );
        }
    }
    ensure!(total <= 256, "Workspace exceeds 256 panes");
    Ok(())
}

#[test]
fn tmux_only_window_can_be_saved_without_a_local_tab() {
    let mut snapshot = Snapshot {
        version: 1,
        windows: vec![Window {
            groups: vec![],
            tabs: vec![],
            active: 0,
            hidden: true,
            tmux_session: Some("项目 A".into()),
        }],
    };
    assert!(validate(&snapshot).is_ok());
    snapshot.windows[0].tmux_session = None;
    assert!(validate(&snapshot).is_err());
}

pub fn reopen(ctx: &mut AppContext, hold: bool) {
    super::ensure_settings(ctx);
    match load(&path(ctx)) {
        Ok(windows) if !windows.is_empty() => {
            for window in windows {
                open_window(ctx, None, hold, Some(window), None);
            }
        }
        Ok(_) => open(ctx, None, hold),
        Err(err) => {
            let id = open_window(ctx, None, hold, None, None);
            ctx.root_view::<Workspace>(id)
                .unwrap()
                .update(ctx, |view, ctx| {
                    view.settings_warning = Some(format!("Cannot restore workspace: {err}"));
                    view.persistent = false;
                    ctx.notify();
                });
        }
    }
}

pub fn save(ctx: &AppContext) -> Result<()> {
    let mut windows = vec![];
    let mut persistent = false;
    for id in ctx.window_ids() {
        if let Some(handle) = ctx.root_view::<Workspace>(id) {
            let w = handle.as_ref(ctx);
            if w.persistent {
                persistent = true;
                if !w.local_tabs().is_empty() || w.confirmed_tmux_name().is_some() {
                    windows.push(Window::capture(w));
                }
            }
        }
    }
    if persistent {
        let file = path(ctx);
        // Never replace an unreadable snapshot, even if a second window was opened.
        load(&file)?;
        let snapshot = Snapshot {
            version: 1,
            windows,
        };
        validate(&snapshot)?;
        settings::save_json(&snapshot, &file)?;
    }
    Ok(())
}

fn approve(ctx: &mut AppContext, window: Option<WindowId>, system: bool) -> ApproveTerminateResult {
    let mut count = 0;
    let mut busy = 0;
    for id in ctx
        .window_ids()
        .filter(|id| window.is_none_or(|w| w == *id))
    {
        if let Some(handle) = ctx.root_view::<Workspace>(id) {
            for pane in handle
                .as_ref(ctx)
                .local_tabs()
                .iter()
                .flat_map(|t| &t.panes)
            {
                count += 1;
                busy += usize::from(pane.busy());
            }
        }
    }
    let save_error = if window.is_none() || ctx.window_ids().count() == 1 {
        save(ctx).err()
    } else {
        None
    };
    if let Some(e) = &save_error {
        eprintln!("Cannot save workspace: {e}");
    }
    if system || (busy == 0 && count <= 1 && save_error.is_none()) {
        return ApproveTerminateResult::Terminate;
    }
    let mut info = format!(
        "{count} local pane(s), {busy} with active or unknown jobs. Only the local layout can be restored; tmux sessions stay running."
    );
    if let Some(e) = save_error {
        info.push_str(&format!("\nWorkspace was not saved: {e}"));
    }
    ctx.show_native_platform_modal(AlertDialogWithCallbacks::for_app(
        if window.is_some() {
            "Close window?"
        } else {
            "Quit fterm?"
        },
        info,
        vec![
            ModalButton::for_app("Cancel", |_| {}),
            ModalButton::for_app("Close anyway", move |ctx| {
                if let Some(id) = window {
                    ctx.windows()
                        .close_window(id, TerminationMode::ForceTerminate);
                } else {
                    ctx.terminate_app(TerminationMode::ForceTerminate, None);
                }
            }),
        ],
        |_| {},
    ));
    ApproveTerminateResult::Cancel
}

pub(super) fn callbacks() -> AppCallbacks {
    AppCallbacks {
        on_new_window_requested: Some(Box::new(|ctx| open(ctx, None, false))),
        on_should_close_window: Some(Box::new(|id, ctx| approve(ctx, Some(id), false))),
        on_should_terminate_app: Some(Box::new(|source, ctx| {
            approve(ctx, None, source == TerminationRequestSource::System)
        })),
        ..Default::default()
    }
}
