use super::{Menu, Store, WindowStart, Workspace, open_window, settings, tmux};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};
use warpui::{
    AppContext, SingletonEntity, ViewContext, ViewHandle, WindowId,
    platform::{
        AppCallbacks, TerminationMode,
        app::{ApproveTerminateResult, TerminationRequestSource},
    },
};

#[derive(Clone, Copy, Debug)]
pub(super) enum Close {
    Pane(u64),
    Tab(u64),
    App {
        window: Option<WindowId>,
        save_failed: bool,
        copying: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(super) struct WorkspaceId(u64);

impl WorkspaceId {
    pub const LEGACY_TMUX: Self = Self(0);

    fn new() -> Self {
        Self(uuid::Uuid::new_v4().as_u64_pair().0)
    }

    pub fn socket(self) -> String {
        if self == Self::LEGACY_TMUX {
            "fterm".into()
        } else {
            format!("fterm-ws-{:016x}", self.0)
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct WorkspaceConfig {
    pub id: WorkspaceId,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh: Option<crate::ssh::Config>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<String>,
}

impl WorkspaceConfig {
    pub fn command() -> Self {
        Self {
            id: WorkspaceId::new(),
            name: "Command".into(),
            working_directory: None,
            ssh: None,
        }
    }
}

#[derive(Serialize)]
struct Snapshot {
    version: u8,
    windows: Vec<Window>,
    workspaces: Vec<WorkspaceConfig>,
}

#[derive(Serialize, Deserialize)]
struct Window {
    hidden: bool,
    workspace: Option<WorkspaceId>,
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

pub(super) fn is_directory_path(path: &str) -> bool {
    path.starts_with('/') || path == "~" || path.starts_with("~/")
}

pub(super) fn resolve_local_path(
    path: &str,
    home: impl FnOnce() -> Result<PathBuf>,
) -> Result<PathBuf> {
    if path.starts_with('/') {
        return Ok(path.into());
    }
    let mut home = home()?;
    if path != "~" {
        let suffix = path
            .strip_prefix("~/")
            .context("Expected an absolute directory or ~/path.")?;
        home.push(suffix.trim_start_matches('/'));
    }
    Ok(home)
}

pub(super) fn local_directory(directory: Option<&str>) -> Result<PathBuf> {
    resolve_local_path(directory.unwrap_or("~"), || {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .context("HOME is not set.")
    })
}

pub(super) fn check_local_directory(directory: &str) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let path = local_directory(Some(directory))?;
    ensure!(fs::metadata(&path)?.is_dir(), "Not a directory.");
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // Entering a directory requires search permission, not permission to list it.
    if unsafe { libc::access(path.as_ptr(), libc::X_OK) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

fn load(path: &Path) -> Result<Snapshot> {
    let bytes = match fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Snapshot {
                version: 3,
                windows: vec![],
                workspaces: vec![],
            });
        }
        result => result.with_context(|| format!("Cannot read {}", path.display()))?,
    };
    decode_snapshot(&bytes).with_context(|| format!("Invalid workspace file {}", path.display()))
}

fn decode_snapshot(bytes: &[u8]) -> Result<Snapshot> {
    #[derive(Deserialize)]
    struct SavedSnapshot {
        version: u8,
        windows: Vec<Window>,
        #[serde(default, alias = "children", deserialize_with = "present_list")]
        workspaces: Option<Vec<WorkspaceConfig>>,
    }

    fn present_list<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Vec<WorkspaceConfig>>, D::Error> {
        Vec::deserialize(deserializer).map(Some)
    }

    let SavedSnapshot {
        version,
        windows,
        workspaces,
    } = serde_json::from_slice(bytes)?;
    let mut snapshot = Snapshot {
        version,
        windows,
        workspaces: match version {
            1 | 2 => workspaces.unwrap_or_default(),
            3 | 4 => workspaces.context("Missing workspaces list")?,
            _ => anyhow::bail!("Unsupported workspace version {version}"),
        },
    };
    if matches!(snapshot.version, 1 | 2) {
        ensure!(
            snapshot.version == 2 || snapshot.workspaces.is_empty(),
            "Invalid v1 workspace list"
        );
        ensure!(
            snapshot
                .workspaces
                .iter()
                .all(|w| w.id != WorkspaceId::LEGACY_TMUX),
            "Invalid legacy workspace ID"
        );
        if snapshot.windows.iter().any(|w| w.tmux_session.is_some()) {
            snapshot.add_legacy_tmux();
            for window in &mut snapshot.windows {
                if window.tmux_session.is_some() {
                    window.workspace = Some(WorkspaceId::LEGACY_TMUX);
                }
            }
        }
        snapshot.version = 3;
    }
    validate(&snapshot)?;
    Ok(snapshot)
}

impl Snapshot {
    fn add_legacy_tmux(&mut self) {
        let mut name = "tmux".to_owned();
        let mut index = 2;
        while self.workspaces.iter().any(|w| w.name == name) {
            name = format!("tmux {index}");
            index += 1;
        }
        self.workspaces.push(WorkspaceConfig {
            id: WorkspaceId::LEGACY_TMUX,
            working_directory: None,
            ssh: None,
            name,
        });
    }
}

fn restored_windows(snapshot: &Snapshot) -> Vec<(WorkspaceId, String, bool)> {
    snapshot
        .windows
        .iter()
        .filter_map(|w| Some((w.workspace?, w.tmux_session.clone()?, w.hidden)))
        .collect()
}

pub(super) fn catalog(ctx: &AppContext, legacy_tmux: bool) -> Result<Vec<WorkspaceConfig>> {
    let file = path(ctx);
    let mut snapshot = load(&file)?;
    if legacy_tmux
        && !snapshot
            .workspaces
            .iter()
            .any(|w| w.id == WorkspaceId::LEGACY_TMUX)
    {
        snapshot.add_legacy_tmux();
        settings::save_json(&snapshot, &file)?;
    }
    Ok(snapshot.workspaces)
}

pub(super) fn create(
    ctx: &AppContext,
    name: &str,
    ssh: Option<crate::ssh::Config>,
    directory: &str,
) -> Result<WorkspaceConfig> {
    create_workspace(&path(ctx), name, ssh, directory)
}

#[cfg(test)]
fn add_workspace(
    file: &Path,
    name: &str,
    ssh: Option<crate::ssh::Config>,
) -> Result<WorkspaceConfig> {
    create_workspace(file, name, ssh, "")
}

fn create_workspace(
    file: &Path,
    name: &str,
    ssh: Option<crate::ssh::Config>,
    directory: &str,
) -> Result<WorkspaceConfig> {
    let mut snapshot = load(file)?;
    if ssh.is_some() {
        snapshot.version = 4;
    }
    let workspace = WorkspaceConfig {
        ssh,
        working_directory: (!directory.is_empty()).then(|| directory.to_owned()),
        id: WorkspaceId::new(),
        name: name.trim().to_owned(),
    };
    snapshot.workspaces.push(workspace.clone());
    validate(&snapshot)?;
    settings::save_json(&snapshot, file)?;
    Ok(workspace)
}

pub(super) fn edit(
    ctx: &AppContext,
    id: WorkspaceId,
    name: Option<&str>,
    directory: &str,
) -> Result<WorkspaceConfig> {
    edit_workspace(&path(ctx), id, name, directory)
}

#[cfg(test)]
fn rename_workspace(file: &Path, id: WorkspaceId, name: &str) -> Result<String> {
    Ok(edit_workspace(file, id, Some(name), "")?.name)
}

fn edit_workspace(
    file: &Path,
    id: WorkspaceId,
    name: Option<&str>,
    directory: &str,
) -> Result<WorkspaceConfig> {
    let mut snapshot = load(file)?;
    let workspace = snapshot
        .workspaces
        .iter_mut()
        .find(|workspace| workspace.id == id)
        .context("Workspace no longer exists.")?;
    if let Some(name) = name {
        workspace.name = name.trim().to_owned();
    }
    workspace.working_directory = (!directory.is_empty()).then(|| directory.to_owned());
    let updated = workspace.clone();
    validate(&snapshot)?;
    settings::save_json(&snapshot, file)?;
    Ok(updated)
}

pub(super) fn remove(ctx: &AppContext, id: WorkspaceId) -> Result<()> {
    remove_workspace(&path(ctx), id)
}

pub(super) fn move_workspace(
    ctx: &AppContext,
    id: WorkspaceId,
    neighbor: WorkspaceId,
) -> Result<Vec<WorkspaceId>> {
    reorder_workspaces(&path(ctx), id, neighbor)
}

fn reorder_workspaces(
    file: &Path,
    id: WorkspaceId,
    neighbor: WorkspaceId,
) -> Result<Vec<WorkspaceId>> {
    let mut snapshot = load(file)?;
    let index = |id| {
        snapshot
            .workspaces
            .iter()
            .position(|workspace| workspace.id == id)
            .context("Workspace no longer exists.")
    };
    let (from, to) = (index(id)?, index(neighbor)?);
    snapshot.workspaces.swap(from, to);
    settings::save_json(&snapshot, file)?;
    Ok(snapshot
        .workspaces
        .iter()
        .map(|workspace| workspace.id)
        .collect())
}

fn remove_workspace(file: &Path, id: WorkspaceId) -> Result<()> {
    let mut snapshot = load(file)?;
    let index = snapshot
        .workspaces
        .iter()
        .position(|workspace| workspace.id == id)
        .context("Workspace no longer exists.")?;
    snapshot.workspaces.remove(index);
    snapshot
        .windows
        .retain(|window| window.workspace != Some(id));
    settings::save_json(&snapshot, file)
}

fn validate(snapshot: &Snapshot) -> Result<()> {
    ensure!(
        matches!(snapshot.version, 3 | 4),
        "Unsupported workspace version"
    );
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    for workspace in &snapshot.workspaces {
        if let Some(path) = &workspace.working_directory {
            ensure!(
                is_directory_path(path) && !path.chars().any(char::is_control),
                "Use an absolute directory or ~/path."
            );
        }
        if let Some(ssh) = &workspace.ssh {
            ensure!(
                snapshot.version == 4 && workspace.id != WorkspaceId::LEGACY_TMUX,
                "Invalid SSH workspace"
            );
            ssh.validate()?;
        }
        ensure!(ids.insert(workspace.id), "Duplicate workspace ID");
        ensure!(
            !workspace.name.is_empty()
                && workspace.name.trim() == workspace.name
                && !workspace.name.chars().any(char::is_control),
            "Enter a single-line workspace name."
        );
        ensure!(names.insert(&workspace.name), "Workspace already exists.");
    }
    for window in &snapshot.windows {
        if let Some(session) = &window.tmux_session {
            ensure!(
                window.workspace.is_some_and(|id| ids.contains(&id)),
                "Missing tmux workspace"
            );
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
    assert_eq!(
        restored_windows(&load(&file).unwrap()),
        vec![(WorkspaceId::LEGACY_TMUX, "项目 A".into(), true)]
    );
}

#[test]
fn ssh_catalog_keeps_connection_settings_and_scoped_restore_without_passwords() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.json");
    let config = crate::ssh::Config {
        host: "build".into(),
        user: "tester".into(),
        port: Some(2222),
    };
    let item = add_workspace(&path, "Remote", Some(config)).unwrap();
    let mut catalog = load(&path).unwrap();
    catalog.windows.push(Window {
        hidden: false,
        workspace: Some(item.id),
        tmux_session: Some("dev".into()),
    });
    settings::save_json(&catalog, &path).unwrap();
    let saved = load(&path).unwrap();
    assert_eq!(
        restored_windows(&saved),
        vec![(item.id, "dev".into(), false)]
    );
    assert_eq!(
        serde_json::to_value(&saved.workspaces[0]).unwrap()["ssh"],
        serde_json::json!({"host":"build","user":"tester","port":2222})
    );
    let mut invalid = serde_json::to_value(&saved).unwrap();
    invalid["workspaces"][0]["ssh"]["password"] = serde_json::json!("not allowed");
    fs::write(&path, invalid.to_string()).unwrap();
    assert!(load(&path).is_err());
}

#[test]
fn directory_edits_preserve_literal_paths_and_other_workspace_fields() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("workspace.json");
    let path = "~/项目/it's $HOME #1 ";
    let item = create_workspace(&file, "A", None, path).unwrap();
    assert_eq!(
        load(&file).unwrap().workspaces[0]
            .working_directory
            .as_deref(),
        Some(path)
    );
    let before = fs::read(&file).unwrap();
    for invalid in ["../a", "~other", "/a\nb", "$HOME/path"] {
        assert!(edit_workspace(&file, item.id, Some("B"), invalid).is_err());
        assert_eq!(fs::read(&file).unwrap(), before);
    }
    edit_workspace(&file, item.id, None, "").unwrap();
    let saved = load(&file).unwrap();
    assert_eq!(saved.workspaces[0].name, "A");
    assert!(saved.workspaces[0].working_directory.is_none());
}

#[test]
fn rename_preserves_workspace_identity_and_rejects_invalid_names() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("workspace.json");
    let local = add_workspace(&file, "Local", None).unwrap();
    let remote = add_workspace(
        &file,
        "Remote",
        Some(crate::ssh::Config {
            host: "build".into(),
            user: "tester".into(),
            port: Some(2222),
        }),
    )
    .unwrap();
    let mut snapshot = load(&file).unwrap();
    snapshot.windows.push(Window {
        hidden: true,
        workspace: Some(remote.id),
        tmux_session: Some("dev".into()),
    });
    settings::save_json(&snapshot, &file).unwrap();
    let before = fs::read(&file).unwrap();
    for name in ["Local", " ", "a\nb"] {
        assert!(rename_workspace(&file, remote.id, name).is_err());
        assert_eq!(fs::read(&file).unwrap(), before);
    }

    assert_eq!(
        rename_workspace(&file, remote.id, " 项目 A ").unwrap(),
        "项目 A"
    );
    let mut expected: serde_json::Value = serde_json::from_slice(&before).unwrap();
    expected["workspaces"][1]["name"] = serde_json::json!("项目 A");
    let after: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(after, expected);
    assert_eq!(rename_workspace(&file, local.id, "local").unwrap(), "local");
}

#[test]
fn workspace_order_persists_without_renaming() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("workspace.json");
    let first = add_workspace(&file, "First", None).unwrap();
    let second = add_workspace(&file, "Second", None).unwrap();
    assert_eq!(
        reorder_workspaces(&file, first.id, second.id).unwrap(),
        [second.id, first.id]
    );
    let saved = load(&file).unwrap();
    assert_eq!(saved.workspaces[0].id, second.id);
    assert_eq!(saved.workspaces[0].name, "Second");
    assert_eq!(saved.workspaces[1].id, first.id);
    assert_eq!(saved.workspaces[1].name, "First");
}

#[test]
fn flat_workspaces_preserve_old_ids_and_do_not_reserve_names() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("workspace.json");
    assert!(load(&file).unwrap().workspaces.is_empty());
    fs::write(
        &file,
        r#"{"version":2,"windows":[],"children":[{"id":123,"name":"项目 A"}]}"#,
    )
    .unwrap();
    let a = load(&file).unwrap().workspaces.remove(0);
    let b = add_workspace(&file, " Root ", None).unwrap();
    assert_ne!(a.id.socket(), b.id.socket());
    assert_ne!(b.id.socket(), "fterm");
    for name in ["Root", "项目 A", " ", "a\nb"] {
        assert!(add_workspace(&file, name, None).is_err());
    }
    let saved = load(&file).unwrap();
    assert_eq!(saved.workspaces.len(), 2);
    assert_eq!(saved.workspaces[0].id, WorkspaceId(123));
    assert_eq!(saved.workspaces[1].name, "Root");
    assert!(restored_windows(&saved).is_empty());
    fs::write(&file, b"{broken").unwrap();
    assert!(add_workspace(&file, "C", None).is_err());
    assert_eq!(fs::read(&file).unwrap(), b"{broken");
}

#[test]
fn modern_snapshot_without_a_catalog_is_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("workspace.json");
    for version in [3, 4] {
        let incomplete = format!(r#"{{"version":{version},"windows":[]}}"#);
        fs::write(&file, &incomplete).unwrap();
        let result = add_workspace(&file, "Local", None);
        assert!(result.is_err());
        let message = format!("{:#}", result.unwrap_err());
        assert!(message.contains(file.to_str().unwrap()), "{message}");
        assert!(message.contains("Missing workspaces list"), "{message}");
        assert_eq!(fs::read_to_string(&file).unwrap(), incomplete);
    }
}

#[test]
fn remove_prunes_only_the_deleted_workspaces_restore_records() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("workspace.json");
    let removed = add_workspace(&file, "Removed", None).unwrap();
    let kept = add_workspace(&file, "Kept", None).unwrap();
    let mut snapshot = load(&file).unwrap();
    snapshot.windows = vec![
        Window {
            hidden: true,
            workspace: Some(removed.id),
            tmux_session: Some("dev".into()),
        },
        Window {
            hidden: false,
            workspace: Some(kept.id),
            tmux_session: Some("dev".into()),
        },
    ];
    settings::save_json(&snapshot, &file).unwrap();
    remove_workspace(&file, removed.id).unwrap();
    let saved = load(&file).unwrap();
    assert_eq!(
        restored_windows(&saved),
        vec![(kept.id, "dev".into(), false)]
    );
    assert_eq!(saved.workspaces.len(), 1);
    assert_eq!(saved.workspaces[0].id, kept.id);
}

pub fn reopen(ctx: &mut AppContext, hold: bool) {
    super::ensure_settings(ctx);
    let snapshot = load(&path(ctx));
    if let Ok(snapshot) = &snapshot {
        let windows = restored_windows(snapshot);
        if !windows.is_empty() {
            for (workspace, name, hidden) in windows {
                open_window(
                    ctx,
                    WindowStart::Tmux(workspace, tmux::Target::Restore(name)),
                    hold,
                    hidden,
                    Ok(snapshot.workspaces.clone()),
                );
            }
            return;
        }
    }
    let start = if hold {
        WindowStart::NewTerminal(None)
    } else {
        WindowStart::AttachFirstSession
    };
    open_window(ctx, start, hold, false, snapshot.map(|s| s.workspaces));
}

fn frontmost_workspace(ctx: &AppContext) -> Option<ViewHandle<Workspace>> {
    ctx.windows()
        .active_window()
        .into_iter()
        .chain(ctx.windows().frontmost_window_id())
        .chain(ctx.window_ids())
        .find_map(|id| ctx.root_view::<Workspace>(id))
}

#[cfg(target_os = "macos")]
pub(super) fn update_check_is_blocked(ctx: &AppContext) -> bool {
    frontmost_workspace(ctx).is_some_and(|view| {
        let panel = &view.as_ref(ctx).panel;
        panel.current_error().is_some()
            || panel.picker.is_some()
            || panel.naming()
            || matches!(
                panel.menu,
                Some(Menu::Confirm(..) | Menu::CheckingDirectory(_) | Menu::DirectoryError(_))
            )
    })
}

#[cfg(target_os = "macos")]
pub(super) fn check_for_updates(ctx: &mut AppContext) {
    use super::Action;
    use warpui::TypedActionView;

    if update_check_is_blocked(ctx) {
        eprintln!("Cannot show the update check while a dialog is open");
        return;
    }
    let Some(view) = frontmost_workspace(ctx).or_else(|| {
        reopen(ctx, false);
        frontmost_workspace(ctx)
    }) else {
        eprintln!("Cannot show the update check: no fterm window");
        return;
    };
    let id = view.window_id(ctx);
    view.update(ctx, |workspace, ctx| {
        workspace.handle_action(&Action::UpdateSettings, ctx);
        workspace.handle_action(&Action::CheckForUpdates, ctx);
    });
    if ctx.windows().active_window() != Some(id) {
        ctx.windows().show_window_and_focus_app(id);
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
                        workspace: w.workspace_id(),
                        hidden: w.panel.hidden,
                        tmux_session: Some(name.to_owned()),
                    });
                } else if let Some((id, name)) = &w.deferred_restore
                    && w.workspace_id().is_none_or(|active| active == *id)
                {
                    windows.push(Window {
                        workspace: Some(*id),
                        hidden: false,
                        tmux_session: Some(name.clone()),
                    });
                }
            }
        }
    }
    if persistent {
        let file = path(ctx);
        // Never replace an unreadable snapshot, even if a second window was opened.
        let mut snapshot = load(&file)?;
        if windows.is_empty() && snapshot.workspaces.is_empty() {
            return match fs::remove_file(file) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                result => Ok(result?),
            };
        }
        snapshot.windows = windows;
        validate(&snapshot)?;
        settings::save_json(&snapshot, &file)?;
    }
    Ok(())
}

fn approve(ctx: &mut AppContext, window: Option<WindowId>, system: bool) -> ApproveTerminateResult {
    let mut count = 0;
    let mut busy = 0;
    let mut copying = false;
    for id in ctx
        .window_ids()
        .filter(|id| window.is_none_or(|w| w == *id))
    {
        if let Some(handle) = ctx.root_view::<Workspace>(id) {
            let workspace = handle.as_ref(ctx);
            copying |= workspace
                .panel
                .picker
                .as_ref()
                .is_some_and(crate::picker::Picker::is_copying);
            for pane in workspace.local_tabs().flat_map(|t| &t.panes) {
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
        eprintln!("Cannot save workspace: {e:#}");
    }
    if system || (!copying && busy == 0 && count <= 1 && save_error.is_none()) {
        return ApproveTerminateResult::Terminate;
    }
    let owner = if let Some(id) = window {
        ctx.root_view::<Workspace>(id)
    } else {
        frontmost_workspace(ctx)
    };
    if let Some(handle) = owner {
        #[cfg(target_os = "macos")]
        let id = handle.window_id(ctx);
        handle.update(ctx, |workspace, ctx| {
            workspace.panel.cancel();
            workspace.find = None;
            workspace.marked.clear();
            let target = Close::App {
                window,
                save_failed: save_error.is_some(),
                copying,
            };
            workspace.panel.menu = Some(Menu::Confirm(target, count, busy));
            ctx.notify();
        });
        #[cfg(target_os = "macos")]
        if window.is_none() && ctx.windows().active_window() != Some(id) {
            ctx.windows().show_window_and_focus_app(id);
        }
    } else {
        eprintln!("Cannot show the close confirmation: no fterm window");
    }
    ApproveTerminateResult::Cancel
}

pub(super) fn callbacks() -> AppCallbacks {
    AppCallbacks {
        on_active_window_changed: Some(Box::new(crate::bell::activated)),
        on_become_active: Some(Box::new(crate::bell::activated)),
        #[cfg(target_os = "macos")]
        on_notification_clicked: Some(Box::new(crate::bell::clicked)),
        on_new_window_requested: Some(Box::new(|ctx| {
            if ctx.window_ids().next().is_none() {
                reopen(ctx, false);
            } else {
                let workspaces = catalog(ctx, false);
                open_window(
                    ctx,
                    WindowStart::AttachFirstSession,
                    false,
                    false,
                    workspaces,
                );
            }
        })),
        on_should_close_window: Some(Box::new(|id, ctx| approve(ctx, Some(id), false))),
        on_should_terminate_app: Some(Box::new(|source, ctx| {
            approve(ctx, None, source == TerminationRequestSource::System)
        })),
        ..Default::default()
    }
}
