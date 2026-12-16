use super::{Menu, Store, Workspace, open, open_window, settings, tmux};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};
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
    App {
        window: Option<WindowId>,
        save_failed: bool,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<SavedCommand>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SavedCommand {
    pub id: u64,
    pub name: String,
    pub script: String,
    pub directory: String,
    pub remote: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub embedded: bool,
}

impl SavedCommand {
    pub fn new(name: &str, script: &str, directory: &str, remote: bool) -> Self {
        Self {
            id: WorkspaceId::new().0,
            name: name.trim().into(),
            script: script.into(),
            directory: if directory.trim().is_empty() {
                ""
            } else {
                directory
            }
            .into(),
            remote,
            embedded: false,
        }
    }

    fn validate(&self, has_ssh: bool) -> Result<()> {
        ensure!(
            !self.name.is_empty() && !self.name.chars().any(char::is_control),
            "Enter a command name."
        );
        ensure!(
            !self.script.trim().is_empty()
                && !self.script.chars().any(|ch| ch != '\t' && ch.is_control()),
            "Enter a single-line shell command."
        );
        ensure!(
            self.directory.is_empty()
                || (self.directory.starts_with('/')
                    && !self.directory.chars().any(char::is_control)),
            "Enter an absolute working directory, or leave it blank for the home directory."
        );
        ensure!(!self.remote || has_ssh, "This workspace has no SSH target.");
        ensure!(
            !(self.embedded && self.remote),
            "Embedded GUI requires a local command."
        );
        Ok(())
    }

    pub fn shell(
        &self,
        transport: Option<&crate::ssh::Transport>,
    ) -> Result<alacritty_terminal::tty::Shell> {
        ensure!(
            self.remote == transport.is_some(),
            "The command's execution target is unavailable."
        );
        let args = self.shell_args();
        let (program, args) = if let Some(transport) = transport {
            let mut ssh_args = transport.args(true);
            ssh_args.push(crate::ssh::command_line("/bin/sh", args));
            ("/usr/bin/ssh", ssh_args)
        } else {
            ("/bin/sh", args.into_iter().map(str::to_owned).collect())
        };
        Ok(alacritty_terminal::tty::Shell::new(program.into(), args))
    }

    fn shell_args(&self) -> [&str; 5] {
        [
            "-c",
            r#"cd "${2:-${HOME:?}}" && exec /bin/sh -c "$1""#,
            "fterm-command",
            &self.script,
            &self.directory,
        ]
    }
}

impl WorkspaceConfig {
    pub fn command() -> Self {
        Self {
            id: WorkspaceId::new(),
            name: "Command".into(),
            ssh: None,
            commands: vec![],
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    version: u8,
    windows: Vec<Window>,
    #[serde(default, alias = "children")]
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

fn load(path: &Path) -> Result<Snapshot> {
    let bytes = match fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Snapshot {
                version: 3,
                windows: vec![],
                workspaces: vec![],
            });
        }
        result => result?,
    };
    let mut snapshot: Snapshot = serde_json::from_slice(&bytes)?;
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
            ssh: None,
            name,
            commands: vec![],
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
) -> Result<WorkspaceConfig> {
    add_workspace(&path(ctx), name, ssh)
}

fn add_workspace(
    file: &Path,
    name: &str,
    ssh: Option<crate::ssh::Config>,
) -> Result<WorkspaceConfig> {
    let mut snapshot = load(file)?;
    if ssh.is_some() {
        snapshot.version = 4;
    }
    let workspace = WorkspaceConfig {
        ssh,
        id: WorkspaceId::new(),
        name: name.trim().to_owned(),
        commands: vec![],
    };
    snapshot.workspaces.push(workspace.clone());
    validate(&snapshot)?;
    settings::save_json(&snapshot, file)?;
    Ok(workspace)
}

pub(super) fn rename(ctx: &AppContext, id: WorkspaceId, name: &str) -> Result<String> {
    rename_workspace(&path(ctx), id, name)
}

fn rename_workspace(file: &Path, id: WorkspaceId, name: &str) -> Result<String> {
    let mut snapshot = load(file)?;
    let workspace = snapshot
        .workspaces
        .iter_mut()
        .find(|workspace| workspace.id == id)
        .context("Workspace no longer exists.")?;
    let name = name.trim();
    if workspace.name != name {
        workspace.name = name.to_owned();
        validate(&snapshot)?;
        settings::save_json(&snapshot, file)?;
    }
    Ok(name.to_owned())
}

pub(super) fn remove(ctx: &AppContext, id: WorkspaceId) -> Result<()> {
    remove_workspace(&path(ctx), id)
}

pub(super) fn change_command(
    ctx: &AppContext,
    workspace: WorkspaceId,
    existing: Option<u64>,
    replacement: Option<SavedCommand>,
) -> Result<Vec<SavedCommand>> {
    change_saved_command(&path(ctx), workspace, existing, replacement)
}

fn change_saved_command(
    file: &Path,
    workspace: WorkspaceId,
    existing: Option<u64>,
    replacement: Option<SavedCommand>,
) -> Result<Vec<SavedCommand>> {
    let mut snapshot = load(file)?;
    let commands = &mut snapshot
        .workspaces
        .iter_mut()
        .find(|item| item.id == workspace)
        .context("Workspace no longer exists.")?
        .commands;
    if let Some(id) = existing {
        let index = commands
            .iter()
            .position(|command| command.id == id)
            .context("Command no longer exists.")?;
        if let Some(mut command) = replacement {
            command.id = id;
            commands[index] = command;
        } else {
            commands.remove(index);
        }
    } else {
        commands.push(replacement.context("Missing command.")?);
    }
    let commands = commands.clone();
    validate(&snapshot)?;
    settings::save_json(&snapshot, file)?;
    Ok(commands)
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
        let mut command_ids = HashSet::new();
        let mut command_names = HashSet::new();
        for command in &workspace.commands {
            command.validate(workspace.ssh.is_some())?;
            ensure!(command_ids.insert(command.id), "Duplicate command ID.");
            ensure!(
                command_names.insert(&command.name),
                "Command name already exists."
            );
        }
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
fn saved_commands_persist_by_workspace_and_reject_invalid_updates() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("workspace.json");
    let first = add_workspace(&file, "First", None).unwrap().id;
    let second = add_workspace(&file, "Second", None).unwrap().id;
    let command = SavedCommand::new("Build", "printf 'a b' | wc -c", "/tmp", false);
    change_saved_command(&file, first, None, Some(command.clone())).unwrap();
    change_saved_command(&file, second, None, Some(command.clone())).unwrap();
    rename_workspace(&file, first, "Renamed").unwrap();

    let before = fs::read(&file).unwrap();
    for invalid in [
        SavedCommand::new("Other", "true", "", true),
        SavedCommand::new("Other", "true", "relative", false),
        SavedCommand::new("Build", "true", "", false),
    ] {
        assert!(change_saved_command(&file, first, None, Some(invalid)).is_err());
        assert_eq!(fs::read(&file).unwrap(), before);
    }

    let edited = SavedCommand::new("Test", "make test", "", false);
    change_saved_command(&file, first, Some(command.id), Some(edited)).unwrap();
    let saved = load(&file).unwrap();
    assert_eq!(saved.workspaces[0].commands[0].id, command.id);
    assert_eq!(saved.workspaces[0].commands[0].script, "make test");
    change_saved_command(&file, first, Some(command.id), None).unwrap();
    let saved = load(&file).unwrap();
    assert!(saved.workspaces[0].commands.is_empty());
    assert_eq!(saved.workspaces[1].commands, [command]);
}

#[test]
fn embedded_commands_cannot_run_on_a_remote_target() {
    let mut command = SavedCommand::new("Editor", "editor", "", true);
    assert!(command.validate(true).is_ok());
    command.embedded = true;
    assert!(command.validate(true).is_err());
    command.remote = false;
    assert!(command.validate(true).is_ok());
}

#[test]
fn saved_command_preserves_shell_text_in_remote_quoting_and_requires_its_target() {
    use std::process::Command;

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("a space ' and \\");
    fs::create_dir(&cwd).unwrap();
    let command = SavedCommand::new(
        "Check",
        r#"printf '%s\n' 'a\b' | wc -l; printf '%s\n' "${PWD##*/}"; exit 7"#,
        cwd.to_str().unwrap(),
        true,
    );
    assert!(command.shell(None).is_err());
    let line = crate::ssh::command_line("/bin/sh", command.shell_args());
    let output = Command::new("/bin/sh")
        .args(["-c", &line])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7));
    let text = String::from_utf8(output.stdout).unwrap();
    let (count, name) = text.split_once('\n').unwrap();
    assert_eq!(count.trim(), "1");
    assert_eq!(name.strip_suffix('\n').unwrap(), cwd.file_name().unwrap());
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
                    None,
                    hold,
                    hidden,
                    Some((workspace, tmux::Target::Restore(name))),
                    Ok(snapshot.workspaces.clone()),
                );
            }
            return;
        }
    }
    open_window(ctx, None, hold, false, None, snapshot.map(|s| s.workspaces));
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
    for id in ctx
        .window_ids()
        .filter(|id| window.is_none_or(|w| w == *id))
    {
        if let Some(handle) = ctx.root_view::<Workspace>(id) {
            for pane in handle.as_ref(ctx).local_tabs().flat_map(|t| &t.panes) {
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
    let active = ctx.windows().active_window();
    let owner = if let Some(id) = window {
        ctx.root_view::<Workspace>(id)
    } else {
        active
            .into_iter()
            .chain(ctx.windows().frontmost_window_id())
            .chain(ctx.window_ids())
            .find_map(|id| ctx.root_view::<Workspace>(id))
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
            };
            workspace.panel.menu = Some(Menu::Confirm(target, count, busy));
            ctx.notify();
        });
        #[cfg(target_os = "macos")]
        if active != Some(id) && window.is_none() {
            ctx.windows().show_window_and_focus_app(id);
        }
    } else {
        eprintln!("Cannot show the close confirmation: no fterm window");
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
