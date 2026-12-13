use super::{Menu, Store, Workspace, open, open_window, settings, tmux};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};
#[cfg(target_os = "macos")]
use warpui::modals::{AlertDialogWithCallbacks, ModalButton};
use warpui::{
    AppContext, SingletonEntity, ViewContext, WindowId,
    platform::{
        AppCallbacks, TerminationMode,
        app::{ApproveTerminateResult, TerminationRequestSource},
    },
};

#[derive(Clone, Copy, Debug)]
pub(super) enum Close {
    Pane(u64),
    Tab(u64),
    #[cfg(target_os = "linux")]
    App {
        window: Option<WindowId>,
        save_failed: bool,
    },
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    version: u8,
    windows: Vec<Window>,
}

#[derive(Serialize, Deserialize)]
struct Window {
    hidden: bool,
    // Older snapshots also contained local windows without a session.
    tmux_session: Option<String>,
}

impl Workspace {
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
            #[cfg(target_os = "linux")]
            Close::App { .. } => unreachable!("window and app close requests go through approve"),
        };
        if count > 1 || busy > 0 {
            self.panel.cancel();
            self.panel.menu = Some(Menu::Confirm(target, count, busy));
        } else {
            self.finish_close(target, ctx);
        }
    }

    pub(super) fn finish_close(&mut self, target: Close, ctx: &mut ViewContext<Self>) {
        match target {
            Close::Pane(id) if self.tmux.is_some() => {
                self.tmux_command(format!("kill-pane -t %{id}"));
            }
            Close::Tab(id) if self.tmux.is_some() => {
                self.tmux_command(format!("kill-window -t @{id}"));
            }
            Close::Pane(id) => self.close_pane(id, ctx, true),
            Close::Tab(id) => self.close(id, ctx, true),
            #[cfg(target_os = "linux")]
            Close::App { window, .. } => {
                if let Some(id) = window {
                    ctx.windows()
                        .close_window(id, TerminationMode::ForceTerminate);
                } else {
                    ctx.terminate_app(TerminationMode::ForceTerminate, None);
                }
            }
        }
    }
}

fn path(ctx: &AppContext) -> PathBuf {
    Store::as_ref(ctx).path.with_file_name("workspace.json")
}

fn load(path: &std::path::Path) -> Result<Vec<(String, bool)>> {
    let bytes = match fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        result => result?,
    };
    let snapshot: Snapshot = serde_json::from_slice(&bytes)?;
    validate(&snapshot)?;
    Ok(snapshot
        .windows
        .into_iter()
        .filter_map(|w| w.tmux_session.map(|name| (name, w.hidden)))
        .collect())
}

fn validate(snapshot: &Snapshot) -> Result<()> {
    ensure!(snapshot.version == 1, "Unsupported workspace version");
    for window in &snapshot.windows {
        if let Some(session) = &window.tmux_session {
            ensure!(
                !session.is_empty() && !session.chars().any(char::is_control),
                "Invalid saved tmux session"
            );
        }
    }
    Ok(())
}

#[test]
fn old_snapshots_restore_only_active_tmux_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("workspace.json");
    fs::write(
        &file,
        r#"{"version":1,"windows":[
        {"hidden":false,"tabs":[{"name":"local"}]},
        {"hidden":true,"tmux_session":"项目 A","tabs":[{"name":"parked"}]}
    ]}"#,
    )
    .unwrap();
    assert_eq!(load(&file).unwrap(), vec![("项目 A".into(), true)]);
}

pub fn reopen(ctx: &mut AppContext, hold: bool) {
    super::ensure_settings(ctx);
    match load(&path(ctx)) {
        Ok(windows) if !windows.is_empty() => {
            for (name, hidden) in windows {
                open_window(ctx, None, hold, hidden, Some(tmux::Target::Restore(name)));
            }
        }
        Ok(_) => open(ctx, None, hold),
        Err(err) => {
            let id = open_window(ctx, None, hold, false, None);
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
                if let Some(name) = w.confirmed_tmux_name() {
                    windows.push(Window {
                        hidden: w.panel.hidden,
                        tmux_session: Some(name.to_owned()),
                    });
                }
            }
        }
    }
    if persistent {
        let file = path(ctx);
        // Never replace an unreadable snapshot, even if a second window was opened.
        load(&file)?;
        if windows.is_empty() {
            return match fs::remove_file(file) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                result => Ok(result?),
            };
        }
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
    #[cfg(target_os = "linux")]
    {
        let id = window
            .or_else(|| ctx.windows().active_window())
            .or_else(|| ctx.window_ids().next());
        if let Some(handle) = id.and_then(|id| ctx.root_view::<Workspace>(id)) {
            handle.update(ctx, |workspace, ctx| {
                workspace.panel.cancel();
                workspace.find = None;
                workspace.marked.clear();
                let target = Close::App {
                    window,
                    save_failed: save_error.is_some(),
                };
                workspace.panel.menu = Some(Menu::Confirm(target, count, busy));
                ctx.notify();
            });
        } else {
            eprintln!("Cannot show the close confirmation: no fterm window");
        }
    }
    #[cfg(target_os = "macos")]
    {
        let mut info = format!(
            "{count} local pane(s), {busy} with active or unknown jobs. Local terminals will not be restored; tmux sessions stay running."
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
    }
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
