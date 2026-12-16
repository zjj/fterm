//! Local adapter for Warp's compact vertical tabs (AGPL-3.0-only).
#[path = "../vendor/warp/app/src/workspace/view/vertical_tabs/layout.rs"]
mod layout;

pub(super) const DEFAULT_WIDTH: f32 = layout::PANEL_WIDTH;
const TREE_INDENT: f32 = 12.;
const BUTTON_PADDING: f32 = 4.;
const CHEVRON_SIZE: f32 = 12.;
const DISCLOSURE_WIDTH: f32 = CHEVRON_SIZE + 2. * BUTTON_PADDING;
const TREE_ICON_INSET: f32 = 2.;

use crate::input::Input;
use crate::{
    Action, Group, Pane, Source, Tab, TabGroup, Target, Workspace, panes::Direction, tmux,
    workspace::Close,
};
use pathfinder_geometry::vector::{Vector2F, vec2f};
use std::{any::Any, collections::HashMap};
use warpui::{TypedActionView, color::ColorU, elements::*, text_layout::ClipConfig};

use crate::settings::{Colors, Preferences, SidebarSize};
use crate::ssh;
use crate::workspace::{self, SavedCommand, WorkspaceConfig, WorkspaceId};

pub(super) trait CopyableText {
    fn copyable(self) -> Box<dyn Element>;
    fn copy_value(self, value: String) -> Box<dyn Element>;
}

impl CopyableText for Text {
    fn copyable(self) -> Box<dyn Element> {
        let value = self.text().to_owned();
        self.copy_value(value)
    }

    fn copy_value(self, value: String) -> Box<dyn Element> {
        EventHandler::new(self.finish())
            .on_right_mouse_down(move |ctx, _, _, modifiers| {
                if !modifiers.shift {
                    return DispatchEventResult::PropagateToParent;
                }
                ctx.dispatch_typed_action(Action::CopyText(value.clone()));
                DispatchEventResult::StopPropagation
            })
            .finish()
    }
}

impl DropTargetData for Target {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

// Only blank space below the tree is an "ungroup" drop target.
#[derive(Debug)]
struct TreeRows;

impl DropTargetData for TreeRows {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Menu {
    Error,
    Workspace(WorkspaceId, Vector2F),
    WorkspaceAdd(WorkspaceId, Vector2F),
    Session(WorkspaceId, u64, Vector2F),
    NewWorkspace,
    RenameWorkspace(WorkspaceId),
    EditCommand(WorkspaceId, Option<u64>),
    Command(WorkspaceId, u64, Vector2F),
    NewTmux(WorkspaceId),
    NewTab(Vector2F),
    NameTab(Option<WorkspaceId>),
    NameGroup(u64),
    Confirm(crate::workspace::Close, usize, usize),
    Settings,
    View,
    Item(Target, Vector2F),
    Pane(Source, u64, Vector2F),
    Terminal(Vector2F, bool),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Field {
    Command,
    Directory,
    Branch,
}

const FIELDS: [(Field, &str); 3] = [
    (Field::Command, "Command"),
    (Field::Directory, "Working Directory"),
    (Field::Branch, "Branch"),
];

impl Tab {
    fn tmux_split_count(&self) -> Option<usize> {
        (self.tmux_title.is_some() && self.panes.len() > 1).then_some(self.panes.len())
    }
}

impl Pane {
    fn field(&self, field: Field) -> Option<String> {
        match field {
            Field::Command => Some(self.title.clone()),
            Field::Directory => self.directory.as_ref().map(|p| p.display().to_string()),
            Field::Branch => self.branch.clone(),
        }
    }

    pub(super) fn refresh_branch(&mut self, ctx: &mut warpui::ViewContext<Workspace>) {
        let Some(path) = self.directory.clone() else {
            return;
        };
        if self
            .branch_check
            .is_some_and(|last| last.elapsed().as_secs() < 2)
        {
            return;
        }
        let id = self.id;
        let checked = std::time::Instant::now();
        self.branch_check = Some(checked);
        ctx.spawn(
            async move {
                let git = if cfg!(target_os = "macos") {
                    "/usr/bin/git"
                } else {
                    "git"
                };
                match std::process::Command::new(git)
                    .arg("-C")
                    .arg(path)
                    .args(["symbolic-ref", "--quiet", "--short", "HEAD"])
                    .output()
                {
                    Ok(out) if out.status.success() => {
                        Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
                    }
                    Ok(_) => None, // Not a repository or detached HEAD.
                    Err(err) => {
                        eprintln!("Cannot read local Git branch: {err}");
                        None
                    }
                }
            },
            move |workspace, branch, ctx| {
                if let Some(tab) = workspace
                    .tabs
                    .iter_mut()
                    .flat_map(|t| &mut t.panes)
                    .find(|t| t.id == id)
                    && tab.branch_check == Some(checked)
                    && tab.branch != branch
                {
                    tab.branch = branch;
                    ctx.notify();
                }
            },
        );
    }
}

pub(super) struct SessionView<'a> {
    pub(super) source: Source,
    tmux: &'a crate::TmuxWorkspace,
    tabs: &'a [Tab],
    groups: &'a [Group],
}

struct Folder {
    workspace: WorkspaceConfig,
    connection: Option<ssh::Connection>,
    pending_ssh: Option<(Option<WorkspaceId>, Action)>,
    collapsed: bool,
    region: MouseStateHandle,
    toggle: MouseStateHandle,
    label: MouseStateHandle,
    add: MouseStateHandle,
    sessions: Vec<(u64, String, MouseStateHandle)>,
    command_mouse: HashMap<u64, MouseStateHandle>,
    request: u64,
    error: Option<String>,
}

impl Folder {
    fn disconnected(&self) -> bool {
        self.workspace.ssh.is_some() && self.connection.is_none()
    }

    fn new(workspace: WorkspaceConfig, collapsed: bool) -> Self {
        let command_mouse = workspace
            .commands
            .iter()
            .map(|command| (command.id, Default::default()))
            .collect();
        Self {
            workspace,
            connection: None,
            pending_ssh: None,
            collapsed,
            region: Default::default(),
            toggle: Default::default(),
            label: Default::default(),
            add: Default::default(),
            sessions: Vec::new(),
            command_mouse,
            request: 0,
            error: None,
        }
    }

    fn set_commands(&mut self, commands: &[SavedCommand]) {
        self.command_mouse
            .retain(|id, _| commands.iter().any(|command| command.id == *id));
        for command in commands {
            self.command_mouse.entry(command.id).or_default();
        }
        self.workspace.commands = commands.to_vec();
    }
}

fn move_options<T: Copy>(
    items: &[T],
    index: usize,
    labels: [&'static str; 2],
    action: impl Fn(T) -> Action,
) -> impl Iterator<Item = (&'static str, Action)> {
    [index.checked_sub(1), index.checked_add(1)]
        .into_iter()
        .zip(labels)
        .filter_map(move |(neighbor, label)| Some((label, action(*items.get(neighbor?)?))))
}

pub struct Panel {
    errors: std::collections::VecDeque<String>,
    error_scroll: ClippedScrollStateHandle,
    error_pointer: MouseStateHandle,
    error_selection: SelectionHandle,
    pub(super) selected_error_text: Option<String>,
    remote: bool,
    embedded: bool,
    form_fields: [Input; 3],
    field: usize,
    pub name_input: Input,
    pub session_error: Option<String>,
    folders: Vec<Folder>,
    empty_actions: [MouseStateHandle; 2],
    pub hidden: bool,
    pub menu: Option<Menu>,
    pub right_paste: bool,
    view_panes: bool,
    expanded: bool,
    primary: Field,
    secondary: Field,
    hover_details: bool,
    pub edit: Option<(Target, Input)>,
    width: ResizableStateHandle,
    scroll: ClippedScrollStateHandle,
    controls: [MouseStateHandle; 5],
    menu_items: [MouseStateHandle; 13],
    remove_mouse: MouseStateHandle,
}
impl Default for Panel {
    fn default() -> Self {
        Self {
            errors: Default::default(),
            error_scroll: Default::default(),
            error_pointer: Default::default(),
            error_selection: Default::default(),
            selected_error_text: None,
            name_input: Input::default(),
            remote: false,
            embedded: false,
            form_fields: Default::default(),
            field: 0,
            session_error: None,
            folders: Vec::new(),
            empty_actions: Default::default(),
            hidden: false,
            menu: None,
            expanded: false,
            right_paste: false,
            view_panes: false,
            primary: Field::Command,
            secondary: Field::Directory,
            hover_details: false,
            edit: None,
            width: resizable_state_handle(layout::PANEL_WIDTH),
            scroll: Default::default(),
            controls: Default::default(),
            menu_items: Default::default(),
            remove_mouse: Default::default(),
        }
    }
}
impl crate::Disclosure {
    pub(super) fn expanded(&self, panel: &Panel) -> bool {
        !self.collapsed || !panel.query().is_empty()
    }
}

impl Panel {
    pub(super) fn report_error(&mut self, message: String) {
        if !self.errors.contains(&message) {
            self.errors.push_back(message);
        }
    }

    pub(super) fn report_workspace_error(&mut self, id: WorkspaceId, message: String) {
        let name = &self.folder(id).workspace.name;
        self.report_error(format!("{name}\n{message}"));
    }

    pub(super) fn current_error(&self) -> Option<&str> {
        self.errors.front().map(String::as_str)
    }

    pub(super) fn dismiss_error(&mut self) {
        self.errors.pop_front();
        self.error_scroll = Default::default();
        self.error_selection.clear();
        self.selected_error_text = None;
    }

    pub(super) fn pane_list(&self) -> crate::Disclosure {
        crate::Disclosure {
            collapsed: !self.view_panes,
            mouse: Default::default(),
        }
    }

    pub(super) fn init_tree(&mut self, items: Vec<WorkspaceConfig>) {
        self.folders = items
            .into_iter()
            .map(|item| Folder::new(item, true))
            .collect();
    }

    pub(super) fn new_workspace(&mut self) {
        self.cancel();
        self.remote = false;
        self.form_fields = Default::default();
        self.name_input = Input::default();
        self.session_error = None;
        self.menu = Some(Menu::NewWorkspace);
    }

    pub(super) fn set_remote(&mut self, remote: bool) {
        self.remote = remote;
        self.select_field(if remote && !self.name_input.as_str().is_empty() {
            1
        } else {
            0
        });
    }

    pub(super) fn saved_command(&self, workspace: WorkspaceId, id: u64) -> Option<&SavedCommand> {
        self.folders
            .iter()
            .find(|folder| folder.workspace.id == workspace)?
            .workspace
            .commands
            .iter()
            .find(|command| command.id == id)
    }

    pub(super) fn edit_command(&mut self, workspace: WorkspaceId, id: Option<u64>) {
        let command = id.and_then(|id| self.saved_command(workspace, id)).cloned();
        self.cancel();
        if id.is_some() && command.is_none() {
            self.report_error("Command no longer exists.".into());
            return;
        }
        self.name_input = Input::default();
        self.form_fields = Default::default();
        self.remote = self.is_remote(workspace);
        self.embedded = false;
        if let Some(command) = command {
            self.name_input = Input::from(command.name.as_str());
            self.form_fields[0] = Input::from(command.script.as_str());
            self.form_fields[1] = Input::from(command.directory.as_str());
            self.remote = command.remote;
            self.embedded = command.embedded;
        }
        self.session_error = None;
        self.menu = Some(Menu::EditCommand(workspace, id));
    }

    pub(super) fn set_command_target(&mut self, remote: bool) {
        if let Some(Menu::EditCommand(workspace, _)) = self.menu {
            self.remote = remote && self.is_remote(workspace);
            if self.remote {
                self.embedded = false;
            }
            self.session_error = None;
        }
    }

    pub(super) fn set_embedded(&mut self, embedded: bool) {
        if matches!(self.menu, Some(Menu::EditCommand(..))) && !self.remote {
            self.embedded = embedded;
            self.session_error = None;
        }
    }

    pub(super) fn select_field(&mut self, index: usize) {
        if index != self.field {
            self.name_field().cancel_drag();
        }
        self.field = index;
        self.session_error = None;
    }

    pub(super) fn name_field(&mut self) -> &mut Input {
        if self.field == 0 {
            &mut self.name_input
        } else {
            &mut self.form_fields[self.field - 1]
        }
    }

    pub(super) fn next_field(&mut self, backwards: bool) {
        let count = self.form_field_count();
        if count > 1 {
            self.select_field((self.field + if backwards { count - 1 } else { 1 }) % count);
        }
    }

    fn form_field_count(&self) -> usize {
        match self.menu {
            Some(Menu::NewWorkspace) if self.remote => 4,
            Some(Menu::EditCommand(..)) => 3,
            _ => 1,
        }
    }

    fn folder(&self, id: WorkspaceId) -> &Folder {
        self.folders
            .iter()
            .find(|f| f.workspace.id == id)
            .expect("known workspace")
    }

    pub(super) fn is_remote(&self, id: WorkspaceId) -> bool {
        self.folder(id).workspace.ssh.is_some()
    }

    pub(super) fn transport(
        &self,
        id: WorkspaceId,
    ) -> Result<Option<ssh::Transport>, &'static str> {
        let folder = self.folder(id);
        if folder.workspace.ssh.is_none() {
            return Ok(None);
        }
        folder
            .connection
            .as_ref()
            .and_then(|c| c.transport.clone())
            .map(Some)
            .ok_or("SSH not connected. Click the workspace to reconnect.")
    }

    pub fn needs_branch(&self) -> bool {
        self.expanded
            || self.primary == Field::Branch
            || self.secondary == Field::Branch
            || self.hover_details
    }
    pub fn configure(&mut self, action: &Action) {
        match *action {
            Action::Density(value) => self.expanded = value,
            Action::Primary(field) => {
                if field == self.secondary {
                    self.secondary = self.primary;
                }
                self.primary = field;
            }
            Action::Secondary(field) => self.secondary = field,
            Action::HoverDetails => self.hover_details = !self.hover_details,
            _ => unreachable!(),
        }
    }
    pub fn cancel(&mut self) {
        self.field = 0;
        self.menu = None;
        self.edit = None;
    }
    pub fn reveal(&self, id: u64) {
        self.scroll.scroll_to_position(ScrollTarget {
            position_id: format!("tab_{id}"),
            mode: ScrollToPositionMode::FullyIntoView,
        });
    }
    pub(super) fn reset_terminal(&mut self, active: u64) {
        self.cancel();
        self.reveal(active);
    }
    fn folder_mut(&mut self, id: WorkspaceId) -> &mut Folder {
        self.find_folder_mut(id).expect("known workspace")
    }

    fn find_folder_mut(&mut self, id: WorkspaceId) -> Option<&mut Folder> {
        self.folders.iter_mut().find(|f| f.workspace.id == id)
    }
    pub(super) fn reveal_workspace(&mut self, id: WorkspaceId) {
        self.folder_mut(id).collapsed = false;
    }
    pub(super) fn record_session(&mut self, workspace: WorkspaceId, id: u64, name: &str) {
        let folder = self.folder_mut(workspace);
        if let Some((_, title, _)) = folder.sessions.iter_mut().find(|(key, ..)| *key == id) {
            name.clone_into(title);
        } else {
            folder.sessions.push((id, name.into(), Default::default()));
        }
    }
    pub(super) fn naming(&self) -> bool {
        matches!(
            self.menu,
            Some(
                Menu::NewWorkspace
                    | Menu::RenameWorkspace(_)
                    | Menu::EditCommand(..)
                    | Menu::NewTmux(_)
                    | Menu::NameTab(_)
                    | Menu::NameGroup(_)
            )
        )
    }
    pub fn input(&mut self) -> Option<&mut Input> {
        self.edit.as_mut().map(|(_, s)| s)
    }
    fn query(&self) -> &str {
        match &self.edit {
            Some((Target::End, s)) => s.as_str(),
            _ => "",
        }
    }
}

fn icon(colors: Colors, name: &'static str, size: f32) -> Box<dyn Element> {
    ConstrainedBox::new(Icon::new(name, colors.fg).finish())
        .with_width(size)
        .with_height(size)
        .finish()
}
pub(super) fn region_frame(colors: Colors, body: Box<dyn Element>, inset: f32) -> Container {
    Container::new(body)
        .with_uniform_padding(inset - 1.)
        .with_border(Border::all(1.).with_border_fill(Fill::Solid(colors.overlay(38))))
        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)))
}

fn chevron(collapsed: bool) -> &'static str {
    if collapsed {
        "chevron-right.svg"
    } else {
        "chevron-down.svg"
    }
}

fn tree_row_padding(expanded: bool, scale: f32) -> Padding {
    // pane_row adds a one-pixel border, unlike the workspace title.
    Padding::uniform(scale * if expanded { 13. } else { 8. })
        .with_left(TREE_ICON_INSET * scale - 1.)
}

fn button(
    colors: Colors,
    mouse: &MouseStateHandle,
    child: Box<dyn Element>,
    action: Action,
) -> Box<dyn Element> {
    padded_button(colors, mouse, child, action, BUTTON_PADDING)
}

fn padded_button(
    colors: Colors,
    mouse: &MouseStateHandle,
    child: Box<dyn Element>,
    action: Action,
    padding: f32,
) -> Box<dyn Element> {
    button_hoverable(colors, mouse, child, action, padding).finish()
}

fn button_hoverable(
    colors: Colors,
    mouse: &MouseStateHandle,
    child: Box<dyn Element>,
    action: Action,
    padding: f32,
) -> Hoverable {
    Hoverable::new(mouse.clone(), move |state| {
        Container::new(child)
            .with_uniform_padding(padding)
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)))
            .with_background_color(colors.overlay(if state.is_hovered() { 26 } else { 0 }))
            .finish()
    })
    .on_click(move |ctx, _, _| ctx.dispatch_typed_action(action.clone()))
}

impl Workspace {
    pub(super) fn await_ssh(
        &mut self,
        action: &Action,
        ctx: &mut warpui::ViewContext<Self>,
    ) -> bool {
        let id = match *action {
            Action::SelectWorkspace(id)
            | Action::OpenTmux(id, _)
            | Action::Menu(Menu::NameTab(Some(id)) | Menu::NewTmux(id)) => id,
            Action::SourceAction(
                Source {
                    workspace: id,
                    connection: 0,
                },
                ref action,
            ) if matches!(**action, Action::Add) => id,
            Action::RunCommand(id, ref command)
                if command.remote && self.panel.saved_command(id, command.id) == Some(command) =>
            {
                id
            }
            Action::ToggleWorkspace(id)
                if self.panel.folder(id).collapsed
                    && self.panel.folder(id).workspace.commands.is_empty() =>
            {
                id
            }
            Action::Add => match self.workspace_id() {
                Some(id) => id,
                None => return false,
            },
            _ => return false,
        };
        let Some(config) = self.panel.folder(id).workspace.ssh.clone() else {
            return false;
        };
        if matches!(action, Action::SelectWorkspace(_)) && self.workspace_id() != Some(id) {
            self.select_workspace(id, ctx);
        }
        let previous = self.workspace_id();
        let folder = self.panel.folder_mut(id);
        if folder
            .connection
            .as_ref()
            .is_some_and(|c| c.transport.is_some())
        {
            return false;
        }
        // A selection made during authentication supersedes the initial folder expansion.
        let superseded = folder.pending_ssh.replace((previous, action.clone()));
        let connecting = folder.connection.is_some();
        if let Some((_, Action::RunCommand(_, old))) = superseded
            && !matches!(action, Action::RunCommand(_, command) if *command == old)
        {
            self.panel
                .report_workspace_error(id, format!("Command was not started: {}", old.name));
        }
        if connecting {
            return true;
        }
        let (connection, events) = ssh::Connection::start(config);
        let folder = self.panel.folder_mut(id);
        folder.connection = Some(connection);
        folder.error = None;
        ctx.spawn_stream_local(
            events,
            move |view: &mut Workspace, result, ctx| {
                let Some(folder) = view.panel.find_folder_mut(id) else {
                    return;
                };
                match result {
                    Err(err) => {
                        folder.pending_ssh = None;
                        folder.connection = None;
                        folder.request += 1;
                        folder.sessions.clear();
                        if folder.workspace.commands.is_empty() {
                            folder.collapsed = true;
                        }
                        folder.error = None;
                        view.panel.report_workspace_error(id, format!("{err:#}"));
                    }
                    Ok(transport) => {
                        folder.connection.as_mut().unwrap().transport = Some(transport);
                        let pending = folder.pending_ssh.take();
                        if !folder.collapsed {
                            view.refresh_sessions(id, ctx);
                        }
                        if let Some((previous, action)) = pending {
                            if view.workspace_id() == previous {
                                view.handle_action(&action, ctx);
                            } else if let Action::RunCommand(_, command) = action {
                                view.panel.report_workspace_error(id, format!(
                                    "Command was not started because the active workspace changed: {}",
                                    command.name
                                ));
                            }
                        }
                    }
                }
                ctx.notify();
            },
            |_, _| {},
        );
        true
    }

    pub(super) fn toggle_workspace(
        &mut self,
        id: WorkspaceId,
        ctx: &mut warpui::ViewContext<Self>,
    ) {
        self.panel.cancel();
        let folder = self.panel.folder_mut(id);
        if folder.collapsed {
            self.expand_workspace(id, ctx);
        } else {
            folder.collapsed = true;
        }
    }

    pub(super) fn expand_workspace(
        &mut self,
        id: WorkspaceId,
        ctx: &mut warpui::ViewContext<Self>,
    ) {
        let folder = self.panel.folder_mut(id);
        if folder.collapsed {
            folder.collapsed = false;
            self.refresh_sessions(id, ctx);
        }
    }

    pub(super) fn refresh_sessions(
        &mut self,
        id: WorkspaceId,
        ctx: &mut warpui::ViewContext<Self>,
    ) {
        self.query_sessions(id, false, ctx);
    }

    fn query_sessions(
        &mut self,
        id: WorkspaceId,
        deleting: bool,
        ctx: &mut warpui::ViewContext<Self>,
    ) {
        let remote = match self.panel.transport(id) {
            Ok(remote) => remote,
            Err(err) => {
                if deleting {
                    self.panel.session_error = Some(err.into());
                }
                return;
            }
        };
        let folder = self.panel.folder_mut(id);
        folder.request += 1;
        let request = folder.request;
        let socket = id.socket();
        ctx.spawn(
            async move { tmux::list_sessions(&socket, remote.as_ref()) },
            move |workspace, result, ctx| {
                let deleting = deleting
                    && matches!(workspace.panel.menu, Some(Menu::Workspace(target, _)) if target == id);
                let Some(folder) = workspace.panel.find_folder_mut(id) else {
                    return;
                };
                if folder.request != request {
                    return;
                }
                match result {
                    Ok(sessions) => {
                        folder.error = None;
                        folder.sessions = sessions
                            .into_iter()
                            .map(|(id, name)| (id, name, Default::default()))
                            .collect();
                    }
                    Err(err) => {
                        let message = format!("{err:#}");
                        if deleting || folder.error.as_ref() != Some(&message) {
                            folder.error = Some(message.clone());
                            workspace.panel.report_workspace_error(id, message);
                        }
                        ctx.notify();
                        return;
                    }
                }
                if deleting {
                    if folder.sessions.is_empty() {
                        workspace.finish_workspace_deletion(id, ctx);
                    } else {
                        workspace.panel.session_error = Some("Close all tmux sessions first.".into());
                    }
                }
                ctx.notify();
            },
        );
    }

    fn workspace_in_use(&self, id: WorkspaceId) -> bool {
        (self.workspace_id() == Some(id) && (self.tmux.is_some() || !self.tabs.is_empty()))
            || self.parked.iter().any(|(source, view)| {
                source.workspace == id && (view.tmux.is_some() || !view.tabs.is_empty())
            })
            || self
                .panel
                .folders
                .iter()
                .any(|folder| folder.workspace.id == id && folder.pending_ssh.is_some())
    }

    pub(super) fn delete_workspace(
        &mut self,
        id: WorkspaceId,
        ctx: &mut warpui::ViewContext<Self>,
    ) {
        if !self.persistent {
            return;
        }
        self.panel.session_error = None;
        if self.panel.folder(id).disconnected() {
            self.finish_workspace_deletion(id, ctx);
        } else {
            self.query_sessions(id, true, ctx);
        }
    }

    fn finish_workspace_deletion(&mut self, id: WorkspaceId, ctx: &mut warpui::ViewContext<Self>) {
        let others: Vec<_> = ctx
            .window_ids()
            .filter(|&window| window != ctx.window_id())
            .filter_map(|window| ctx.root_view::<Workspace>(window))
            .collect();
        let offline = self.panel.folder(id).disconnected();
        if self.workspace_in_use(id)
            || others.iter().any(|handle| {
                handle.read(ctx, |view, _| {
                    view.workspace_in_use(id)
                        || (offline
                            && view.panel.folders.iter().any(|other| {
                                other.workspace.id == id && !other.sessions.is_empty()
                            }))
                })
            })
        {
            self.panel.session_error =
                Some("Close all terminals and tmux sessions in this workspace first.".into());
            return;
        }
        if let Err(err) = workspace::remove(ctx, id) {
            self.panel
                .report_workspace_error(id, format!("Cannot delete workspace: {err:#}"));
            return;
        }
        self.remove_workspace(id);
        for handle in others {
            handle.update(ctx, |view, ctx| {
                view.remove_workspace(id);
                ctx.notify();
            });
        }
    }

    fn remove_workspace(&mut self, id: WorkspaceId) {
        self.panel
            .folders
            .retain(|folder| folder.workspace.id != id);
        self.workspaces.remove(&id);
        self.parked.retain(|source, _| source.workspace != id);
        self.deferred_restore
            .take_if(|(workspace, _)| *workspace == id);
        if self.workspace_id() == Some(id) {
            self.source = None;
            self.swap_terminal(&mut crate::TerminalView::default());
            self.reset_terminal_ui();
        } else if matches!(
            self.panel.menu,
            Some(
                Menu::Workspace(target, _)
                    | Menu::WorkspaceAdd(target, _)
                    | Menu::RenameWorkspace(target)
                    | Menu::EditCommand(target, _)
                    | Menu::Command(target, ..)
                    | Menu::NewTmux(target)
                    | Menu::NameTab(Some(target))
                    | Menu::Session(target, ..)
            ) if target == id
        ) {
            self.panel.cancel();
            self.marked.clear();
        }
    }

    fn update_workspace_panels(
        &mut self,
        ctx: &mut warpui::ViewContext<Self>,
        update: impl Fn(&mut Panel),
    ) {
        update(&mut self.panel);
        for window in ctx
            .window_ids()
            .filter(|&w| w != ctx.window_id())
            .collect::<Vec<_>>()
        {
            if let Some(handle) = ctx.root_view::<Workspace>(window) {
                handle.update(ctx, |view, ctx| {
                    if view.persistent {
                        update(&mut view.panel);
                        ctx.notify();
                    }
                });
            }
        }
    }

    pub(super) fn move_workspace(
        &mut self,
        id: WorkspaceId,
        neighbor: WorkspaceId,
        ctx: &mut warpui::ViewContext<Self>,
    ) {
        self.panel.cancel();
        match workspace::move_workspace(ctx, id, neighbor) {
            Ok(order) => self.update_workspace_panels(ctx, |panel| {
                panel.folders.sort_by_key(|folder| {
                    order
                        .iter()
                        .position(|&id| id == folder.workspace.id)
                        .unwrap_or(usize::MAX)
                });
            }),
            Err(err) => self
                .panel
                .report_error(format!("Cannot reorder workspaces: {err}")),
        }
    }

    pub(super) fn move_session(
        &mut self,
        id: WorkspaceId,
        session: u64,
        neighbor: u64,
        ctx: &mut warpui::ViewContext<Self>,
    ) {
        self.panel.cancel();
        let remote = match self.panel.transport(id) {
            Ok(remote) => remote,
            Err(err) => {
                self.panel.report_error(err.into());
                return;
            }
        };
        let socket = id.socket();
        ctx.spawn(
            async move { tmux::move_session(&socket, remote.as_ref(), session, neighbor) },
            move |view, result, ctx| {
                if view.panel.find_folder_mut(id).is_some() {
                    view.refresh_sessions(id, ctx);
                }
                for window in ctx
                    .window_ids()
                    .filter(|&w| w != ctx.window_id())
                    .collect::<Vec<_>>()
                {
                    if let Some(handle) = ctx.root_view::<Workspace>(window) {
                        handle.update(ctx, |view, ctx| {
                            if view.panel.find_folder_mut(id).is_some() {
                                view.refresh_sessions(id, ctx);
                            }
                        });
                    }
                }
                if let Err(err) = result {
                    view.panel
                        .report_error(format!("Cannot reorder tmux sessions: {err:#}"));
                }
                ctx.notify();
            },
        );
    }

    fn session_move_options(
        &self,
        workspace: WorkspaceId,
        session: u64,
    ) -> Vec<(&'static str, Action)> {
        let ids: Vec<_> = self
            .panel
            .folder(workspace)
            .sessions
            .iter()
            .map(|(id, ..)| *id)
            .collect();
        let Some(index) = ids.iter().position(|&id| id == session) else {
            return vec![];
        };
        move_options(
            &ids,
            index,
            ["Move Session Up", "Move Session Down"],
            |neighbor| Action::MoveSession(workspace, session, neighbor),
        )
        .collect()
    }

    pub(super) fn remove_command(
        &mut self,
        workspace: WorkspaceId,
        id: u64,
        ctx: &mut warpui::ViewContext<Self>,
    ) {
        self.panel.cancel();
        match workspace::change_command(ctx, workspace, Some(id), None) {
            Ok(commands) => self.sync_commands(workspace, &commands, ctx),
            Err(error) => self
                .panel
                .report_error(format!("Cannot delete command: {error:#}")),
        }
    }

    fn sync_commands(
        &mut self,
        workspace: WorkspaceId,
        commands: &[SavedCommand],
        ctx: &mut warpui::ViewContext<Self>,
    ) {
        self.update_workspace_panels(ctx, |panel| {
            if let Some(folder) = panel.find_folder_mut(workspace) {
                folder.set_commands(commands);
            }
        });
    }

    pub(super) fn submit_name(&mut self, ctx: &mut warpui::ViewContext<Self>) {
        let name = self.panel.name_input.as_str().trim();
        if let Some(Menu::EditCommand(id, existing)) = self.panel.menu {
            let [script, directory, _] = &self.panel.form_fields;
            let mut command =
                SavedCommand::new(name, script.as_str(), directory.as_str(), self.panel.remote);
            command.embedded = self.panel.embedded;
            match workspace::change_command(ctx, id, existing, Some(command)) {
                Ok(commands) => {
                    self.sync_commands(id, &commands, ctx);
                    self.panel.reveal_workspace(id);
                    self.panel.cancel();
                    self.marked.clear();
                }
                Err(error) => self.panel.session_error = Some(format!("{error:#}")),
            }
            return;
        }
        if let Some(Menu::RenameWorkspace(id)) = self.panel.menu {
            match workspace::rename(ctx, id, name) {
                Ok(name) => {
                    for other in ctx
                        .window_ids()
                        .filter(|w| *w != ctx.window_id())
                        .collect::<Vec<_>>()
                    {
                        if let Some(handle) = ctx.root_view::<Workspace>(other) {
                            handle.update(ctx, |view, ctx| {
                                if let Some(folder) =
                                    view.panel.folders.iter_mut().find(|f| f.workspace.id == id)
                                {
                                    folder.workspace.name.clone_from(&name);
                                    ctx.notify();
                                }
                            });
                        }
                    }
                    self.panel.folder_mut(id).workspace.name = name;
                    self.panel.cancel();
                }
                Err(err) => self.panel.session_error = Some(err.to_string()),
            }
            return;
        }
        if matches!(self.panel.menu, Some(Menu::NewWorkspace)) {
            let ssh = if self.panel.remote {
                let [host, user, port] = &self.panel.form_fields;
                let port = match port.as_str().trim() {
                    "" => None,
                    value => match value.parse() {
                        Ok(port) => Some(port),
                        Err(_) => {
                            self.panel.session_error = Some("Port must be 1–65535.".into());
                            return;
                        }
                    },
                };
                Some(ssh::Config {
                    host: host.as_str().trim().into(),
                    user: user.as_str().trim().into(),
                    port,
                })
            } else {
                None
            };
            match workspace::create(ctx, name, ssh) {
                Ok(item) => {
                    let id = item.id;
                    for other in ctx
                        .window_ids()
                        .filter(|w| *w != ctx.window_id())
                        .collect::<Vec<_>>()
                    {
                        if let Some(handle) = ctx.root_view::<Workspace>(other) {
                            handle.update(ctx, |view, ctx| {
                                if view.persistent {
                                    view.panel.folders.push(Folder::new(item.clone(), true));
                                    ctx.notify();
                                }
                            });
                        }
                    }
                    self.panel.folders.push(Folder::new(item, true));
                    self.panel.cancel();
                    self.handle_action(&Action::SelectWorkspace(id), ctx);
                    self.panel.scroll.scroll_to_position(ScrollTarget {
                        position_id: format!("workspace_{}", id.socket()),
                        mode: ScrollToPositionMode::FullyIntoView,
                    });
                }
                Err(err) => self.panel.session_error = Some(err.to_string()),
            }
            return;
        }
        if let Some(Menu::NameGroup(id)) = self.panel.menu {
            let Some(i) = self.index(id) else {
                self.panel.cancel();
                return;
            };
            if name.is_empty()
                || name.contains(tmux::GROUP_SEPARATOR)
                || name.chars().any(char::is_control)
            {
                self.panel.session_error = Some("Enter a group without ' :: '.".into());
                return;
            }
            let name = name.to_owned();
            let title = self.tabs[i].title().to_owned();
            self.marked.clear();
            self.panel.cancel();
            self.rename_tmux_window(id, Some(&name), &title);
            return;
        }
        if let Some(Menu::NameTab(workspace)) = self.panel.menu {
            if name.is_empty() || name.chars().any(char::is_control) {
                self.panel.session_error = Some("Enter a single-line tab name.".into());
                return;
            }
            let name = name.to_owned();
            self.marked.clear();
            self.panel.cancel();
            if let Some(id) = workspace {
                self.select_workspace(id, ctx);
                self.switch_local();
            }
            self.add_tab(None, Some(&name));
            return;
        }
        let Some(Menu::NewTmux(id)) = self.panel.menu else {
            return;
        };
        if let Err(err) = tmux::validate_name(name) {
            self.panel.session_error = Some(err.to_string());
            return;
        }
        if self.panel.folders.iter().any(|folder| {
            folder.workspace.id == id
                && folder
                    .sessions
                    .iter()
                    .any(|(_, existing, _)| existing == name)
        }) {
            self.panel.session_error = Some("Session already exists.".into());
            return;
        }
        let target = tmux::Target::Create(name.to_owned());
        self.marked.clear();
        self.panel.cancel();
        self.select_workspace(id, ctx);
        self.switch_tmux(target, ctx);
    }

    fn creation_menu(&self, menu: Menu) -> Box<dyn Element> {
        let mut col = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        let label = |text: String| {
            Text::new_inline(text, self.ui, 12.)
                .with_color(self.colors.fg)
                .with_clip(ClipConfig::ellipsis())
                .copyable()
        };
        let item = |mouse: &MouseStateHandle, title: String, action: Action, key: &str| {
            SavePosition::new(button(self.colors, mouse, label(title), action), key)
                .for_single_frame()
                .finish()
        };
        let mouse = &self.panel.menu_items;
        if self.panel.naming() {
            col = col.with_spacing(6.);
            let tmux = matches!(menu, Menu::NewTmux(_));
            let rename = matches!(menu, Menu::RenameWorkspace(_));
            let command = matches!(menu, Menu::EditCommand(..));
            let command_target =
                matches!(menu, Menu::EditCommand(id, _) if self.panel.is_remote(id));
            if matches!(menu, Menu::NewWorkspace) || command_target {
                let mut types = Flex::row().with_spacing(8.);
                for (i, title) in ["Local", "Remote (SSH)"].into_iter().enumerate() {
                    let active = self.panel.remote == (i == 1);
                    types.add_child(item(
                        &mouse[2 + i],
                        format!("{} {title}", if active { "●" } else { "○" }),
                        if command_target {
                            Action::CommandTarget(i == 1)
                        } else {
                            Action::WorkspaceType(i == 1)
                        },
                        if i == 1 {
                            "remote_workspace"
                        } else {
                            "local_workspace"
                        },
                    ));
                }
                col.add_child(types.finish());
            }
            if command && !self.panel.remote && (cfg!(target_os = "linux") || self.panel.embedded) {
                let mut modes = Flex::row().with_spacing(8.);
                for (i, title) in ["Terminal", "Embedded GUI"].into_iter().enumerate() {
                    let active = self.panel.embedded == (i == 1);
                    modes.add_child(item(
                        &mouse[4 + i],
                        format!("{} {title}", if active { "●" } else { "○" }),
                        Action::CommandEmbedded(i == 1),
                        if i == 1 {
                            "command_gui"
                        } else {
                            "command_terminal"
                        },
                    ));
                }
                col.add_child(modes.finish());
            }
            col.add_child(label(
                if matches!(menu, Menu::NewWorkspace) {
                    "Workspace name"
                } else if command {
                    "Command name"
                } else if rename {
                    "New workspace name"
                } else if tmux {
                    "New tmux session name"
                } else if matches!(menu, Menu::NameGroup(_)) {
                    "New group name"
                } else {
                    "New tab name"
                }
                .into(),
            ));
            for i in 0..self.panel.form_field_count() {
                let value = if i == 0 {
                    &self.panel.name_input
                } else {
                    col.add_child(label(
                        if command {
                            ["Shell command (/bin/sh)", "Absolute directory (optional)"][i - 1]
                        } else {
                            [
                                "SSH host or config alias",
                                "User (optional)",
                                "Port (optional)",
                            ][i - 1]
                        }
                        .into(),
                    ));
                    &self.panel.form_fields[i - 1]
                };
                let active = i == self.panel.field;
                let input = value.view(
                    self.ui,
                    13.,
                    self.colors,
                    if active { &self.marked } else { "" },
                    Some((i, active)),
                    true,
                );
                let border = if active {
                    self.colors.accent
                } else {
                    self.colors.overlay(40)
                };
                let field = Container::new(input)
                    .with_horizontal_padding(9.)
                    .with_vertical_padding(7.)
                    .with_background_color(self.colors.bg)
                    .with_border(Border::all(1.).with_border_fill(Fill::Solid(border)))
                    .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)))
                    .finish();
                col.add_child(field);
            }
            if let Some(error) = &self.panel.session_error {
                col.add_child(
                    Text::new(error.clone(), self.ui, 12.)
                        .with_color(ColorU::from_u32(self.colors.ansi[0][1]))
                        .copyable(),
                );
            }
            let submit = if rename {
                "workspace_rename_submit"
            } else if tmux {
                "tmux_create"
            } else {
                "named_tab_create"
            };
            let cancel = if tmux {
                "tmux_cancel"
            } else {
                "named_tab_cancel"
            };
            let actions = self.dialog_actions(
                ("Cancel  Esc", cancel, Action::Dismiss),
                (
                    if command {
                        "Save  ↩"
                    } else if rename {
                        "Rename  ↩"
                    } else {
                        "Create  ↩"
                    },
                    submit,
                    Action::SubmitName,
                ),
                self.colors.accent,
            );
            col.add_child(Container::new(actions).with_padding_top(8.).finish());
            return self.dialog_frame(col.finish());
        } else if let Menu::WorkspaceAdd(id, _) | Menu::Workspace(id, _) = menu {
            let folder = self.panel.folder(id);
            col.add_child(label(folder.workspace.name.clone()));
            col.add_child(self.session_divider());
            if matches!(menu, Menu::WorkspaceAdd(..)) {
                col.add_child(item(
                    &mouse[0],
                    "New Terminal".into(),
                    Action::SourceAction(Source::local(id), Box::new(Action::Add)),
                    "new_terminal",
                ));
                col.add_child(item(
                    &mouse[1],
                    "New Terminal with Name…".into(),
                    Action::Menu(Menu::NameTab(Some(id))),
                    "new_tab_with_name",
                ));
                col.add_child(item(
                    &mouse[2],
                    "New tmux Session…".into(),
                    Action::Menu(Menu::NewTmux(id)),
                    "new_tmux",
                ));
                if self.persistent {
                    col.add_child(item(
                        &mouse[3],
                        "New Command…".into(),
                        Action::Menu(Menu::EditCommand(id, None)),
                        "new_command",
                    ));
                }
            } else {
                let summary = if self.panel.transport(id).is_err() {
                    if folder.connection.is_some() {
                        "SSH · Connecting…".into()
                    } else {
                        "SSH · Disconnected".into()
                    }
                } else if folder.error.is_some() {
                    "tmux unavailable".into()
                } else {
                    format!(
                        "Terminals: {}   ·   tmux: {}",
                        self.local_view(id).0.len(),
                        folder.sessions.len()
                    )
                };
                col.add_child(
                    Text::new_inline(summary, self.ui, 12.)
                        .with_color(self.colors.muted)
                        .copyable(),
                );
                if self.persistent {
                    col.add_child(self.session_divider());
                    col.add_child(item(
                        &mouse[3],
                        "Rename Workspace…".into(),
                        Action::Menu(Menu::RenameWorkspace(id)),
                        "rename_workspace",
                    ));
                    if folder.sessions.is_empty() && !self.workspace_in_use(id) {
                        col.add_child(item(
                            &mouse[4],
                            "Delete Workspace".into(),
                            Action::DeleteWorkspace(id),
                            "delete_workspace",
                        ));
                    }
                    let ids: Vec<_> = self.panel.folders.iter().map(|f| f.workspace.id).collect();
                    if let Some(index) = ids.iter().position(|&item| item == id) {
                        for (i, (label, action)) in move_options(
                            &ids,
                            index,
                            ["Move Workspace Up", "Move Workspace Down"],
                            |neighbor| Action::MoveWorkspace(id, neighbor),
                        )
                        .enumerate()
                        {
                            col.add_child(item(&mouse[5 + i], label.into(), action, label));
                        }
                    }
                }
            }
        } else if let Menu::Command(workspace, command, _) = menu {
            col.add_child(item(
                &mouse[0],
                "Edit Command…".into(),
                Action::Menu(Menu::EditCommand(workspace, Some(command))),
                "edit_command",
            ));
            col.add_child(item(
                &mouse[1],
                "Delete Command".into(),
                Action::RemoveCommand(workspace, command),
                "delete_command",
            ));
        } else if let Menu::NewTab(_) = menu {
            col.add_child(item(&mouse[0], "New Tab".into(), Action::Add, "new_tab"));
            col.add_child(item(
                &mouse[1],
                "New Tab with Name…".into(),
                Action::Menu(Menu::NameTab(None)),
                "new_tab_with_name",
            ));
        }
        if matches!(menu, Menu::Workspace(..))
            && let Some(error) = &self.panel.session_error
        {
            col.add_child(
                SavePosition::new(label(error.clone()), "workspace_menu_error")
                    .for_single_frame()
                    .finish(),
            );
        }
        col.finish()
    }

    fn session_divider(&self) -> Box<dyn Element> {
        Container::new(
            ConstrainedBox::new(
                Rect::new()
                    .with_background(Fill::Solid(self.colors.overlay(38)))
                    .finish(),
            )
            .with_height(1.)
            .finish(),
        )
        .with_vertical_padding(4.)
        .finish()
    }

    pub(super) fn empty_workspace(&self) -> Box<dyn Element> {
        let mut row = Flex::row()
            .with_main_axis_alignment(MainAxisAlignment::Center)
            .with_spacing(12.);
        let actions = match (self.workspace_id(), &self.deferred_restore) {
            (Some(id), _) if self.panel.transport(id).is_err() => {
                let label = if self.panel.folder(id).connection.is_some() {
                    "Connecting via SSH…"
                } else {
                    "Connect via SSH"
                };
                vec![(label, Action::SelectWorkspace(id))]
            }
            (Some(id), _) => vec![
                ("＋ New Terminal", Action::Add),
                ("＋ New tmux Session…", Action::Menu(Menu::NewTmux(id))),
            ],
            (None, Some((id, _))) => vec![("Reconnect via SSH", Action::SelectWorkspace(*id))],
            (None, None) => vec![("＋ New Workspace…", Action::Menu(Menu::NewWorkspace))],
        };
        for (index, (label, action)) in actions.into_iter().enumerate() {
            row.add_child(button(
                self.colors,
                &self.panel.empty_actions[index],
                Text::new_inline(label, self.ui, 14.)
                    .with_color(self.colors.fg)
                    .copyable(),
                action,
            ));
        }
        Container::new(row.finish()).with_padding_top(32.).finish()
    }

    pub(super) fn workspace_title_action(&self, id: WorkspaceId) -> Action {
        let folder = self.panel.folder(id);
        if self.workspace_id() == Some(id)
            && (folder.workspace.ssh.is_none() || folder.connection.is_some())
            && !self.restore_pending(id)
        {
            Action::ToggleWorkspace(id)
        } else {
            Action::SelectWorkspace(id)
        }
    }

    fn folder_header(&self, folder: &Folder, collapsed: bool) -> Box<dyn Element> {
        let colors = self.colors;
        let scale = self.prefs.sidebar_size.factor();
        let id = folder.workspace.id;
        let active = self.workspace_id() == Some(id);
        let action = self.workspace_title_action(id);
        let (title, connected) = if folder.workspace.ssh.is_some() {
            let (state, connected) = match &folder.connection {
                Some(c) if c.transport.is_some() => ("● SSH", true),
                Some(_) => ("SSH…", false),
                None => ("○ SSH", false),
            };
            (format!("{state}  {}", folder.workspace.name), connected)
        } else {
            (folder.workspace.name.clone(), false)
        };
        let text = Text::new_inline(title, self.ui, 13. * scale)
            .with_color(if active { colors.fg } else { colors.muted })
            .with_clip(ClipConfig::ellipsis());
        let text = if connected {
            text.with_single_highlight(
                Highlight::new().with_foreground_color(ColorU::from_u32(colors.ansi[0][2])),
                vec![0],
            )
        } else {
            text
        };
        let title = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(6. * scale)
            .with_child(icon(colors, "folder.svg", 16. * scale))
            .with_child(Expanded::new(1., text.copyable()).finish())
            .finish();
        let title = Hoverable::new(folder.label.clone(), move |state| {
            Container::new(title)
                .with_vertical_padding(6. * scale)
                .with_padding_left(TREE_ICON_INSET * scale)
                .with_background_color(colors.overlay(
                    if state.is_hovered() || (active && collapsed) {
                        20
                    } else {
                        0
                    },
                ))
                .finish()
        })
        .on_click(move |ctx, _, _| ctx.dispatch_typed_action(action.clone()))
        .finish();
        let title = crate::hints::anchor(self, title, crate::hints::Target::Workspace(id));
        let add = Hoverable::new(folder.add.clone(), move |state| {
            Container::new(icon(colors, "plus.svg", 14. * scale))
                .with_uniform_padding(5. * scale)
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)))
                .with_background_color(colors.overlay(if state.is_hovered() { 26 } else { 0 }))
                .finish()
        })
        .on_click(move |ctx, _, pos| {
            ctx.dispatch_typed_action(Action::Menu(Menu::WorkspaceAdd(id, pos)))
        })
        .finish();
        let key = id.socket();
        Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(
                SavePosition::new(
                    padded_button(
                        colors,
                        &folder.toggle,
                        icon(colors, chevron(collapsed), CHEVRON_SIZE * scale),
                        Action::ToggleWorkspace(id),
                        BUTTON_PADDING * scale,
                    ),
                    &format!("toggle_{key}"),
                )
                .for_single_frame()
                .finish(),
            )
            .with_child(
                Expanded::new(
                    1.,
                    SavePosition::new(title, &format!("workspace_{key}"))
                        .for_single_frame()
                        .finish(),
                )
                .finish(),
            )
            .with_child(
                SavePosition::new(add, &format!("add_{key}"))
                    .for_single_frame()
                    .finish(),
            )
            .finish()
    }

    fn matches(&self, t: &crate::Tab) -> bool {
        let query = self.panel.query().to_lowercase();
        query.is_empty()
            || t.title().to_lowercase().contains(&query)
            || t.focused()
                .directory
                .as_ref()
                .is_some_and(|p| p.to_string_lossy().to_lowercase().contains(&query))
    }
    pub fn commit(&mut self, ctx: &mut warpui::ViewContext<Self>) {
        if let Some((Target::End, _)) = self.panel.edit {
            let query = self.panel.query().to_lowercase();
            if let Some(action) = self.panel.folders.iter().find_map(|folder| {
                let id = folder.workspace.id;
                if let Some(tab) = self.local_view(id).0.iter().find(|tab| self.matches(tab)) {
                    return Some(Action::SourceAction(
                        Source::local(id),
                        Box::new(Action::Click(Target::Tab(tab.id))),
                    ));
                }
                for (session, name, _) in &folder.sessions {
                    if name.to_lowercase().contains(&query) {
                        return Some(Action::OpenTmux(id, *session));
                    }
                    if let Some(view) = self.session_view(id, *session)
                        && let Some(tab) = view.tabs.iter().find(|tab| self.matches(tab))
                    {
                        return Some(Action::SourceAction(
                            view.source,
                            Box::new(Action::Click(Target::Tab(tab.id))),
                        ));
                    }
                }
                folder
                    .workspace
                    .name
                    .to_lowercase()
                    .contains(&query)
                    .then_some(Action::SelectWorkspace(id))
            }) {
                self.handle_action(&action, ctx);
            }
            return;
        }
        if let Some((target, text)) = self.panel.edit.take() {
            let text = text.as_str().trim();
            let name = (!text.is_empty()).then(|| text.to_owned());
            if self.tmux.is_some() {
                match target {
                    Target::Tab(id) => {
                        if let Some(i) = self.index(id)
                            && let Some(title) = name
                        {
                            let group = self.group_name(self.tabs[i].group).map(str::to_owned);
                            self.rename_tmux_window(id, group.as_deref(), &title);
                        }
                    }
                    Target::Group(id) => {
                        if let Some(name) = name {
                            self.regroup_tmux(id, Some(&name));
                        }
                    }
                    Target::End => (),
                }
                return;
            }
            match target {
                Target::Tab(id) => {
                    if let Some(i) = self.index(id) {
                        self.tabs[i].name = name;
                    }
                }
                Target::Group(id) => {
                    if let Some(g) = self.group_mut(id) {
                        g.name = name;
                    }
                }
                Target::End => (),
            }
        }
    }
    pub fn panel_action(&mut self, action: &Action) {
        self.panel.cancel();
        match *action {
            Action::Click(Target::Tab(id)) => self.choose_tab(id),
            Action::Click(Target::Group(id)) => {
                if let Some(g) = self.group_mut(id) {
                    g.collapsed = !g.collapsed;
                }
            }
            Action::NewGroup(id) => {
                let Some(i) = self.index(id) else { return };
                if self.tmux.is_some() {
                    self.panel.name_input = Input::default();
                    self.panel.session_error = None;
                    self.panel.menu = Some(Menu::NameGroup(id));
                    return;
                }
                let group = TabGroup::new();
                let target = Target::Group(group.id);
                if let Some(previous) = self.tabs[i].group {
                    let mut t = self.tabs.remove(i);
                    t.group = Some(group.id);
                    let at = self
                        .tabs
                        .iter()
                        .rposition(|t| t.group == Some(previous))
                        .map_or(i, |p| p + 1);
                    self.tabs.insert(at, t);
                } else {
                    self.tabs[i].group = Some(group.id);
                }
                self.groups.push(Group {
                    data: group,
                    mouse: Default::default(),
                    menu_mouse: Default::default(),
                });
                self.prune();
                self.panel.edit = Some((target, Input::default()));
            }
            Action::Ungroup(id) => {
                if self.tmux.is_some() {
                    self.regroup_tmux(id, None);
                    return;
                }
                for t in &mut self.tabs {
                    if t.group == Some(id) {
                        t.group = None;
                    }
                }
                self.prune();
            }
            Action::Menu(menu) => self.panel.menu = Some(menu),
            Action::RightPaste => self.panel.right_paste = !self.panel.right_paste,
            Action::ViewPanes(value) => {
                self.panel.view_panes = value;
                for tab in self
                    .tabs
                    .iter_mut()
                    .chain(self.parked.values_mut().flat_map(|view| &mut view.tabs))
                {
                    tab.pane_list.collapsed = !value;
                }
            }
            Action::Reset(id) => {
                if let Some(i) = self.index(id) {
                    let tab = &mut self.tabs[i];
                    if tab.name.take().is_none() && tab.manual_title().is_some() {
                        self.tmux_command(format!("set-option -w -t @{id} automatic-rename on"));
                    }
                }
            }
            Action::Move(id, target) => self.move_tab(id, target),
            Action::Rename(target) => self.panel.edit = Some((target, Input::default())),
            Action::Search => {
                self.panel.scroll.reset_start();
                self.panel.edit = Some((Target::End, Input::default()));
            }
            _ => (),
        }
    }
    fn settings_button(&self) -> Box<dyn Element> {
        let colors = self.colors;
        let active = matches!(self.panel.menu, Some(Menu::View));
        let font = self.ui;
        let button = Hoverable::new(self.panel.controls[2].clone(), move |state| {
            let button = Container::new(icon(colors, "settings.svg", 16.))
                .with_uniform_padding(4.)
                .with_background_color(colors.overlay(if active {
                    38
                } else if state.is_hovered() {
                    26
                } else {
                    0
                }))
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)))
                .finish();
            if !state.is_hovered() || active {
                return button;
            }
            let tip = Container::new(
                Text::new_inline("View options".to_string(), font, 12.)
                    .with_color(colors.fg)
                    .copyable(),
            )
            .with_uniform_padding(6.)
            .with_background_color(colors.bg)
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)))
            .with_drop_shadow(DropShadow::default())
            .finish();
            Stack::new()
                .with_child(button)
                .with_positioned_overlay_child(
                    tip,
                    OffsetPositioning::offset_from_parent(
                        vec2f(0., 4.),
                        ParentOffsetBounds::WindowByPosition,
                        ParentAnchor::BottomMiddle,
                        ChildAnchor::TopMiddle,
                    ),
                )
                .finish()
        })
        .on_click(|ctx, _, _| ctx.dispatch_typed_action(Action::Menu(Menu::View)))
        .with_cursor(warpui::platform::Cursor::PointingHand)
        .finish();
        SavePosition::new(button, "view_options").finish()
    }
    fn sidebar_footer(&self) -> Box<dyn Element> {
        let gear = button(
            self.colors,
            &self.panel.controls[3],
            icon(self.colors, "gear.svg", 16.),
            Action::Settings,
        );
        let clock = Text::new_inline(
            chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
            self.mono,
            12.,
        )
        .with_color(self.colors.muted)
        .copyable();
        let row = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(18.)
            .with_child(
                SavePosition::new(gear, "preferences")
                    .for_single_frame()
                    .finish(),
            )
            .with_child(
                SavePosition::new(clock, "local_clock")
                    .for_single_frame()
                    .finish(),
            )
            .finish();
        Container::new(row)
            .with_horizontal_padding(10.)
            .with_vertical_padding(7.)
            .finish()
    }
    fn controls(&self) -> Box<dyn Element> {
        let colors = self.colors;
        let m = &self.panel.controls;
        let (searching, title) = if let Some((Target::End, input)) = &self.panel.edit {
            (
                true,
                input.view(self.ui, 12., colors, &self.marked, None, true),
            )
        } else {
            (
                false,
                Text::new_inline("Workspaces", self.ui, 12.)
                    .with_color(colors.muted)
                    .with_clip(ClipConfig::ellipsis())
                    .copyable(),
            )
        };
        let title = Container::new(title)
            .with_uniform_padding(5.)
            .with_background_color(colors.overlay(if searching { 13 } else { 0 }))
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)))
            .finish();
        let mut row = Flex::row()
            .with_spacing(4.)
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(Expanded::new(1., title).finish());
        if self.persistent {
            row.add_child(
                SavePosition::new(
                    button(
                        colors,
                        &m[4],
                        icon(colors, "plus.svg", 16.),
                        Action::Menu(Menu::NewWorkspace),
                    ),
                    "new_workspace",
                )
                .for_single_frame()
                .finish(),
            );
        }
        let row = row
            .with_child(
                SavePosition::new(
                    button(
                        colors,
                        &m[1],
                        icon(colors, "search.svg", 14.),
                        Action::Search,
                    ),
                    "tree_search",
                )
                .for_single_frame()
                .finish(),
            )
            .with_child(self.settings_button())
            .with_child(button(
                colors,
                &m[0],
                icon(colors, "left-panel-close.svg", 16.),
                Action::Toggle,
            ));
        Container::new(row.finish())
            .with_horizontal_padding(8.)
            .with_vertical_padding(4.)
            .finish()
    }
    fn row(
        &self,
        source: crate::Source,
        target: Target,
        mouse: &MouseStateHandle,
        selected: bool,
        title: &str,
        subtitle: Option<String>,
        image: &'static str,
    ) -> Box<dyn Element> {
        let colors = self.colors;
        let foreground = self.source == Some(source);
        let scale = self.prefs.sidebar_size.factor();
        let expanded = self.panel.expanded && matches!(target, Target::Tab(_));
        let tab = match target {
            Target::Tab(id) if foreground => Some(&self.tabs[self.index(id).unwrap()]),
            Target::Tab(id) => self
                .parked
                .get(&source)
                .and_then(|view| view.tabs.iter().find(|t| t.id == id)),
            _ => None,
        };
        let split_count = tab.and_then(Tab::tmux_split_count);
        let details = if let Some(tab) = tab
            && self.panel.hover_details
            && self.panel.menu.is_none()
            && self.hints.is_none()
        {
            let pane = tab.focused();
            let mut col = Flex::column().with_main_axis_size(MainAxisSize::Min);
            for (field, _) in FIELDS {
                if split_count.is_some() && field == Field::Directory {
                    continue;
                }
                if let Some(value) = pane.field(field) {
                    col.add_child(
                        Text::new_inline(value, self.ui, 12.)
                            .with_color(colors.fg)
                            .with_clip(ClipConfig::ellipsis())
                            .copyable(),
                    );
                }
            }
            Some(layout::popup(
                Container::new(col.finish())
                    .with_horizontal_padding(8.)
                    .finish(),
                Fill::Solid(colors.bg),
                Fill::Solid(colors.overlay(38)),
            ))
        } else {
            None
        };
        let editing = foreground && matches!(&self.panel.edit, Some((item, _)) if *item == target);
        let title = match &self.panel.edit {
            Some((_, value)) if editing => {
                value.view(self.ui, 12. * scale, colors, &self.marked, None, true)
            }
            _ => Text::new_inline(title.to_owned(), self.ui, 12. * scale)
                .with_clip(ClipConfig::ellipsis())
                .with_color(colors.fg)
                .copyable(),
        };
        let title = if let (Some(tab), Some(count), false) = (tab, split_count, editing) {
            Flex::row()
                .with_main_axis_size(MainAxisSize::Min)
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_spacing(5. * scale)
                .with_child(Shrinkable::new(1., title).finish())
                .with_child(
                    SavePosition::new(
                        Text::new_inline(format!("({count} panes)"), self.ui, 11. * scale)
                            .with_color(colors.muted)
                            .copyable(),
                        &if foreground {
                            format!("tab_{}_panes_{count}", tab.id)
                        } else {
                            format!("parked_{}_tab_{}_panes_{count}", source.connection, tab.id)
                        },
                    )
                    .for_single_frame()
                    .finish(),
                )
                .finish()
        } else {
            title
        };
        let subtitle = subtitle.map(|s| {
            Text::new_inline(s, self.ui, scale * if expanded { 12. } else { 10. })
                .with_clip(ClipConfig::start())
                .with_color(colors.muted)
                .copyable()
        });
        let content = if !expanded && let Some(detail) = subtitle {
            Flex::row()
                .with_spacing(8.)
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_child(icon(colors, image, 16. * scale))
                .with_child(Expanded::new(1., title).finish())
                .with_child(ConstrainedBox::new(detail).with_max_width(70.).finish())
                .finish()
        } else {
            layout::compact_content(icon(colors, image, 16. * scale), title, subtitle)
        };
        let scoped = move |action| {
            if foreground {
                action
            } else {
                Action::SourceAction(source, Box::new(action))
            }
        };
        let row = Hoverable::new(mouse.clone(), move |state| {
            let bg = if selected {
                Some(26)
            } else if state.is_hovered() {
                Some(13)
            } else {
                None
            };
            let row = layout::pane_row(
                content,
                tree_row_padding(expanded, scale),
                CornerRadius::default(),
                state.is_hovered(),
                selected,
                bg.map(|a| Fill::Solid(colors.overlay(a))),
                Fill::Solid(colors.overlay(38)),
            );
            if state.is_hovered()
                && let Some(details) = details
            {
                Stack::new()
                    .with_child(row)
                    .with_positioned_overlay_child(
                        details,
                        OffsetPositioning::offset_from_parent(
                            vec2f(12., 0.),
                            ParentOffsetBounds::WindowByPosition,
                            ParentAnchor::TopRight,
                            ChildAnchor::TopLeft,
                        ),
                    )
                    .finish()
            } else {
                row
            }
        })
        .on_click(move |ctx, _, _| ctx.dispatch_typed_action(scoped(Action::Click(target))))
        .on_double_click(move |ctx, _, _| ctx.dispatch_typed_action(scoped(Action::Rename(target))))
        .with_defer_events_to_children()
        .on_right_click(move |ctx, _, pos| {
            ctx.dispatch_typed_action(scoped(Action::Menu(Menu::Item(target, pos))))
        })
        .with_propagate_drag()
        .finish();
        let row = crate::hints::anchor(self, row, crate::hints::Target::Row(source, target));
        if !foreground {
            return if let Some(tab) = tab {
                let key = if source.connection == 0 {
                    format!("local_tab_{}", tab.id)
                } else {
                    format!("parked_{}_tab_{}", source.connection, tab.id)
                };
                SavePosition::new(row, &key).for_single_frame().finish()
            } else {
                row
            };
        }
        let row = if let Some(t) = tab {
            let id = t.id;
            let row = if editing {
                row
            } else {
                Draggable::new(t.drag.clone(), row)
                    .with_drop_target_at_pointer()
                    .with_accepted_by_drop_target_fn(|_, _| AcceptedByDropTarget::Yes)
                    .on_drop(move |ctx, _, _, data| {
                        if let Some(dest) = data.and_then(|d| d.as_any().downcast_ref::<Target>()) {
                            ctx.dispatch_typed_action(Action::Move(id, *dest));
                        }
                    })
                    .finish()
            };
            SavePosition::new(row, &format!("tab_{id}"))
                .for_single_frame()
                .finish()
        } else {
            row
        };
        DropTarget::new(row, target).finish()
    }
    fn item_menu(&self, target: Target, session: Option<(WorkspaceId, u64)>) -> Box<dyn Element> {
        let colors = self.colors;
        let mut col = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        let mut options = if let Some((workspace, session)) = session {
            let mut options = Vec::new();
            let view = self.session_view(workspace, session);
            if view.as_ref().is_none_or(|v| self.source != Some(v.source)) {
                options.push(("Open Session", Action::OpenTmux(workspace, session)));
            }
            if let Some(view) = view {
                options.push((
                    if view.tmux.window_list.expanded(&self.panel) {
                        "Collapse Windows"
                    } else {
                        "Expand Windows"
                    },
                    Action::ToggleWindows(view.source),
                ));
            }
            if self.persistent {
                options.extend(self.session_move_options(workspace, session));
            }
            options
        } else {
            vec![("Rename", Action::Rename(target))]
        };
        match (target, session) {
            (Target::Tab(id), None) => options.extend([
                ("Reset title", Action::Reset(id)),
                ("New group", Action::NewGroup(id)),
                ("Close Tab", Action::Close(id)),
            ]),
            (Target::Group(g), None) => options.push(("Ungroup", Action::Ungroup(g))),
            _ => (),
        }
        if let (Target::Tab(id), None) = (target, session)
            && let Some(index) = self.index(id)
        {
            if self.tmux.is_none() {
                let group = self.tabs[index].group;
                let siblings: Vec<_> = self
                    .tabs
                    .iter()
                    .filter(|tab| tab.group == group)
                    .map(|tab| tab.id)
                    .collect();
                if let Some(index) = siblings.iter().position(|&tab| tab == id) {
                    options.extend(move_options(
                        &siblings,
                        index,
                        ["Move Terminal Up", "Move Terminal Down"],
                        |neighbor| Action::SwapTerminals(id, neighbor),
                    ));
                }
            } else if self.persistent
                && self.compact_session(&self.tabs, &self.groups)
                && let Some(workspace) = self.workspace_id()
                && let Some(session) = self.tmux.as_ref().and_then(|tmux| tmux.session)
            {
                options.extend(self.session_move_options(workspace, session));
            }
        }
        for (mouse, (label, action)) in self.panel.menu_items.iter().zip(options) {
            let item = button(
                colors,
                mouse,
                Text::new_inline(label, self.ui, 12.)
                    .with_color(colors.fg)
                    .copyable(),
                action,
            );
            col.add_child(
                SavePosition::new(item, &format!("tab_menu_{label}"))
                    .for_single_frame()
                    .finish(),
            );
        }
        if let Target::Tab(id) = target {
            let current = self.tabs[self.index(id).unwrap()].group;
            for g in self.groups.iter().filter(|g| Some(g.data.id) != current) {
                let label = format!("Move to {}", g.data.name.as_deref().unwrap_or("New Group"));
                col.add_child(button(
                    colors,
                    &g.menu_mouse,
                    Text::new_inline(label, self.ui, 12.)
                        .with_color(colors.fg)
                        .copyable(),
                    Action::Move(id, Target::Group(g.data.id)),
                ));
            }
            if current.is_some() {
                col.add_child(button(
                    colors,
                    &self.panel.remove_mouse,
                    Text::new_inline("Remove from group", self.ui, 12.)
                        .with_color(colors.fg)
                        .copyable(),
                    Action::Move(id, Target::End),
                ));
            }
        }
        col.finish()
    }
    fn option(&self, index: usize, label: &str, checked: bool, action: Action) -> Box<dyn Element> {
        let colors = self.colors;
        let text = if checked {
            format!("✓  {label}")
        } else {
            format!("     {label}")
        };
        let item = button(
            colors,
            &self.panel.menu_items[index],
            Text::new_inline(text, self.ui, 12.)
                .with_color(colors.fg)
                .copyable(),
            action,
        );
        SavePosition::new(item, &format!("option_{index}_{label}"))
            .for_single_frame()
            .finish()
    }

    fn close_dialog(&self, target: Close, count: usize, busy: usize) -> Box<dyn Element> {
        let colors = self.colors;
        let title = match target {
            Close::Pane(_) => "Close pane?",
            Close::Tab(_) if count > 1 => "Close all panes in this tab?",
            Close::Tab(_) => "Close tab?",
            Close::App {
                window: Some(_), ..
            } => "Close window?",
            Close::App { window: None, .. } => "Quit fterm?",
        };
        let detail = match target {
            Close::App { save_failed, .. } => {
                let mut detail = format!(
                    "{count} local pane(s), {busy} with active or unknown jobs. Local terminals will not be restored; tmux sessions stay running."
                );
                if save_failed {
                    detail.push_str("\nWorkspace could not be saved; see stderr.");
                }
                detail
            }
            _ => match (count, busy) {
                (1, _) => "Closing this pane may stop running processes.".to_owned(),
                (_, 0) => format!("This will close all {count} panes in the tab."),
                _ => format!("This closes all {count} panes and may stop running jobs."),
            },
        };
        let actions = self.dialog_actions(
            ("Cancel", "close_cancel", Action::Dismiss),
            ("Close Anyway", "close_anyway", Action::ConfirmClose),
            ColorU::from_u32(colors.ansi[0][1]),
        );
        let mut body = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_spacing(8.);
        body.add_child(
            Text::new_inline(title, self.ui, 17.)
                .with_color(colors.fg)
                .copyable(),
        );
        body.add_child(
            Text::new(detail, self.ui, 13.)
                .soft_wrap(cfg!(target_os = "linux"))
                .with_color(colors.muted)
                .copyable(),
        );
        body.add_child(Container::new(actions).with_padding_top(10.).finish());
        self.dialog_frame(body.finish())
    }

    fn error_dialog(&self) -> Box<dyn Element> {
        let message = self.panel.current_error().expect("pending error");
        let colors = self.colors;
        let detail = Text::new(message.to_owned(), self.ui, 13.)
            .with_color(colors.fg)
            .with_selection_color(colors.selection)
            .copyable();
        let detail = SelectableArea::new(
            self.panel.error_selection.clone(),
            |args, ctx, _| ctx.dispatch_typed_action(Action::SelectErrorText(args.selection)),
            detail,
        )
        .finish();
        let detail = Hoverable::new(self.panel.error_pointer.clone(), move |_| detail)
            .with_cursor(warpui::platform::Cursor::IBeam)
            .with_propagate_drag()
            .finish();
        let detail = SavePosition::new(detail, "error_message")
            .for_single_frame()
            .finish();
        let scroll = ClippedScrollable::vertical(
            self.panel.error_scroll.clone(),
            Container::new(detail).with_padding_right(8.).finish(),
            ScrollbarWidth::Custom(4.),
            Fill::Solid(colors.overlay(40)),
            Fill::Solid(colors.overlay(90)),
            Fill::None,
        )
        .with_overlayed_scrollbar()
        .finish();
        let actions = self.dialog_actions(
            ("Copy", "error_copy", Action::CopyText(message.to_owned())),
            ("OK", "error_ok", Action::Dismiss),
            colors.accent,
        );
        let body = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_spacing(14.)
            .with_child(
                Text::new_inline("Error", self.ui, 17.)
                    .with_color(colors.fg)
                    .copyable(),
            )
            .with_child(
                Shrinkable::new(
                    1.,
                    ConstrainedBox::new(scroll).with_max_height(220.).finish(),
                )
                .finish(),
            )
            .with_child(actions)
            .finish();
        EventHandler::new(self.dialog_frame(body))
            .on_left_mouse_down(|_, _, _| DispatchEventResult::StopPropagation)
            .finish()
    }

    fn dialog_actions(
        &self,
        secondary: (&'static str, &str, Action),
        primary: (&'static str, &str, Action),
        accent: ColorU,
    ) -> Box<dyn Element> {
        let colors = self.colors;
        let ui = self.ui;
        let mut actions = Flex::row()
            .with_main_axis_alignment(MainAxisAlignment::End)
            .with_spacing(8.);
        for (index, (label, key, action)) in [secondary, primary].into_iter().enumerate() {
            let item = Hoverable::new(self.panel.menu_items[index].clone(), move |state| {
                let hovered = state.is_hovered();
                let (background, border) = if index == 1 {
                    (
                        ColorU {
                            a: if hovered { 76 } else { 48 },
                            ..accent
                        },
                        ColorU { a: 168, ..accent },
                    )
                } else {
                    (
                        colors.overlay(if hovered { 30 } else { 16 }),
                        colors.overlay(46),
                    )
                };
                Container::new(
                    Text::new_inline(label, ui, 13.)
                        .with_color(colors.fg)
                        .copyable(),
                )
                .with_horizontal_padding(14.)
                .with_vertical_padding(8.)
                .with_background_color(background)
                .with_border(Border::all(1.).with_border_fill(Fill::Solid(border)))
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)))
                .finish()
            })
            .on_click(move |ctx, _, _| ctx.dispatch_typed_action(action.clone()))
            .finish();
            actions.add_child(SavePosition::new(item, key).for_single_frame().finish());
        }
        actions.finish()
    }

    fn dialog_frame(&self, body: Box<dyn Element>) -> Box<dyn Element> {
        let colors = self.colors;
        ConstrainedBox::new(
            Container::new(body)
                .with_uniform_padding(18.)
                .with_background_color(colors.surface())
                .with_border(Border::all(1.).with_border_fill(Fill::Solid(colors.overlay(50))))
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(12.)))
                .with_drop_shadow(DropShadow::default())
                .finish(),
        )
        .with_width(360.)
        .finish()
    }

    fn view_options(&self) -> Box<dyn Element> {
        let colors = self.colors;
        let p = &self.panel;
        let header = |label: &str| {
            Container::new(
                Text::new_inline(label.to_owned(), self.ui, 12.)
                    .with_color(colors.muted)
                    .copyable(),
            )
            .with_vertical_padding(6.)
            .finish()
        };
        let mut sizes = Flex::row();
        for (i, (size, label)) in [
            (SidebarSize::Small, "Small"),
            (SidebarSize::Default, "Default"),
            (SidebarSize::Large, "Large"),
        ]
        .into_iter()
        .enumerate()
        {
            sizes.add_child(self.option(
                10 + i,
                label,
                self.prefs.sidebar_size == size,
                Action::Apply(Preferences {
                    sidebar_size: size,
                    ..self.prefs.clone()
                }),
            ));
        }
        let mut col = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(header("View as"))
            .with_child(layout::density_control(
                self.option(8, "Panes", p.view_panes, Action::ViewPanes(true)),
                self.option(9, "Tabs", !p.view_panes, Action::ViewPanes(false)),
                Fill::Solid(colors.overlay(20)),
            ))
            .with_child(header("Density"))
            .with_child(layout::density_control(
                self.option(0, "Compact", !p.expanded, Action::Density(false)),
                self.option(1, "Expanded", p.expanded, Action::Density(true)),
                Fill::Solid(colors.overlay(20)),
            ))
            .with_child(header("Sidebar size"))
            .with_child(sizes.finish())
            .with_child(header("Pane title as"));
        for (i, (field, label)) in FIELDS.into_iter().enumerate() {
            col.add_child(self.option(2 + i, label, p.primary == field, Action::Primary(field)));
        }
        if !p.expanded {
            col.add_child(header("Additional metadata"));
            for (i, (field, label)) in FIELDS
                .into_iter()
                .filter(|(f, _)| *f != p.primary)
                .enumerate()
            {
                col.add_child(self.option(
                    5 + i,
                    label,
                    p.secondary == field,
                    Action::Secondary(field),
                ));
            }
        }
        col.add_child(self.option(
            7,
            "Show details on hover",
            p.hover_details,
            Action::HoverDetails,
        ));
        col.finish()
    }

    fn terminal_menu(&self, selected: bool) -> Box<dyn Element> {
        let mut col = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        if selected {
            col.add_child(self.option(
                0,
                "Copy",
                false,
                Action::Key(crate::clipboard_shortcut("c"), None),
            ));
        } else {
            col.add_child(self.option(0, "Select all", false, Action::SelectAll));
        }
        col.add_child(self.option(
            1,
            "Paste",
            false,
            Action::Key(crate::clipboard_shortcut("v"), None),
        ));
        col.add_child(self.option(
            2,
            "Paste on right-click",
            self.panel.right_paste,
            Action::RightPaste,
        ));
        col.add_child(self.option(
            3,
            if cfg!(target_os = "macos") {
                "Split Pane Right    ⌘D"
            } else {
                "Split Pane Right    Ctrl+Shift+D"
            },
            false,
            Action::Split(Direction::Right),
        ));
        col.add_child(self.option(
            4,
            if cfg!(target_os = "macos") {
                "Split Pane Down    ⌘⇧D"
            } else {
                "Split Pane Down    Ctrl+Shift+Alt+D"
            },
            false,
            Action::Split(Direction::Down),
        ));
        col.add_child(self.option(5, "Split Pane Left", false, Action::Split(Direction::Left)));
        col.add_child(self.option(6, "Split Pane Up", false, Action::Split(Direction::Up)));
        if let Some(tab) = self.current()
            && tab.panes.len() > 1
        {
            col.add_child(self.option(
                7,
                if cfg!(target_os = "macos") {
                    "Close Pane    ⌘W"
                } else {
                    "Close Pane    Ctrl+Shift+W"
                },
                false,
                Action::ClosePane(tab.focused),
            ));
        }
        col.finish()
    }

    pub fn with_menu(&self, content: Box<dyn Element>) -> Box<dyn Element> {
        let colors = self.colors;
        // SavePosition records pane bounds only inside a Stack namespace.
        let mut stack = Stack::new().with_child(content);
        if let Some(find) = &self.find {
            let label = |text| {
                Text::new_inline(text, self.ui, 12.)
                    .with_color(colors.fg)
                    .finish()
            };
            let row = Flex::row()
                .with_main_axis_size(MainAxisSize::Min)
                .with_spacing(5.)
                .with_child(label("Find in pane:".to_owned()))
                .with_child(
                    Shrinkable::new(
                        1.,
                        ConstrainedBox::new(find.query.view(
                            self.ui,
                            12.,
                            colors,
                            &self.marked,
                            None,
                            false,
                        ))
                        .with_min_width(70.)
                        .with_max_width(260.)
                        .finish(),
                    )
                    .finish(),
                )
                .with_child(label(format!(
                    "{}   ⇧↩ Previous   ↩ Next   Esc Close",
                    find.status
                )))
                .finish();
            stack = stack.with_positioned_overlay_child(
                SavePosition::new(
                    Container::new(row)
                        .with_background_color(colors.surface())
                        .with_uniform_padding(5.)
                        .finish(),
                    "history_find",
                )
                .for_single_frame()
                .finish(),
                OffsetPositioning::offset_from_parent(
                    vec2f(-12., 1.),
                    ParentOffsetBounds::WindowByPosition,
                    ParentAnchor::TopRight,
                    ChildAnchor::TopRight,
                ),
            );
        }
        let Some(menu) = self
            .panel
            .current_error()
            .map(|_| Menu::Error)
            .or(self.panel.menu)
        else {
            return stack.finish();
        };
        if matches!(menu, Menu::Settings) {
            stack = stack.with_child(
                Rect::new()
                    .with_background(Fill::Solid(ColorU::new(0, 0, 0, 72)))
                    .finish(),
            );
        }
        let at = |pos| {
            OffsetPositioning::offset_from_parent(
                pos,
                ParentOffsetBounds::WindowByPosition,
                ParentAnchor::TopLeft,
                ChildAnchor::TopLeft,
            )
        };
        let (body, position) = match menu {
            Menu::Workspace(_, pos)
            | Menu::WorkspaceAdd(_, pos)
            | Menu::Command(_, _, pos)
            | Menu::NewTab(pos) => (self.creation_menu(menu), at(pos)),
            Menu::NewWorkspace
            | Menu::RenameWorkspace(_)
            | Menu::EditCommand(..)
            | Menu::NewTmux(_)
            | Menu::NameTab(_)
            | Menu::NameGroup(_) => (
                self.creation_menu(menu),
                OffsetPositioning::offset_from_parent(
                    vec2f(0., 0.),
                    ParentOffsetBounds::WindowByPosition,
                    ParentAnchor::Center,
                    ChildAnchor::Center,
                ),
            ),
            Menu::Confirm(..) | Menu::Error => (
                if let Menu::Confirm(target, count, busy) = menu {
                    self.close_dialog(target, count, busy)
                } else {
                    self.error_dialog()
                },
                OffsetPositioning::offset_from_parent(
                    vec2f(0., 0.),
                    ParentOffsetBounds::WindowByPosition,
                    ParentAnchor::Center,
                    ChildAnchor::Center,
                ),
            ),
            Menu::Settings => (
                self.preferences_panel(),
                OffsetPositioning::offset_from_parent(
                    vec2f(0., 0.),
                    ParentOffsetBounds::WindowByPosition,
                    ParentAnchor::Center,
                    ChildAnchor::Center,
                ),
            ),
            Menu::View => (
                self.view_options(),
                OffsetPositioning::offset_from_save_position_element(
                    "view_options",
                    vec2f(0., 4.),
                    PositionedElementOffsetBounds::WindowByPosition,
                    PositionedElementAnchor::BottomLeft,
                    ChildAnchor::TopLeft,
                ),
            ),
            Menu::Item(target, pos) => (self.item_menu(target, None), at(pos)),
            Menu::Pane(source, id, pos) => (
                self.option(
                    0,
                    "Close Pane",
                    false,
                    Action::SourceAction(source, Box::new(Action::ClosePane(id))),
                ),
                at(pos),
            ),
            Menu::Session(workspace, session, pos) => (
                self.item_menu(Target::End, Some((workspace, session))),
                at(pos),
            ),
            Menu::Terminal(pos, selected) => (self.terminal_menu(selected), at(pos)),
        };
        let popup = if self.panel.naming()
            || matches!(menu, Menu::Settings | Menu::Confirm(..) | Menu::Error)
        {
            body
        } else {
            layout::popup(
                Container::new(body).with_horizontal_padding(8.).finish(),
                Fill::Solid(colors.surface()),
                Fill::Solid(colors.overlay(38)),
            )
        };
        stack
            .with_positioned_overlay_child(
                Dismiss::new(
                    SavePosition::new(popup, "popup")
                        .for_single_frame()
                        .finish(),
                )
                .prevent_interaction_with_other_elements()
                .on_dismiss(|ctx, _| ctx.dispatch_typed_action(Action::Dismiss))
                .finish(),
                position,
            )
            .finish()
    }

    fn local_view(&self, id: WorkspaceId) -> (&[Tab], &[Group]) {
        let source = crate::Source::local(id);
        if Some(source) == self.source {
            (&self.tabs, &self.groups)
        } else if let Some(view) = self.parked.get(&source) {
            (&view.tabs, &view.groups)
        } else {
            (&[], &[])
        }
    }

    pub(super) fn session_view(&self, id: WorkspaceId, session: u64) -> Option<SessionView<'_>> {
        if let (Some(source), Some(tmux)) = (self.source, &self.tmux)
            && source.workspace == id
            && tmux.session == Some(session)
        {
            return Some(SessionView {
                source,
                tmux,
                tabs: &self.tabs,
                groups: &self.groups,
            });
        }
        self.parked.iter().find_map(|(&source, view)| {
            let tmux = view.tmux.as_ref()?;
            (source.workspace == id && tmux.session == Some(session)).then_some(SessionView {
                source,
                tmux,
                tabs: &view.tabs,
                groups: &view.groups,
            })
        })
    }

    fn compact_session(&self, tabs: &[Tab], groups: &[Group]) -> bool {
        tabs.len() == 1
            && groups.is_empty()
            && tabs[0].panes.len() == 1
            && tabs[0].manual_title().is_none()
            && self.panel.query().is_empty()
            && !self.panel.expanded
    }

    fn disclosure(&self, list: &crate::Disclosure, action: Action, key: &str) -> Box<dyn Element> {
        let collapsed = !list.expanded(&self.panel);
        let scale = self.prefs.sidebar_size.factor();
        SavePosition::new(
            button_hoverable(
                self.colors,
                &list.mouse,
                icon(self.colors, chevron(collapsed), CHEVRON_SIZE * scale),
                action,
                BUTTON_PADDING * scale,
            )
            // This control has no context menu; don't open the enclosing workspace menu.
            .on_right_click(|_, _, _| {})
            .finish(),
            key,
        )
        .for_single_frame()
        .finish()
    }

    fn tab_list(&self, source: crate::Source, tabs: &[Tab], groups: &[Group]) -> Box<dyn Element> {
        let colors = self.colors;
        let scale = self.prefs.sidebar_size.factor();
        let foreground = self.source == Some(source);
        let mut list = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_spacing(4. * scale)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        let mut last = None;
        for t in tabs.iter().filter(|t| self.matches(t)) {
            if let Some(g) = groups.iter().find(|g| Some(g.data.id) == t.group) {
                let collapsed = g.data.collapsed && self.panel.query().is_empty();
                if last != t.group {
                    let active = foreground
                        && collapsed
                        && self.current().is_some_and(|a| a.group == t.group);
                    let header = self.row(
                        source,
                        Target::Group(g.data.id),
                        &g.mouse,
                        active,
                        g.data.name.as_deref().unwrap_or("New Group"),
                        None,
                        chevron(collapsed),
                    );
                    list.add_child(header);
                    last = t.group;
                }
                if collapsed {
                    continue;
                }
            } else {
                last = None;
            }
            let pane = t.focused();
            let tmux_split = t.tmux_split_count().is_some();
            let show_field = |field| !tmux_split || field != Field::Directory;
            let primary = if tmux_split
                || t.manual_title().is_some()
                || pane.field(self.panel.primary).is_none()
            {
                Field::Command
            } else {
                self.panel.primary
            };
            let mut title = if primary == Field::Command {
                t.title().to_owned()
            } else {
                pane.field(primary).unwrap_or_default()
            };
            if !tmux_split && t.panes.len() > 1 {
                title = format!("{}  ·  {title}", t.panes.len());
            }
            let metadata = if self.panel.expanded {
                FIELDS
                    .iter()
                    .filter(|(f, _)| *f != primary && show_field(*f))
                    .filter_map(|(f, _)| pane.field(*f))
                    .collect::<Vec<_>>()
            } else {
                let field = if self.panel.secondary == primary {
                    Field::Directory
                } else {
                    self.panel.secondary
                };
                if show_field(field) {
                    pane.field(field).into_iter().collect()
                } else {
                    Vec::new()
                }
            };
            let row = self.row(
                source,
                Target::Tab(t.id),
                &t.mouse,
                foreground && t.id == self.active,
                &title,
                (!metadata.is_empty()).then(|| metadata.join(" · ")),
                if source.connection == 0 {
                    "terminal.svg"
                } else {
                    "window.svg"
                },
            );
            let has_panes = t.panes.len() > 1;
            let group_indent = if t.group.is_some() { TREE_INDENT } else { 0. };
            let row = if has_panes {
                Flex::row()
                    .with_cross_axis_alignment(CrossAxisAlignment::Center)
                    .with_child(self.disclosure(
                        &t.pane_list,
                        Action::TogglePanes(source, t.id),
                        &format!(
                            "toggle_panes_{}_{}_{}",
                            source.workspace.socket(),
                            source.connection,
                            t.id
                        ),
                    ))
                    .with_child(Expanded::new(1., row).finish())
                    .finish()
            } else {
                row
            };
            list.add_child(
                Container::new(row)
                    .with_padding_left(
                        scale * (group_indent + if has_panes { 0. } else { DISCLOSURE_WIDTH }),
                    )
                    .finish(),
            );
            if has_panes && t.pane_list.expanded(&self.panel) {
                for (i, id) in t.pane_ids().into_iter().enumerate() {
                    let child = t.pane(id);
                    let active = foreground && t.id == self.active && t.focused == id;
                    let label = Text::new_inline(
                        format!("{}  {}", i + 1, child.title),
                        self.ui,
                        12. * scale,
                    )
                    .with_color(if active { colors.fg } else { colors.muted })
                    .with_clip(ClipConfig::ellipsis())
                    .copyable();
                    let focus = if foreground {
                        Action::Focus(id)
                    } else {
                        Action::SourceAction(source, Box::new(Action::Focus(id)))
                    };
                    let item = button_hoverable(
                        colors,
                        &child.mouse,
                        label,
                        focus,
                        BUTTON_PADDING * scale,
                    )
                    .with_defer_events_to_children()
                    .on_right_click(move |ctx, _, pos| {
                        ctx.dispatch_typed_action(Action::Menu(Menu::Pane(source, id, pos)))
                    })
                    .finish();
                    let item = Container::new(item)
                    .with_background_color(colors.overlay(if active { 26 } else { 0 }))
                    .finish();
                    list.add_child(
                        Container::new(
                            SavePosition::new(
                                item,
                                &if foreground {
                                    format!("pane_item_{id}")
                                } else if source.connection != 0 {
                                    format!("parked_{}_pane_{id}", source.connection)
                                } else {
                                    format!("local_pane_{id}")
                                },
                            )
                            .for_single_frame()
                            .finish(),
                        )
                        .with_padding_left(scale * (group_indent + DISCLOSURE_WIDTH + 24.))
                        .finish(),
                    );
                }
            }
        }
        Container::new(list.finish())
            .with_padding_left(scale * TREE_INDENT * if source.connection == 0 { 1. } else { 2. })
            .finish()
    }

    pub fn sidebar(&self) -> Box<dyn Element> {
        let colors = self.colors;
        let scale = self.prefs.sidebar_size.factor();
        if self.panel.hidden {
            return Flex::column()
                .with_child(button(
                    colors,
                    &self.panel.controls[0],
                    icon(colors, "left-panel-open.svg", 16.),
                    Action::Toggle,
                ))
                .finish();
        }
        let mut tree = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_spacing(6.)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        let query = self.panel.query().to_lowercase();
        for folder in &self.panel.folders {
            let id = folder.workspace.id;
            let collapsed = folder.collapsed && query.is_empty();
            let (tabs, groups) = self.local_view(id);
            let local_matches = !collapsed && tabs.iter().any(|t| self.matches(t));
            let sessions = folder
                .sessions
                .iter()
                .filter_map(|(session, name, mouse)| {
                    if collapsed {
                        return None;
                    }
                    let view = self.session_view(id, *session);
                    (query.is_empty()
                        || name.to_lowercase().contains(&query)
                        || view
                            .as_ref()
                            .is_some_and(|v| v.tabs.iter().any(|t| self.matches(t))))
                    .then_some((session, name, mouse, view))
                })
                .collect::<Vec<_>>();
            if !local_matches
                && sessions.is_empty()
                && !folder.workspace.name.to_lowercase().contains(&query)
            {
                continue;
            }
            let mut list = Flex::column()
                .with_main_axis_size(MainAxisSize::Min)
                .with_spacing(3. * scale)
                .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
                .with_child(self.folder_header(folder, collapsed));
            if !collapsed && query.is_empty() && !folder.workspace.commands.is_empty() {
                let mut commands =
                    Flex::column().with_cross_axis_alignment(CrossAxisAlignment::Stretch);
                commands.add_child(
                    Text::new_inline("Commands", self.ui, 11. * scale)
                        .with_color(colors.muted)
                        .finish(),
                );
                for command in &folder.workspace.commands {
                    let target = if command.embedded {
                        "GUI"
                    } else if command.remote {
                        "SSH"
                    } else {
                        "Local"
                    };
                    let label = Text::new_inline(
                        format!("{target} · {}", command.name),
                        self.ui,
                        12. * scale,
                    )
                    .with_color(colors.fg)
                    .with_clip(ClipConfig::ellipsis())
                    .copyable();
                    let content = layout::compact_content(
                        icon(colors, "terminal.svg", 16. * scale),
                        label,
                        None,
                    );
                    let command = command.clone();
                    let key = command.id;
                    let row = Hoverable::new(folder.command_mouse[&key].clone(), move |state| {
                        layout::pane_row(
                            content,
                            tree_row_padding(false, scale),
                            CornerRadius::default(),
                            state.is_hovered(),
                            false,
                            state.is_hovered().then(|| Fill::Solid(colors.overlay(13))),
                            Fill::Solid(colors.overlay(38)),
                        )
                    })
                    .on_click(move |ctx, _, _| {
                        ctx.dispatch_typed_action(Action::RunCommand(id, command.clone()))
                    })
                    .with_defer_events_to_children()
                    .on_right_click(move |ctx, _, pos| {
                        ctx.dispatch_typed_action(Action::Menu(Menu::Command(id, key, pos)))
                    })
                    .finish();
                    commands.add_child(
                        SavePosition::new(row, &format!("command_{}_{key}", id.socket()))
                            .for_single_frame()
                            .finish(),
                    );
                }
                list.add_child(
                    Container::new(commands.finish())
                        .with_padding_left(TREE_INDENT * scale)
                        .finish(),
                );
            }
            if local_matches {
                list.add_child(self.tab_list(crate::Source::local(id), tabs, groups));
            }
            for (session, name, mouse, view) in sessions {
                let selected = view.as_ref().is_some_and(|v| Some(v.source) == self.source);
                let single = view
                    .as_ref()
                    .is_some_and(|v| self.compact_session(v.tabs, v.groups));
                let row = if let Some(view) = view.as_ref().filter(|_| single) {
                    self.row(
                        view.source,
                        Target::Tab(view.tabs[0].id),
                        mouse,
                        selected,
                        name,
                        None,
                        "tmux.svg",
                    )
                } else {
                    let label = Text::new_inline(name.clone(), self.ui, 12. * scale)
                        .with_color(colors.fg)
                        .with_clip(ClipConfig::ellipsis())
                        .copyable();
                    let content =
                        layout::compact_content(icon(colors, "tmux.svg", 16. * scale), label, None);
                    let session = *session;
                    let row = Hoverable::new(mouse.clone(), move |state| {
                        layout::pane_row(
                            content,
                            tree_row_padding(false, scale),
                            CornerRadius::default(),
                            state.is_hovered(),
                            selected,
                            state.is_hovered().then(|| Fill::Solid(colors.overlay(13))),
                            Fill::Solid(colors.overlay(38)),
                        )
                    })
                    .on_click(move |ctx, _, _| {
                        ctx.dispatch_typed_action(Action::OpenTmux(id, session))
                    })
                    .with_defer_events_to_children()
                    .on_right_click(move |ctx, _, pos| {
                        ctx.dispatch_typed_action(Action::Menu(Menu::Session(id, session, pos)))
                    })
                    .finish();
                    crate::hints::anchor(self, row, crate::hints::Target::TmuxSession(id, session))
                };
                let key = format!("{}_session_{session}", id.socket());
                let mut session_row =
                    Flex::row().with_cross_axis_alignment(CrossAxisAlignment::Center);
                let windows = view.as_ref().filter(|v| !single && !v.tabs.is_empty());
                if let Some(view) = windows {
                    session_row.add_child(self.disclosure(
                        &view.tmux.window_list,
                        Action::ToggleWindows(view.source),
                        &format!("toggle_{key}"),
                    ));
                }
                session_row.add_child(
                    Expanded::new(1., SavePosition::new(row, &key).for_single_frame().finish())
                        .finish(),
                );
                if let Some(view) = &view {
                    let source = view.source;
                    let add_key = if selected {
                        "sidebar_add".to_owned()
                    } else {
                        format!("add_{key}")
                    };
                    session_row.add_child(
                        SavePosition::new(
                            Hoverable::new(view.tmux.add.clone(), move |state| {
                                Container::new(icon(colors, "plus.svg", 14. * scale))
                                    .with_uniform_padding(BUTTON_PADDING * scale)
                                    .with_background_color(colors.overlay(if state.is_hovered() {
                                        26
                                    } else {
                                        0
                                    }))
                                    .finish()
                            })
                            .on_click(move |ctx, _, pos| {
                                ctx.dispatch_typed_action(Action::SourceAction(
                                    source,
                                    Box::new(Action::Menu(Menu::NewTab(pos))),
                                ))
                            })
                            .on_right_click(|_, _, _| {})
                            .finish(),
                            &add_key,
                        )
                        .for_single_frame()
                        .finish(),
                    );
                }
                list.add_child(
                    Container::new(session_row.finish())
                        .with_padding_left(
                            scale
                                * (TREE_INDENT
                                    + if windows.is_some() {
                                        0.
                                    } else {
                                        DISCLOSURE_WIDTH
                                    }),
                        )
                        .finish(),
                );
                if let Some(view) = windows
                    && view.tmux.window_list.expanded(&self.panel)
                {
                    list.add_child(self.tab_list(view.source, view.tabs, view.groups));
                }
            }
            let region = Hoverable::new(folder.region.clone(), move |_| {
                region_frame(colors, list.finish(), 5.).finish()
            })
            .with_defer_events_to_children()
            .on_right_click(move |ctx, _, pos| {
                ctx.dispatch_typed_action(Action::Menu(Menu::Workspace(id, pos)))
            })
            .finish();
            tree.add_child(
                SavePosition::new(region, &format!("workspace_region_{}", id.socket()))
                    .for_single_frame()
                    .finish(),
            );
        }
        let groups = Container::new(DropTarget::new(tree.finish(), TreeRows).finish())
            .with_horizontal_padding(8.)
            .with_padding_bottom(8.)
            .finish();
        let content = layout::panel_content(
            self.panel.scroll.clone(),
            groups,
            Fill::Solid(colors.overlay(38)),
            Fill::Solid(colors.overlay(90)),
            self.controls(),
        );
        let panel = Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(Expanded::new(1., content).finish())
            .with_child(self.sidebar_footer())
            .finish();
        let inner = Container::new(panel).with_background_color(colors.overlay(13));
        layout::resizable_panel(
            self.panel.width.clone(),
            DropTarget::new(inner.finish(), Target::End).finish(),
            DragBarSide::Right,
        )
    }
}
