//! Local adapter for Warp's compact vertical tabs (AGPL-3.0-only).
#[path = "../vendor/warp/app/src/workspace/view/vertical_tabs/layout.rs"]
mod layout;

pub(super) const DEFAULT_WIDTH: f32 = layout::PANEL_WIDTH;
const TREE_INDENT: f32 = 12.;
const BUTTON_PADDING: f32 = 4.;
const CHEVRON_SIZE: f32 = 12.;
const DISCLOSURE_WIDTH: f32 = CHEVRON_SIZE + 2. * BUTTON_PADDING;
const TREE_ICON_INSET: f32 = 2.;

use crate::bell::Bell;
use crate::input::{FormField, Input};
use crate::{
    Action, Group, Launch, Pane, Source, Tab, TabGroup, Target, Workspace, panes::Direction, tmux,
    workspace::Close,
};
use pathfinder_geometry::vector::{Vector2F, vec2f};
use std::any::Any;
use warpui::{
    SingletonEntity, TypedActionView,
    color::ColorU,
    elements::*,
    fonts::FamilyId,
    text_layout::ClipConfig,
    ui_components::{
        button::{Button, ButtonTooltipPosition},
        components::{Coords, UiComponent, UiComponentStyles},
    },
};

use crate::settings::{Colors, Preferences, SidebarSize};
use crate::shortcuts::{AppChord, Binding, ENTER, ESC, SHIFT_ENTER};
use crate::ssh;
use crate::workspace::{self, WorkspaceConfig, WorkspaceId};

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

enum TreeRow<'a> {
    Group(&'a Group, bool, bool),
    Tab(&'a Tab),
    CompactSession(&'a Tab, &'a MouseStateHandle),
}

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
    Advanced(WorkspaceId, Vector2F),
    Session(WorkspaceId, u64, Vector2F),
    NewWorkspace,
    EditWorkspace(WorkspaceId),
    ChangeDirectory(WorkspaceId),
    FileTransfer,
    CheckingDirectory(uuid::Uuid),
    DirectoryError(WorkspaceId),
    NewTmux(WorkspaceId),
    NewTab(Vector2F),
    NameTab(Option<WorkspaceId>),
    NameGroup(u64),
    Confirm(crate::workspace::Close, usize, usize),
    Settings,
    View,
    Item(Target, Vector2F),
    Pane(Source, u64, Vector2F),
    Terminal(Vector2F, bool, u64),
}

enum OptionMark {
    Check(bool),
    Shortcut(Binding),
}

enum SessionQuery {
    Refresh,
    AttachFirst,
    Delete,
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
    fn sidebar_title(&self, field: Field) -> (Field, String) {
        let split = self.tmux_split_count().is_some();
        let primary =
            if split || self.manual_title().is_some() || self.focused().field(field).is_none() {
                Field::Command
            } else {
                field
            };
        let mut title = if primary == Field::Command {
            self.title().to_owned()
        } else {
            self.focused().field(primary).unwrap_or_default()
        };
        if !split && self.panes.len() > 1 {
            title = format!("{}  ·  {title}", self.panes.len());
        }
        (primary, title)
    }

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

struct SidebarSession<'a> {
    id: u64,
    label: Option<&'a str>,
    mouse: &'a MouseStateHandle,
    view: Option<SessionView<'a>>,
}

impl SidebarSession<'_> {
    fn matches_label(&self, query: &str) -> bool {
        self.label
            .is_some_and(|name| name.to_lowercase().contains(query))
    }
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
    managed: Option<u64>,
    checked: bool,
    pending_tabs: Vec<Option<String>>,
    querying: bool,
    request: u64,
    error: Option<String>,
}

impl Folder {
    fn disconnected_error(&mut self) {
        self.pending_ssh = None;
        self.connection = None;
        self.request += 1;
        self.sessions.clear();
        self.managed = None;
        self.checked = false;
        self.pending_tabs.clear();
        self.querying = false;
        self.collapsed = true;
        self.error = None;
    }

    fn disconnected(&self) -> bool {
        self.workspace.ssh.is_some() && self.connection.is_none()
    }

    fn new(workspace: WorkspaceConfig, collapsed: bool) -> Self {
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
            managed: None,
            checked: false,
            pending_tabs: Vec::new(),
            querying: false,
            request: 0,
            error: None,
        }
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

struct Problem {
    message: String,
    retry: Option<Action>,
    plain: Option<Action>,
}

pub struct Panel {
    errors: std::collections::VecDeque<Problem>,
    pub(super) fallback_notice: Option<WorkspaceId>,
    error_scroll: ClippedScrollStateHandle,
    error_pointer: MouseStateHandle,
    error_selection: SelectionHandle,
    pub(super) selected_error_text: Option<String>,
    remote: bool,
    form_inputs: [Input; FormField::ALL.len()],
    pub(super) field: FormField,
    pub(super) picker: Option<crate::picker::Picker>,
    pub(super) terminal_file: Option<crate::links::RemotePath>,
    pub(super) preview: Option<(ssh::Config, ssh::Connection)>,
    pub(super) retry: Option<crate::Launch>,
    pub session_error: Option<String>,
    folders: Vec<Folder>,
    empty_action: MouseStateHandle,
    pub hidden: bool,
    pub menu: Option<Menu>,
    view_panes: bool,
    expanded: bool,
    primary: Field,
    secondary: Field,
    hover_details: bool,
    pub edit: Option<(Target, Input)>,
    rename_buttons: [MouseStateHandle; 2],
    width: ResizableStateHandle,
    scroll: ClippedScrollStateHandle,
    controls: [MouseStateHandle; 5],
    update_notice: MouseStateHandle,
    menu_items: [MouseStateHandle; 13],
    remove_mouse: MouseStateHandle,
}
impl Default for Panel {
    fn default() -> Self {
        Self {
            errors: Default::default(),
            fallback_notice: None,
            error_scroll: Default::default(),
            error_pointer: Default::default(),
            error_selection: Default::default(),
            selected_error_text: None,
            remote: false,
            form_inputs: Default::default(),
            field: FormField::Name,
            picker: None,
            terminal_file: None,
            preview: None,
            retry: None,
            session_error: None,
            folders: Vec::new(),
            empty_action: Default::default(),
            hidden: false,
            menu: None,
            expanded: false,
            view_panes: false,
            primary: Field::Command,
            secondary: Field::Directory,
            hover_details: false,
            edit: None,
            rename_buttons: Default::default(),
            width: resizable_state_handle(layout::PANEL_WIDTH),
            scroll: Default::default(),
            controls: Default::default(),
            update_notice: Default::default(),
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

#[test]
fn ssh_retry_reconnects_without_replaying_the_pending_terminal_request() {
    let mut workspace = WorkspaceConfig::command();
    workspace.ssh = Some(ssh::Config {
        host: "example.invalid".into(),
        user: String::new(),
        port: None,
    });
    let id = workspace.id;
    let mut folder = Folder::new(workspace, false);
    folder.pending_ssh = Some((Some(id), Action::NewTerminal(id, None)));
    let mut panel = Panel::default();
    panel.folders.push(folder);
    panel.ssh_disconnected(id, "Connection failed".into());
    panel.ssh_disconnected(id, "Connection failed".into());
    assert!(panel.folder(id).pending_ssh.is_none());
    assert_eq!(panel.errors.len(), 1);
    let error = &panel.errors[0];
    assert!(matches!(error.retry, Some(Action::SelectWorkspace(target)) if target == id));
    assert!(error.plain.is_none());
}

impl Panel {
    pub(super) fn managed(&self, id: WorkspaceId) -> Option<u64> {
        self.folder(id).managed
    }

    pub(super) fn report_error(&mut self, message: String) {
        if !self.errors.iter().any(|e| e.message == message) {
            self.errors.push_back(Problem {
                message,
                retry: None,
                plain: None,
            });
        }
    }

    pub(super) fn launch_error(
        &mut self,
        id: WorkspaceId,
        message: String,
        retry: Action,
        plain: Option<Action>,
    ) {
        let message = format!("{}\n{message}", self.folder(id).workspace.name);
        if let Some(error) = self.errors.iter_mut().find(|e| e.message == message) {
            error.retry = Some(retry);
            error.plain = plain;
        } else {
            self.errors.push_back(Problem {
                message,
                retry: Some(retry),
                plain,
            });
        }
    }

    pub(super) fn report_workspace_error(&mut self, id: WorkspaceId, message: String) {
        let name = &self.folder(id).workspace.name;
        self.report_error(format!("{name}\n{message}"));
    }

    fn ssh_disconnected(&mut self, id: WorkspaceId, message: String) {
        self.folder_mut(id).disconnected_error();
        self.launch_error(
            id,
            format!("{message}\nRetry reconnects to the workspace."),
            Action::SelectWorkspace(id),
            None,
        );
    }

    pub(super) fn current_error(&self) -> Option<&str> {
        self.errors.front().map(|e| e.message.as_str())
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
        self.form_inputs = Default::default();
        self.session_error = None;
        self.menu = Some(Menu::NewWorkspace);
    }

    pub(super) fn set_remote(&mut self, remote: bool) {
        if !remote {
            self.preview = None;
        }
        self.remote = remote;
        self.select_field(
            if remote && !self.form_input(FormField::Name).as_str().is_empty() {
                FormField::Host
            } else {
                FormField::Name
            },
        );
    }

    pub(super) fn select_field(&mut self, field: FormField) {
        if field != self.field {
            self.form_input_mut(self.field).cancel_drag();
        }

        self.field = field;
        self.session_error = None;
    }

    pub(super) fn field_changed(&mut self) {
        self.session_error = None;
        if matches!(
            self.field,
            FormField::Host | FormField::User | FormField::Port
        ) {
            self.preview = None;
        }
    }

    pub(super) fn form_input(&self, field: FormField) -> &Input {
        &self.form_inputs[field as usize]
    }

    pub(super) fn form_input_mut(&mut self, field: FormField) -> &mut Input {
        &mut self.form_inputs[field as usize]
    }

    pub(super) fn next_field(&mut self, backwards: bool) {
        if let Some(fields) = self.workspace_fields() {
            let index = fields.iter().position(|&i| i == self.field).unwrap();
            let offset = if backwards { fields.len() - 1 } else { 1 };
            self.select_field(fields[(index + offset) % fields.len()]);
        }
    }

    fn workspace_fields(&self) -> Option<&'static [FormField]> {
        match self.menu? {
            Menu::NewWorkspace if self.remote => Some(&FormField::ALL),
            Menu::NewWorkspace | Menu::EditWorkspace(_) => {
                Some(&[FormField::Name, FormField::Directory])
            }
            Menu::ChangeDirectory(_) => Some(&[FormField::Directory]),
            _ => None,
        }
    }

    pub(super) fn edit_workspace(&mut self, menu: Menu, id: WorkspaceId) {
        self.cancel();
        let item = self.config(id);
        let directory = Input::from(item.working_directory.as_deref().unwrap_or_default());
        let mut name = Input::from(item.name.as_str());
        name.navigate("home", true);
        *self.form_input_mut(FormField::Directory) = directory;
        *self.form_input_mut(FormField::Name) = name;
        self.menu = Some(menu);
        self.session_error = None;
        if matches!(menu, Menu::ChangeDirectory(_)) {
            self.field = FormField::Directory;
            self.form_input_mut(FormField::Directory).select_all();
        }
    }

    pub(super) fn config(&self, id: WorkspaceId) -> &WorkspaceConfig {
        &self.folder(id).workspace
    }

    pub(super) fn picker_target(
        &self,
    ) -> anyhow::Result<(Option<ssh::Config>, Option<ssh::Transport>)> {
        match self.menu {
            Some(Menu::EditWorkspace(id) | Menu::ChangeDirectory(id)) => {
                let folder = self.folder(id);
                Ok((
                    folder.workspace.ssh.clone(),
                    folder.connection.as_ref().and_then(|c| c.transport.clone()),
                ))
            }
            Some(Menu::NewWorkspace) if self.remote => {
                let value = |field| self.form_input(field).as_str().trim();
                let config = ssh::Config {
                    host: value(FormField::Host).into(),
                    user: value(FormField::User).into(),
                    port: match value(FormField::Port) {
                        "" => None,
                        value => Some(
                            value
                                .parse()
                                .map_err(|_| anyhow::anyhow!("Port must be 1–65535."))?,
                        ),
                    },
                };
                config.validate()?;
                let transport = self
                    .preview
                    .as_ref()
                    .filter(|(target, _)| *target == config)
                    .and_then(|(_, connection)| connection.transport.clone());
                Ok((Some(config), transport))
            }
            Some(Menu::NewWorkspace) => Ok((None, None)),
            _ => anyhow::bail!("No workspace selected."),
        }
    }

    pub(super) fn drop_directory(&mut self, paths: &[String]) {
        if !matches!(self.picker_target(), Ok((None, _))) {
            self.session_error = Some("Choose a directory on the remote host.".into());
        } else if let [path] = paths
            && std::path::Path::new(path).is_dir()
        {
            self.select_field(FormField::Directory);
            *self.form_input_mut(FormField::Directory) = Input::from(path.as_str());
        } else {
            self.session_error = Some("Drop a single folder.".into());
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
        let folder = self
            .folders
            .iter()
            .find(|f| f.workspace.id == id)
            .ok_or("SSH workspace is no longer available.")?;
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
        if !self
            .picker
            .as_ref()
            .is_some_and(crate::picker::Picker::is_transfer)
        {
            self.picker = None;
        }
        self.terminal_file = None;
        self.preview = None;
        self.retry = None;
        self.field = FormField::Name;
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
                    | Menu::EditWorkspace(_)
                    | Menu::ChangeDirectory(_)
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
    tinted_icon(colors.fg, name, size)
}

pub(super) fn tinted_icon(color: ColorU, name: &'static str, size: f32) -> Box<dyn Element> {
    ConstrainedBox::new(Icon::new(name, color).finish())
        .with_width(size)
        .with_height(size)
        .finish()
}

pub(super) fn region_frame(colors: Colors, body: Box<dyn Element>, inset: f32) -> Container {
    Container::new(body)
        .with_uniform_padding(inset - 1.)
        .with_border(Border::all(1.).with_border_fill(Fill::Solid(colors.overlay(32))))
        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(8.)))
}

pub(super) fn floating_panel(colors: Colors, body: Box<dyn Element>) -> Container {
    Container::new(body)
        .with_background_color(colors.surface())
        .with_border(Border::all(1.).with_border_fill(Fill::Solid(colors.overlay(48))))
        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(14.)))
        .with_drop_shadow(DropShadow::default())
}

pub(super) fn dialog_title(
    colors: Colors,
    ui: FamilyId,
    title: impl Into<String>,
) -> Box<dyn Element> {
    Text::new_inline(title.into(), ui, 17.)
        .with_color(colors.fg)
        .with_clip(ClipConfig::ellipsis())
        .copyable()
}

pub(super) fn dialog_caption(
    colors: Colors,
    ui: FamilyId,
    label: impl Into<String>,
) -> Box<dyn Element> {
    Text::new_inline(label.into(), ui, 11.)
        .with_color(colors.muted)
        .with_clip(ClipConfig::ellipsis())
        .copyable()
}

pub(super) fn input_frame(
    colors: Colors,
    field: Box<dyn Element>,
    active: bool,
) -> Box<dyn Element> {
    Container::new(field)
        .with_horizontal_padding(9.)
        .with_vertical_padding(7.)
        .with_background_color(colors.bg)
        .with_border(Border::all(1.).with_border_fill(Fill::Solid(if active {
            colors.focus_ring
        } else {
            colors.overlay(40)
        })))
        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)))
        .finish()
}

pub(super) fn validation_message(colors: Colors, ui: FamilyId, message: &str) -> Box<dyn Element> {
    Text::new(message.to_owned(), ui, 13.)
        .with_color(colors.error_text)
        .copyable()
}

pub(super) fn tooltip(colors: Colors, ui: FamilyId, label: impl Into<String>) -> Box<dyn Element> {
    ConstrainedBox::new(
        floating_panel(
            colors,
            Text::new(label.into(), ui, 12.)
                .with_color(colors.fg)
                .finish(),
        )
        .with_horizontal_padding(8.)
        .with_vertical_padding(4.)
        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(7.)))
        .finish(),
    )
    .with_max_width(420.)
    .finish()
}

pub(super) fn icon_button(
    colors: Colors,
    ui: FamilyId,
    mouse: &MouseStateHandle,
    image: &'static str,
    hint: impl Into<String>,
    position: ButtonTooltipPosition,
    action: Action,
) -> Box<dyn Element> {
    let hint = hint.into();
    styled_button(
        colors,
        mouse,
        ButtonStyle::Secondary,
        UiComponentStyles::default()
            .set_width(32.)
            .set_height(32.)
            .set_padding(Coords::uniform(7.))
            .set_border_radius(CornerRadius::with_all(Radius::Pixels(6.))),
    )
    .with_icon_label(Icon::new(image, colors.fg))
    .with_tooltip(move || tooltip(colors, ui, hint))
    .with_tooltip_position(position)
    .build()
    .with_hover_in_delay(std::time::Duration::from_millis(350))
    .on_click(move |ctx, _, _| ctx.dispatch_typed_action(action.clone()))
    .finish()
}

#[derive(Clone, Copy)]
pub(super) enum ButtonStyle {
    Primary,
    Secondary,
    Destructive,
    Selected,
    Quiet,
}

impl ButtonStyle {
    fn ink(self, colors: Colors) -> ColorU {
        match self {
            Self::Primary => crate::settings::primary_colors(colors.accent, 0).1,
            Self::Destructive => crate::settings::primary_colors(colors.destructive(), 0).1,
            _ => colors.fg,
        }
    }
}

fn styled_button(
    colors: Colors,
    mouse: &MouseStateHandle,
    style: ButtonStyle,
    geometry: UiComponentStyles,
) -> Button {
    let chrome = |fill, border| {
        UiComponentStyles::default()
            .set_background(Fill::Solid(fill))
            .set_border_color(Fill::Solid(border))
    };
    let neutral = |fill, border| chrome(colors.overlay(fill), colors.overlay(border));
    let tinted = |accent| {
        let style = |emphasis| {
            let (fill, _) = crate::settings::primary_colors(accent, emphasis);
            chrome(fill, fill)
        };
        (style(0), style(12), style(24))
    };
    let (rest, hover, pressed) = match style {
        ButtonStyle::Primary => tinted(colors.accent),
        ButtonStyle::Destructive => tinted(colors.destructive()),
        ButtonStyle::Selected => {
            let selected = |emphasis| chrome(colors.selected_surface(emphasis), colors.focus_ring);
            (selected(0), selected(5), selected(10))
        }
        ButtonStyle::Quiet => (neutral(0, 0), neutral(18, 0), neutral(30, 0)),
        ButtonStyle::Secondary => (neutral(12, 34), neutral(28, 52), neutral(40, 64)),
    };
    Button::new(
        mouse.clone(),
        geometry.set_border_width(1.).merge(rest),
        None,
        None,
        None,
    )
    .with_hovered_styles(hover)
    .with_clicked_styles(pressed)
    .with_disabled_styles(neutral(5, 16))
}

pub(super) fn control_button(
    colors: Colors,
    mouse: &MouseStateHandle,
    child: Box<dyn Element>,
    action: Option<Action>,
    style: ButtonStyle,
    horizontal_padding: f32,
) -> Box<dyn Element> {
    let button = styled_button(
        colors,
        mouse,
        style,
        UiComponentStyles::default()
            .set_padding(
                Coords::uniform(8.)
                    .left(horizontal_padding)
                    .right(horizontal_padding),
            )
            .set_border_radius(CornerRadius::with_all(Radius::Pixels(8.))),
    )
    .with_custom_label(child);
    if let Some(action) = action {
        button
            .build()
            .on_click(move |ctx, _, _| ctx.dispatch_typed_action(action.clone()))
            .finish()
    } else {
        button.disabled().build().finish()
    }
}

pub(super) fn action_button(
    colors: Colors,
    ui: FamilyId,
    mouse: &MouseStateHandle,
    label: impl Into<String>,
    action: Action,
    style: ButtonStyle,
) -> Box<dyn Element> {
    control_button(
        colors,
        mouse,
        Text::new_inline(label.into(), ui, 13.)
            .with_color(style.ink(colors))
            .copyable(),
        Some(action),
        style,
        14.,
    )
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
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)))
            .with_background_color(colors.overlay(if state.is_hovered() { 26 } else { 0 }))
            .finish()
    })
    .on_click(move |ctx, _, _| ctx.dispatch_typed_action(action.clone()))
    .with_cursor(warpui::platform::Cursor::PointingHand)
}

impl Workspace {
    pub(super) fn ssh_connection_lost(&mut self, connection_id: uuid::Uuid, error: String) {
        if self
            .panel
            .preview
            .as_ref()
            .is_some_and(|(_, c)| c.id == connection_id)
        {
            self.panel.preview = None;
            self.panel.session_error = Some(error);
            return;
        }
        let Some(folder) = self
            .panel
            .folders
            .iter()
            .find(|f| f.connection.as_ref().is_some_and(|c| c.id == connection_id))
        else {
            return;
        };
        let id = folder.workspace.id;
        if self.workspace_id() == Some(id) && self.tmux.is_some() {
            if let Some(name) = self.confirmed_tmux_name() {
                self.deferred_restore = Some((id, name.to_owned()));
            }
            self.switch_local();
        }
        if let Some(runtime) = self.workspaces.get_mut(&id) {
            runtime.selected = Source::local(id);
        }
        self.parked
            .retain(|source, _| source.workspace != id || source.connection == 0);
        self.panel.ssh_disconnected(id, error);
    }

    pub(super) fn await_ssh(
        &mut self,
        action: &Action,
        ctx: &mut warpui::ViewContext<Self>,
    ) -> bool {
        let id = match *action {
            Action::SelectWorkspace(id)
            | Action::NewTerminal(id, ..)
            | Action::PlainTerminal(id, ..)
            | Action::RetryRestore(id, ..)
            | Action::ForSource(
                Source {
                    workspace: id,
                    connection: 0,
                },
                _,
            )
            | Action::OpenTmux(id, _)
            | Action::Menu(Menu::NameTab(Some(id)) | Menu::NewTmux(id)) => id,
            Action::ToggleWorkspace(id) if self.panel.folder(id).collapsed => id,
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
        folder.pending_ssh = Some((previous, action.clone()));
        if folder.connection.is_some() {
            return true;
        }
        let (connection, events) = ssh::Connection::start(config);
        let connection_id = connection.id;
        folder.connection = Some(connection);
        folder.error = None;
        ctx.spawn_stream_local(
            events,
            move |view: &mut Workspace, result, ctx| {
                let Some(folder) = view.panel.find_folder_mut(id).filter(|folder| {
                    folder
                        .connection
                        .as_ref()
                        .is_some_and(|c| c.id == connection_id)
                }) else {
                    return;
                };
                match result {
                    Err(err) => {
                        view.ssh_connection_lost(connection_id, format!("{err:#}"));
                    }
                    Ok(transport) => {
                        folder.connection.as_mut().unwrap().transport = Some(transport);
                        let pending = folder.pending_ssh.take();
                        if !folder.collapsed {
                            view.refresh_sessions(id, ctx);
                        }
                        if let Some((previous, action)) = pending
                            && view.workspace_id() == previous
                        {
                            view.handle_action(&action, ctx);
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
        self.query_sessions(id, SessionQuery::Refresh, ctx);
    }

    pub(super) fn attach_first_session(
        &mut self,
        id: WorkspaceId,
        ctx: &mut warpui::ViewContext<Self>,
    ) {
        self.panel.reveal_workspace(id);
        self.select_workspace(id, ctx);
        self.query_sessions(id, SessionQuery::AttachFirst, ctx);
    }

    pub(super) fn new_terminal(
        &mut self,
        id: WorkspaceId,
        name: Option<String>,
        ctx: &mut warpui::ViewContext<Self>,
    ) {
        self.select_workspace(id, ctx);
        if self.prefs.session_persistence == crate::settings::SessionPersistence::Disabled {
            self.switch_local();
            self.add_tab(name.as_deref(), ctx);
            return;
        }
        let target = if self.starting_managed_session() {
            None
        } else if let Some(session) = self.panel.managed(id)
            && self.session_view(id, session).is_some()
        {
            Some(tmux::Target::Attach(session))
        } else {
            let folder = self.panel.folder_mut(id);
            folder.pending_tabs.push(name);
            if !folder.querying {
                self.refresh_sessions(id, ctx);
            }
            return;
        };
        self.launch(
            Launch::Managed {
                target,
                tabs: vec![name],
            },
            ctx,
        );
    }

    fn fallback_to_shell(
        &mut self,
        id: WorkspaceId,
        pending: Vec<Option<String>>,
        ctx: &mut warpui::ViewContext<Self>,
    ) {
        if crate::Store::handle(ctx).update(ctx, |store, _| store.fallback_notices.insert(id)) {
            self.panel.fallback_notice = Some(id);
            ctx.spawn(
                warpui::r#async::Timer::after(std::time::Duration::from_secs(6)),
                move |view, _, ctx| {
                    if view.panel.fallback_notice == Some(id) {
                        view.panel.fallback_notice = None;
                        ctx.notify();
                    }
                },
            );
        }
        self.switch_local();
        self.launch(crate::Launch::PlainTabs(pending), ctx);
    }

    fn query_sessions(
        &mut self,
        id: WorkspaceId,
        query: SessionQuery,
        ctx: &mut warpui::ViewContext<Self>,
    ) {
        let deleting = matches!(query, SessionQuery::Delete);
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
        folder.querying = true;
        let request = folder.request;
        let socket = id.socket();
        ctx.spawn(
            async move { tmux::discover(&socket, remote.as_ref()) },
            move |workspace, result, ctx| {
                let deleting = deleting
                    && matches!(workspace.panel.menu, Some(Menu::Workspace(target, _)) if target == id);
                let Some(folder) = workspace.panel.find_folder_mut(id) else {
                    return;
                };
                if folder.request != request {
                    return;
                }
                folder.querying = false;
                let mut pending = std::mem::take(&mut folder.pending_tabs);
                if workspace.source.map(|s| s.workspace) != Some(id) {
                    pending.clear();
                }
                folder.checked = true;
                match result {
                    Ok(sessions) => {
                        folder.error = None;
                        folder.managed = sessions.managed;
                        let target = pending.first().map(|name| sessions.new_target(name.clone()));
                        folder.sessions = sessions.entries
                            .into_iter()
                            .map(|(id, name)| (id, name, Default::default()))
                            .collect();
                        if let Some(target) = target {
                            workspace.launch(
                                Launch::Managed {
                                    target: Some(target),
                                    tabs: pending,
                                },
                                ctx,
                            );
                            ctx.notify();
                            return;
                        }
                    }
                    Err(err) => {
                        let message = format!("{err:#}");
                        let changed = folder.error.as_ref() != Some(&message);
                        folder.error = Some(message.clone());
                        if err.is::<tmux::MissingTmux>() && !deleting {
                            if !pending.is_empty() {
                                workspace.fallback_to_shell(id, pending, ctx);
                            }
                        } else if let Some(name) = pending.into_iter().next() {
                            workspace.panel.launch_error(id, message, Action::NewTerminal(id, name.clone()), Some(Action::PlainTerminal(id, name)));
                        } else if deleting || changed {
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
                } else if matches!(query, SessionQuery::AttachFirst)
                    && workspace.source == Some(Source::local(id))
                    && workspace.tabs.is_empty()
                    && workspace.panel.menu.is_none()
                    && workspace.panel.edit.is_none()
                {
                    let session = workspace
                        .sidebar_sessions(workspace.panel.folder(id))
                        .next()
                        .map(|session| session.id);
                    if let Some(session) = session {
                        workspace.switch_tmux(tmux::Target::Attach(session), ctx);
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
            || self.panel.folders.iter().any(|folder| {
                folder.workspace.id == id
                    && (folder.pending_ssh.is_some() || !folder.pending_tabs.is_empty())
            })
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
            self.query_sessions(id, SessionQuery::Delete, ctx);
        }
    }

    fn other_windows(ctx: &warpui::ViewContext<Self>) -> Vec<warpui::ViewHandle<Self>> {
        ctx.window_ids()
            .filter(|&window| window != ctx.window_id())
            .filter_map(|window| ctx.root_view::<Self>(window))
            .collect()
    }

    fn finish_workspace_deletion(&mut self, id: WorkspaceId, ctx: &mut warpui::ViewContext<Self>) {
        let others = Self::other_windows(ctx);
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
        for problem in &mut self.panel.errors {
            if matches!(problem.retry, Some(Action::SelectWorkspace(target)) if target == id) {
                problem.retry = None;
            }
        }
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
                    | Menu::Advanced(target, _)
                    | Menu::EditWorkspace(target)
                    | Menu::ChangeDirectory(target)
                    | Menu::NewTmux(target)
                    | Menu::NameTab(Some(target))
                    | Menu::Session(target, ..)
            ) if target == id
        ) {
            self.panel.cancel();
            self.marked.clear();
        }
    }

    fn update_workspace_order(
        &mut self,
        ctx: &mut warpui::ViewContext<Self>,
        update: impl Fn(&mut Panel),
    ) {
        update(&mut self.panel);
        for handle in Self::other_windows(ctx) {
            handle.update(ctx, |view, ctx| {
                if view.persistent {
                    update(&mut view.panel);
                    ctx.notify();
                }
            });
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
            Ok(order) => self.update_workspace_order(ctx, |panel| {
                panel.folders.sort_by_key(|folder| {
                    order
                        .iter()
                        .position(|&id| id == folder.workspace.id)
                        .unwrap_or(usize::MAX)
                });
            }),
            Err(err) => self
                .panel
                .report_error(format!("Cannot reorder workspaces: {err:#}")),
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
                for handle in Self::other_windows(ctx) {
                    handle.update(ctx, |view, ctx| {
                        if view.panel.find_folder_mut(id).is_some() {
                            view.refresh_sessions(id, ctx);
                        }
                    });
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
            .filter(|(id, ..)| Some(*id) != self.panel.managed(workspace))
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

    pub(super) fn submit_name(&mut self, ctx: &mut warpui::ViewContext<Self>) {
        let name = self.panel.form_input(FormField::Name).as_str().trim();
        let directory = self.panel.form_input(FormField::Directory).as_str();
        if let Some(menu @ (Menu::EditWorkspace(id) | Menu::ChangeDirectory(id))) = self.panel.menu
        {
            let name = matches!(menu, Menu::EditWorkspace(_)).then_some(name);
            match workspace::edit(ctx, id, name, directory) {
                Ok(updated) => {
                    for handle in Self::other_windows(ctx) {
                        handle.update(ctx, |view, ctx| {
                            if let Some(folder) = view.panel.find_folder_mut(id) {
                                folder.workspace.clone_from(&updated);
                                ctx.notify();
                            }
                        });
                    }
                    self.panel.folder_mut(id).workspace = updated;
                    self.panel.cancel();
                }
                Err(err) => self.panel.session_error = Some(format!("{err:#}")),
            }
            return;
        }
        if matches!(self.panel.menu, Some(Menu::NewWorkspace)) {
            match self
                .panel
                .picker_target()
                .and_then(|(ssh, _)| workspace::create(ctx, name, ssh, directory))
            {
                Ok(item) => {
                    let id = item.id;
                    for handle in Self::other_windows(ctx) {
                        handle.update(ctx, |view, ctx| {
                            if view.persistent {
                                view.panel.folders.push(Folder::new(item.clone(), true));
                                ctx.notify();
                            }
                        });
                    }
                    let mut folder = Folder::new(item, true);
                    if let Some((config, connection)) = self.panel.preview.take()
                        && folder.workspace.ssh.as_ref() == Some(&config)
                    {
                        folder.connection = Some(connection);
                    }
                    self.panel.folders.push(folder);
                    self.panel.cancel();
                    self.handle_action(&Action::SelectWorkspace(id), ctx);
                    self.panel.scroll.scroll_to_position(ScrollTarget {
                        position_id: format!("workspace_{}", id.socket()),
                        mode: ScrollToPositionMode::FullyIntoView,
                    });
                }
                Err(err) => self.panel.session_error = Some(format!("{err:#}")),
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
                self.new_terminal(id, Some(name), ctx);
            } else {
                self.add_tab(Some(&name), ctx);
            }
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
        if self.panel.picker.is_some() {
            return self.picker_view();
        }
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
        if matches!(menu, Menu::CheckingDirectory(_) | Menu::DirectoryError(_)) {
            col = col.with_spacing(8.);
            if let Menu::DirectoryError(id) = menu {
                col.add_child(dialog_title(
                    self.colors,
                    self.ui,
                    "Cannot open working directory",
                ));
                if let Some(error) = &self.panel.session_error {
                    col.add_child(
                        Text::new(error.clone(), self.ui, 12.)
                            .with_color(self.colors.fg)
                            .copyable(),
                    );
                }
                col.add_child(item(
                    &mouse[2],
                    "Change Working Directory…".into(),
                    Action::Menu(Menu::ChangeDirectory(id)),
                    "edit_invalid_directory",
                ));
                col.add_child(self.dialog_actions(
                    ("Cancel", "directory_cancel", Action::Dismiss),
                    ("Open in Home", "directory_home", Action::OpenInHome),
                    ButtonStyle::Primary,
                ));
            } else {
                col.add_child(dialog_title(
                    self.colors,
                    self.ui,
                    "Checking working directory…",
                ));
                col.add_child(item(
                    &mouse[0],
                    "Cancel".into(),
                    Action::Dismiss,
                    "directory_cancel",
                ));
            }
            return self.dialog_frame(col.finish());
        }
        if self.panel.naming() {
            col = col.with_spacing(8.);
            let tmux = matches!(menu, Menu::NewTmux(_));
            let editing = matches!(menu, Menu::EditWorkspace(_) | Menu::ChangeDirectory(_));
            let title = match menu {
                Menu::NewWorkspace => "New Workspace".into(),
                Menu::EditWorkspace(_) => "Edit Workspace".into(),
                Menu::ChangeDirectory(id) => {
                    format!("Change Working Directory — {}", self.panel.config(id).name)
                }
                Menu::NewTmux(_) => "New tmux Session".into(),
                Menu::NameGroup(_) => "New Group".into(),
                _ => "New Tab".into(),
            };
            col.add_child(dialog_title(self.colors, self.ui, title));
            if matches!(menu, Menu::NewWorkspace) {
                let colors = self.colors;
                let ui = self.ui;
                let mut types = Flex::row().with_spacing(6.);
                for (i, title) in ["Local", "Remote (SSH)"].into_iter().enumerate() {
                    let remote = i == 1;
                    let active = self.panel.remote == remote;
                    let choice = control_button(
                        colors,
                        &mouse[2 + i],
                        Align::new(
                            Text::new_inline(title, ui, 13.)
                                .with_color(colors.fg)
                                .copyable(),
                        )
                        .finish(),
                        Some(Action::WorkspaceType(remote)),
                        if active {
                            ButtonStyle::Selected
                        } else {
                            ButtonStyle::Secondary
                        },
                        10.,
                    );
                    types.add_child(
                        Expanded::new(
                            1.,
                            SavePosition::new(
                                choice,
                                if remote {
                                    "remote_workspace"
                                } else {
                                    "local_workspace"
                                },
                            )
                            .for_single_frame()
                            .finish(),
                        )
                        .finish(),
                    );
                }
                col.add_child(types.finish());
            }
            for &id in self.panel.workspace_fields().unwrap_or(&[FormField::Name]) {
                let caption = match id {
                    FormField::Name => match menu {
                        Menu::NewWorkspace | Menu::EditWorkspace(_) => "Workspace name",
                        Menu::NewTmux(_) => "Session name",
                        Menu::NameGroup(_) => "Group name",
                        _ => "Tab name",
                    },
                    FormField::Host => "SSH host or config alias",
                    FormField::User => "User (optional)",
                    FormField::Port => "Port (optional)",
                    FormField::Directory => "Working directory",
                };
                let value = self.panel.form_input(id);
                let active = id == self.panel.field;
                let input = value.view(
                    self.ui,
                    13.,
                    self.colors,
                    if active { &self.marked } else { "" },
                    Some((id, active)),
                    true,
                );
                let field = value.with_text_cursor(input_frame(self.colors, input, active));
                let field = if id == FormField::Directory {
                    let field = SavePosition::new(field, "workspace_directory_input")
                        .for_single_frame()
                        .finish();
                    let browse = icon_button(
                        self.colors,
                        self.ui,
                        &mouse[8],
                        "folder.svg",
                        "Browse folders",
                        ButtonTooltipPosition::AboveRight,
                        Action::BrowseDirectory,
                    );
                    Flex::row()
                        .with_spacing(8.)
                        .with_cross_axis_alignment(CrossAxisAlignment::Center)
                        .with_child(Expanded::new(1., field).finish())
                        .with_child(
                            SavePosition::new(browse, "browse_directory")
                                .for_single_frame()
                                .finish(),
                        )
                        .finish()
                } else {
                    field
                };
                col.add_child(
                    Flex::column()
                        .with_main_axis_size(MainAxisSize::Min)
                        .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
                        .with_spacing(4.)
                        .with_child(dialog_caption(self.colors, self.ui, caption))
                        .with_child(field)
                        .finish(),
                );
            }
            if let Some(error) = &self.panel.session_error {
                col.add_child(validation_message(self.colors, self.ui, error));
            }
            let submit = if editing {
                "workspace_edit_submit"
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
                ("Cancel", cancel, Action::Dismiss),
                (
                    if editing { "Save  ↩" } else { "Create  ↩" },
                    submit,
                    Action::SubmitName,
                ),
                ButtonStyle::Primary,
            );
            col.add_child(Container::new(actions).with_padding_top(8.).finish());
            return self.dialog_frame(col.finish());
        } else if let Menu::WorkspaceAdd(id, _) | Menu::Workspace(id, _) = menu {
            let folder = self.panel.folder(id);
            col.add_child(label(folder.workspace.name.clone()));
            col.add_child(self.session_divider());
            if let Menu::WorkspaceAdd(_, pos) = menu {
                col.add_child(item(
                    &mouse[0],
                    "New Terminal".into(),
                    Action::NewTerminal(id, None),
                    "new_terminal",
                ));
                col.add_child(item(
                    &mouse[1],
                    "New Terminal with Name…".into(),
                    Action::Menu(Menu::NameTab(Some(id))),
                    "new_tab_with_name",
                ));
                col.add_child(self.session_divider());
                col.add_child(item(
                    &mouse[2],
                    "Advanced  ›".into(),
                    Action::Menu(Menu::Advanced(id, pos)),
                    "advanced_terminal",
                ));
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
                let status = if self.prefs.session_persistence
                    == crate::settings::SessionPersistence::Disabled
                {
                    "Disabled"
                } else if !folder.checked || self.panel.transport(id).is_err() {
                    "Not checked"
                } else if folder.error.is_some() {
                    "Unavailable"
                } else {
                    "Active"
                };
                col.add_child(label(format!("Session persistence: {status}")));
                if self.persistent {
                    col.add_child(self.session_divider());
                    col.add_child(item(
                        &mouse[3],
                        "Edit Workspace…".into(),
                        Action::Menu(Menu::EditWorkspace(id)),
                        "edit_workspace",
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
        } else if let Menu::Advanced(id, pos) = menu {
            col.add_child(item(
                &mouse[0],
                "‹  Back".into(),
                Action::Menu(Menu::WorkspaceAdd(id, pos)),
                "terminal_back",
            ));
            col.add_child(item(
                &mouse[1],
                "New Plain Terminal".into(),
                Action::PlainTerminal(id, None),
                "new_plain",
            ));
            col.add_child(item(
                &mouse[2],
                "New tmux Session…".into(),
                Action::Menu(Menu::NewTmux(id)),
                "new_tmux",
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
        let (image, heading, detail, label, action) =
            match (self.workspace_id(), &self.deferred_restore) {
                (Some(id), _) if self.panel.transport(id).is_err() => {
                    let (heading, detail, label) = if self.panel.folder(id).connection.is_some() {
                        (
                            "Connecting to SSH",
                            "Complete any authentication prompt to continue.",
                            "Connecting…",
                        )
                    } else {
                        (
                            "Connect to your workspace",
                            "Open the SSH connection to use this workspace.",
                            "Connect via SSH",
                        )
                    };
                    (
                        "terminal.svg",
                        heading,
                        detail,
                        label,
                        Action::SelectWorkspace(id),
                    )
                }
                (Some(id), _) => (
                    "terminal.svg",
                    "No terminals open",
                    if self.workspaces[&id].restore_unavailable {
                        "The previous tmux session is no longer running."
                    } else {
                        "Open a terminal to start working in this workspace."
                    },
                    "New Terminal",
                    Action::NewTerminal(id, None),
                ),
                (None, Some((id, _))) => (
                    "terminal.svg",
                    "Resume your workspace",
                    "Reconnect to restore your remote terminals.",
                    "Reconnect via SSH",
                    Action::SelectWorkspace(*id),
                ),
                (None, None) => (
                    "folder.svg",
                    "Create a workspace",
                    "Choose Local for this computer or SSH for a remote host.",
                    "New Workspace…",
                    Action::Menu(Menu::NewWorkspace),
                ),
            };
        let colors = self.colors;
        let content = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(10.)
            .with_child(
                Container::new(tinted_icon(colors.accent, image, 24.))
                    .with_uniform_padding(14.)
                    .with_background_color(colors.active_surface())
                    .with_corner_radius(CornerRadius::with_all(Radius::Pixels(14.)))
                    .finish(),
            )
            .with_child(
                Text::new_inline(heading, self.ui, 24.)
                    .with_color(colors.fg)
                    .with_clip(ClipConfig::ellipsis())
                    .copyable(),
            )
            .with_child(
                SavePosition::new(
                    Text::new(detail, self.ui, 14.)
                        .with_color(colors.muted)
                        .copyable(),
                    "empty_workspace_detail",
                )
                .for_single_frame()
                .finish(),
            )
            .with_child(
                Container::new(
                    SavePosition::new(
                        action_button(
                            colors,
                            self.ui,
                            &self.panel.empty_action,
                            label,
                            action,
                            ButtonStyle::Primary,
                        ),
                        "empty_workspace_action",
                    )
                    .for_single_frame()
                    .finish(),
                )
                .with_padding_top(6.)
                .finish(),
            )
            .finish();
        Align::new(
            Container::new(content)
                .with_horizontal_padding(16.)
                .finish(),
        )
        .finish()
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

    pub(super) fn notification_title(&self, id: WorkspaceId, tab: &Tab) -> String {
        let name = &self.panel.folder(id).workspace.name;
        let title = match &self.tmux {
            Some(tmux) if self.compact_session(&self.tabs, &self.groups) => tmux.name.clone(),
            _ => tab.sidebar_title(self.panel.primary).1,
        };
        format!("{name} — {title}")
    }

    fn folder_header(&self, folder: &Folder, collapsed: bool) -> Box<dyn Element> {
        let colors = self.colors;
        let scale = self.prefs.sidebar_size.factor();
        let id = folder.workspace.id;
        let tabs = self
            .tabs
            .iter()
            .filter(|_| self.workspace_id() == Some(id))
            .chain(
                self.parked
                    .iter()
                    .filter(|(source, _)| source.workspace == id)
                    .flat_map(|(_, view)| &view.tabs),
            );
        let unread = Bell::folded(collapsed, tabs.map(|tab| &tab.bell));
        let active = self.workspace_id() == Some(id);
        let action = self.workspace_title_action(id);
        let name = &folder.workspace.name;
        let directory = self
            .persistent
            .then(|| folder.workspace.working_directory.as_deref().unwrap_or("~"));
        let ssh = folder
            .workspace
            .ssh
            .as_ref()
            .map(|_| match &folder.connection {
                Some(c) if c.transport.is_some() => ("● SSH", true),
                Some(_) => ("SSH…", false),
                None => ("○ SSH", false),
            });
        let mut copy = ssh.map_or_else(|| name.clone(), |(state, _)| format!("{state}  {name}"));
        if let Some(directory) = directory {
            copy = format!("{copy} ({directory})");
        }
        let mut heading = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(5. * scale)
            .with_child(
                Expanded::new(
                    1.,
                    Text::new_inline(name.clone(), self.ui, 13. * scale)
                        .with_color(colors.fg)
                        .with_clip(ClipConfig::ellipsis())
                        .copy_value(copy.clone()),
                )
                .finish(),
            );
        if let Some((state, connected)) = ssh {
            let badge = Text::new_inline(state, self.ui, 10. * scale).with_color(colors.muted);
            let badge = if connected {
                badge.with_single_highlight(
                    Highlight::new().with_foreground_color(ColorU::from_u32(colors.ansi[0][2])),
                    vec![0],
                )
            } else {
                badge
            };
            heading.add_child(
                Container::new(badge.copy_value(copy.clone()))
                    .with_horizontal_padding(5. * scale)
                    .with_vertical_padding(2. * scale)
                    .with_background_color(colors.overlay(15))
                    .with_corner_radius(CornerRadius::with_all(Radius::Pixels(5.)))
                    .finish(),
            );
        }
        let mut identity = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_spacing(2. * scale)
            .with_child(heading.finish());
        if let Some(directory) = directory {
            let caption = match (directory, ssh.is_some()) {
                ("~", false) => "Home directory",
                ("~", true) => "Remote home",
                _ => directory,
            };
            identity.add_child(
                Text::new_inline(caption.to_owned(), self.ui, 11. * scale)
                    .with_color(colors.muted)
                    .with_clip(ClipConfig::start())
                    .copy_value(copy),
            );
        }
        let title = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(6. * scale)
            .with_child(self.tree_icon(
                "folder.svg",
                unread,
                &folder.label,
                &format!("workspace_{}", id.socket()),
            ))
            .with_child(Expanded::new(1., identity.finish()).finish())
            .finish();
        let title = Hoverable::new(folder.label.clone(), move |state| {
            Container::new(title)
                .with_vertical_padding(6. * scale)
                .with_padding_left(TREE_ICON_INSET * scale)
                .with_padding_right(4. * scale)
                .with_background_color(if active && collapsed {
                    colors.active_surface()
                } else {
                    colors.overlay(if state.is_hovered() { 16 } else { 0 })
                })
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)))
                .finish()
        })
        .on_click(move |ctx, _, _| ctx.dispatch_typed_action(action.clone()))
        .with_cursor(warpui::platform::Cursor::PointingHand)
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
        .with_cursor(warpui::platform::Cursor::PointingHand)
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

    // Keep search activation in the same order as the visible tree. A connected
    // managed session contributes only its windows, never its internal name.
    fn sidebar_sessions<'a>(
        &'a self,
        folder: &'a Folder,
    ) -> impl Iterator<Item = SidebarSession<'a>> {
        let id = folder.workspace.id;
        let managed = self.panel.managed(id);
        let sessions = &folder.sessions;
        sessions
            .iter()
            .filter(move |(session, ..)| Some(*session) == managed)
            .chain(
                sessions
                    .iter()
                    .filter(move |(session, ..)| Some(*session) != managed),
            )
            .map(move |(session, name, mouse)| {
                let view = self.session_view(id, *session);
                let label = if Some(*session) == managed {
                    view.is_none().then_some("Connect Persistent Terminals")
                } else {
                    Some(name.as_str())
                };
                SidebarSession {
                    id: *session,
                    label,
                    mouse,
                    view,
                }
            })
    }

    pub fn commit(&mut self, ctx: &mut warpui::ViewContext<Self>) {
        if let Some((Target::End, _)) = self.panel.edit {
            let query = self.panel.query().to_lowercase();
            if let Some(action) = self.panel.folders.iter().find_map(|folder| {
                let id = folder.workspace.id;
                if let Some(tab) = self.local_view(id).0.iter().find(|tab| self.matches(tab)) {
                    return Some(Action::ForSource(
                        Source::local(id),
                        Box::new(Action::Click(Target::Tab(tab.id))),
                    ));
                }
                for session in self.sidebar_sessions(folder) {
                    if session.matches_label(&query) {
                        return Some(Action::OpenTmux(id, session.id));
                    }
                    if let Some(view) = session.view
                        && let Some(tab) = view.tabs.iter().find(|tab| self.matches(tab))
                    {
                        return Some(Action::ForSource(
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
            self.marked.clear();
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
                    *self.panel.form_input_mut(FormField::Name) = Input::default();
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

    fn sidebar_toggle(&self) -> Box<dyn Element> {
        let icon_name = if self.panel.hidden {
            "left-panel-open.svg"
        } else {
            "left-panel-close.svg"
        };
        let control = button(
            self.colors,
            &self.panel.controls[0],
            icon(self.colors, icon_name, 16.),
            Action::Toggle,
        );
        crate::hints::anchor(
            self,
            SavePosition::new(control, "sidebar_toggle")
                .for_single_frame()
                .finish(),
            crate::hints::Target::SidebarToggle,
        )
    }

    fn sidebar_footer(&self, update_available: bool) -> Box<dyn Element> {
        let gear = button(
            self.colors,
            &self.panel.controls[3],
            icon(self.colors, "gear.svg", 16.),
            Action::Settings,
        );
        let clock = Text::new_inline(
            chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
            self.mono,
            11.,
        )
        .with_color(self.colors.muted)
        .copyable();
        let row = Flex::row()
            .with_main_axis_size(MainAxisSize::Max)
            .with_main_axis_alignment(MainAxisAlignment::SpaceBetween)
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
        let mut footer = Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(
                ConstrainedBox::new(
                    Rect::new()
                        .with_background(Fill::Solid(self.colors.overlay(32)))
                        .finish(),
                )
                .with_height(1.)
                .finish(),
            );
        if update_available {
            footer.add_child(
                Container::new(action_button(
                    self.colors,
                    self.ui,
                    &self.panel.update_notice,
                    "Update available",
                    Action::UpdateSettings,
                    ButtonStyle::Secondary,
                ))
                .with_padding_top(7.)
                .finish(),
            );
        }
        footer.add_child(Container::new(row).with_vertical_padding(7.).finish());
        Container::new(footer.finish())
            .with_horizontal_padding(10.)
            .finish()
    }
    fn controls(&self) -> Box<dyn Element> {
        let colors = self.colors;
        let m = &self.panel.controls;
        let search = match &self.panel.edit {
            Some((Target::End, input)) => Some(input),
            _ => None,
        };
        let title = Text::new_inline("Workspaces", self.ui, 14.)
            .with_color(colors.fg)
            .with_clip(ClipConfig::ellipsis())
            .copyable();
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
                        tinted_icon(colors.accent, "plus.svg", 16.),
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
            .with_child(self.sidebar_toggle());
        let mut controls = Flex::column()
            .with_spacing(8.)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(row.finish());
        if let Some(input) = search {
            let field = Flex::row()
                .with_spacing(6.)
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_child(tinted_icon(colors.muted, "search.svg", 14.))
                .with_child(
                    Expanded::new(
                        1.,
                        input.view(self.ui, 13., colors, &self.marked, None, true),
                    )
                    .finish(),
                )
                .finish();
            controls.add_child(
                SavePosition::new(
                    input.with_text_cursor(
                        Container::new(field)
                            .with_horizontal_padding(8.)
                            .with_vertical_padding(6.)
                            .with_background_color(colors.bg)
                            .with_border(
                                Border::all(1.).with_border_fill(Fill::Solid(colors.accent)),
                            )
                            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(7.)))
                            .finish(),
                    ),
                    "workspace_search_input",
                )
                .for_single_frame()
                .finish(),
            );
        }
        Container::new(controls.finish())
            .with_horizontal_padding(12.)
            .with_vertical_padding(8.)
            .finish()
    }
    fn tree_icon(
        &self,
        image: &'static str,
        unread: bool,
        mouse: &MouseStateHandle,
        key: &str,
    ) -> Box<dyn Element> {
        let scale = self.prefs.sidebar_size.factor();
        let icon = icon(self.colors, image, 16. * scale);
        if !unread {
            return icon;
        }
        let colors = self.colors;
        let font = self.ui;
        let dot = Text::new_inline("●", font, 10. * scale)
            .with_color(colors.accent)
            .finish();
        let dot = if mouse.lock().unwrap().is_hovered() {
            let label = Container::new(
                Text::new_inline("Unread terminal bell", font, 12.)
                    .with_color(colors.fg)
                    .finish(),
            )
            .with_background_color(colors.bg)
            .with_uniform_padding(6.)
            .finish();
            Stack::new()
                .with_child(dot)
                .with_positioned_overlay_child(
                    label,
                    OffsetPositioning::offset_from_parent(
                        vec2f(4., -6.),
                        ParentOffsetBounds::WindowByPosition,
                        ParentAnchor::TopRight,
                        ChildAnchor::BottomLeft,
                    ),
                )
                .finish()
        } else {
            dot
        };
        Stack::new()
            .with_child(icon)
            .with_positioned_overlay_child(
                SavePosition::new(dot, &format!("unread_{key}"))
                    .for_single_frame()
                    .finish(),
                OffsetPositioning::offset_from_parent(
                    vec2f(0., 2.),
                    ParentOffsetBounds::WindowByPosition,
                    ParentAnchor::TopRight,
                    ChildAnchor::Center,
                ),
            )
            .finish()
    }

    fn rename_editor(&self, input: &Input, scale: f32) -> Box<dyn Element> {
        let colors = self.colors;
        let ui = self.ui;
        let field = input.with_text_cursor(input_frame(
            colors,
            input.view(ui, 12. * scale, colors, &self.marked, None, true),
            true,
        ));
        let mut row = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(4.)
            .with_child(
                Expanded::new(
                    1.,
                    SavePosition::new(field, "rename_input")
                        .for_single_frame()
                        .finish(),
                )
                .finish(),
            );
        for (mouse, (id, image, hint, style, action)) in self.panel.rename_buttons.iter().zip([
            (
                "rename_cancel",
                "close.svg",
                format!("Cancel rename · {}", ESC.displayed()),
                ButtonStyle::Secondary,
                Action::Dismiss,
            ),
            (
                "rename_save",
                "check.svg",
                format!("Save name · {}", ENTER.displayed()),
                ButtonStyle::Primary,
                Action::ConfirmRename,
            ),
        ]) {
            let button = styled_button(
                colors,
                mouse,
                style,
                UiComponentStyles::default()
                    .set_width(24.)
                    .set_height(24.)
                    .set_padding(Coords::uniform(5.))
                    .set_border_radius(CornerRadius::with_all(Radius::Pixels(6.))),
            )
            .with_icon_label(Icon::new(image, style.ink(colors)))
            .with_tooltip(move || tooltip(colors, ui, hint))
            .with_tooltip_position(ButtonTooltipPosition::BelowRight)
            .build()
            .with_hover_in_delay(std::time::Duration::from_millis(350))
            .on_click(move |ctx, _, _| ctx.dispatch_typed_action(action.clone()))
            .finish();
            row.add_child(SavePosition::new(button, id).for_single_frame().finish());
        }
        row.finish()
    }

    fn row(
        &self,
        source: Source,
        item: TreeRow<'_>,
        selected: bool,
        title: &str,
        subtitle: Option<String>,
    ) -> Box<dyn Element> {
        let colors = self.colors;
        let foreground = self.source == Some(source);
        let scale = self.prefs.sidebar_size.factor();
        let (target, tab, mouse, image, unread) = match item {
            TreeRow::Group(group, collapsed, unread) => (
                Target::Group(group.data.id),
                None,
                &group.mouse,
                chevron(collapsed),
                unread,
            ),
            TreeRow::Tab(tab) => {
                let image = if tab.tmux_title.is_some() {
                    "tmux.svg"
                } else {
                    "terminal.svg"
                };
                (
                    Target::Tab(tab.id),
                    Some(tab),
                    &tab.mouse,
                    image,
                    tab.bell.unread,
                )
            }
            TreeRow::CompactSession(tab, mouse) => (
                Target::Tab(tab.id),
                Some(tab),
                mouse,
                "tmux.svg",
                tab.bell.unread,
            ),
        };
        let edit = match &self.panel.edit {
            Some((item, value)) if foreground && *item == target => Some(value),
            _ => None,
        };
        let editing = edit.is_some();
        let expanded = !editing && self.panel.expanded && tab.is_some();
        let split_count = tab.and_then(Tab::tmux_split_count);
        let details = if let Some(tab) = tab
            && !editing
            && self.panel.hover_details
            && self.panel.menu.is_none()
            && self.hints.is_none()
        {
            let pane = tab.focused();
            let mut col = Flex::column().with_main_axis_size(MainAxisSize::Min);
            let persistence = if source.connection == 0 {
                "Session Persistence: Off (plain shell)"
            } else {
                "Session Persistence: Active (tmux)"
            };
            col.add_child(
                Text::new_inline(persistence, self.ui, 12.)
                    .with_color(colors.fg)
                    .copyable(),
            );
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
        let content = if let Some(input) = edit {
            self.rename_editor(input, scale)
        } else {
            let title = Text::new_inline(title.to_owned(), self.ui, 12. * scale)
                .with_clip(ClipConfig::ellipsis())
                .with_color(colors.fg)
                .copyable();
            let title = if let (Some(tab), Some(count)) = (tab, split_count) {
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
                Text::new_inline(s, self.ui, scale * if expanded { 12. } else { 11. })
                    .with_clip(ClipConfig::start())
                    .with_color(colors.muted)
                    .copyable()
            });
            let image = self.tree_icon(
                image,
                unread,
                mouse,
                &format!("{}_{target:?}", source.connection),
            );
            if !expanded && let Some(detail) = subtitle {
                Flex::row()
                    .with_spacing(8.)
                    .with_cross_axis_alignment(CrossAxisAlignment::Center)
                    .with_child(image)
                    .with_child(Expanded::new(1., title).finish())
                    .with_child(ConstrainedBox::new(detail).with_max_width(70.).finish())
                    .finish()
            } else {
                layout::compact_content(image, title, subtitle)
            }
        };
        let current = self.source;
        let scoped = move |action: Action| action.for_row(source, current);
        let row = Hoverable::new(mouse.clone(), move |state| {
            let bg = if selected {
                Some(Fill::Solid(colors.active_surface()))
            } else if state.is_hovered() {
                Some(Fill::Solid(colors.overlay(15)))
            } else {
                None
            };
            let row = layout::pane_row(
                content,
                tree_row_padding(expanded, scale),
                CornerRadius::default(),
                state.is_hovered(),
                selected,
                bg,
                Fill::Solid(ColorU {
                    a: 128,
                    ..colors.accent
                }),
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
    fn option(
        &self,
        index: usize,
        label: &str,
        mark: Option<OptionMark>,
        action: Action,
    ) -> Box<dyn Element> {
        let colors = self.colors;
        let text = Text::new_inline(label.to_owned(), self.ui, 12.)
            .with_color(colors.fg)
            .with_clip(ClipConfig::ellipsis());
        let row = || {
            Flex::row()
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_spacing(6.)
        };
        let text = match mark {
            Some(OptionMark::Check(checked)) => row()
                .with_child(
                    ConstrainedBox::new(
                        Text::new_inline(if checked { "✓" } else { "" }, self.ui, 12.)
                            .with_color(colors.accent)
                            .finish(),
                    )
                    .with_width(14.)
                    .finish(),
                )
                .with_child(text.copyable())
                .finish(),
            Some(OptionMark::Shortcut(binding)) => {
                let shortcut = binding.displayed();
                row()
                    .with_child(
                        Expanded::new(1., text.copy_value(format!("{label} {shortcut}"))).finish(),
                    )
                    .with_child(
                        Text::new_inline(shortcut, self.mono, 11.)
                            .with_color(colors.muted)
                            .copyable(),
                    )
                    .finish()
            }
            None => text.copyable(),
        };
        let item = button(colors, &self.panel.menu_items[index], text, action);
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
            Close::App {
                save_failed,
                copying,
                ..
            } => {
                let mut detail = match count {
                    0 => "No plain terminals are open.".to_owned(),
                    1 => "One plain terminal will close.".to_owned(),
                    _ => format!("{count} plain terminals will close."),
                };
                if busy > 0 {
                    detail.push_str(&format!(
                        "\nPanes with running or unknown jobs: {busy}. Jobs may stop."
                    ));
                }
                detail.push_str("\ntmux sessions stay running.");
                if save_failed {
                    detail.push_str("\nWorkspace could not be saved; see stderr.");
                }
                if copying {
                    detail.push_str("\nAn SSH file transfer is in progress. Closing may leave a temporary file.");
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
            ButtonStyle::Destructive,
        );
        let mut body = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_spacing(8.);
        body.add_child(dialog_title(colors, self.ui, title));
        body.add_child(
            Text::new(detail, self.ui, 13.)
                .soft_wrap(true)
                .with_color(colors.muted)
                .copyable(),
        );
        body.add_child(Container::new(actions).with_padding_top(10.).finish());
        self.dialog_frame(body.finish())
    }

    fn error_dialog(&self) -> Box<dyn Element> {
        let message = self.panel.current_error().expect("pending error");
        let colors = self.colors;
        let icon = SavePosition::new(tinted_icon(colors.error_text, "alert.svg", 44.), "error_icon")
            .for_single_frame()
            .finish();
        let header = Flex::row()
            .with_child(Container::new(icon).with_padding_left(8.).finish())
            .finish();
        let detail = Text::new(message.to_owned(), self.ui, 13.)
            .soft_wrap(true)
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
            Container::new(detail).with_horizontal_padding(8.).finish(),
            ScrollbarWidth::Custom(4.),
            Fill::Solid(colors.overlay(40)),
            Fill::Solid(colors.overlay(90)),
            Fill::None,
        )
        .with_overlayed_scrollbar()
        .finish();
        let copy = ("Copy", "error_copy", Action::CopyText(message.to_owned()));
        let actions = if let Some(problem) = self.panel.errors.front()
            && let Some(retry) = &problem.retry
        {
            let right = self.dialog_actions(
                problem
                    .plain
                    .as_ref()
                    .map_or(("Cancel", "cancel_retry", Action::Dismiss), |plain| {
                        ("Open Plain Terminal", "open_plain", plain.clone())
                    }),
                ("Retry", "retry_terminal", retry.clone()),
                ButtonStyle::Primary,
            );
            Flex::row()
                .with_spacing(8.)
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_child(self.dialog_action(2, copy, ButtonStyle::Secondary))
                .with_child(Expanded::new(1., right).finish())
                .finish()
        } else {
            self.dialog_actions(
                copy,
                ("OK", "error_ok", Action::Dismiss),
                ButtonStyle::Primary,
            )
        };
        let body = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_spacing(16.)
            .with_child(header)
            .with_child(
                Shrinkable::new(
                    1.,
                    ConstrainedBox::new(scroll).with_max_height(220.).finish(),
                )
                .finish(),
            )
            .with_child(actions);
        self.dialog_frame(body.finish())
    }

    fn dialog_action(
        &self,
        index: usize,
        (label, key, action): (&str, &str, Action),
        style: ButtonStyle,
    ) -> Box<dyn Element> {
        let item = action_button(
            self.colors,
            self.ui,
            &self.panel.menu_items[index],
            label,
            action,
            style,
        );
        SavePosition::new(item, key).for_single_frame().finish()
    }

    fn dialog_actions(
        &self,
        secondary: (&'static str, &str, Action),
        primary: (&'static str, &str, Action),
        style: ButtonStyle,
    ) -> Box<dyn Element> {
        Flex::row()
            .with_main_axis_size(MainAxisSize::Max)
            .with_main_axis_alignment(MainAxisAlignment::End)
            .with_spacing(8.)
            .with_child(self.dialog_action(0, secondary, ButtonStyle::Secondary))
            .with_child(self.dialog_action(1, primary, style))
            .finish()
    }

    fn dialog_frame(&self, body: Box<dyn Element>) -> Box<dyn Element> {
        let colors = self.colors;
        ConstrainedBox::new(
            floating_panel(colors, body)
                .with_uniform_padding(18.)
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
        let check = |index, label, checked, action| {
            self.option(index, label, Some(OptionMark::Check(checked)), action)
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
            sizes.add_child(check(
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
                check(8, "Panes", p.view_panes, Action::ViewPanes(true)),
                check(9, "Tabs", !p.view_panes, Action::ViewPanes(false)),
                Fill::Solid(colors.overlay(20)),
            ))
            .with_child(header("Density"))
            .with_child(layout::density_control(
                check(0, "Compact", !p.expanded, Action::Density(false)),
                check(1, "Expanded", p.expanded, Action::Density(true)),
                Fill::Solid(colors.overlay(20)),
            ))
            .with_child(header("Sidebar size"))
            .with_child(sizes.finish())
            .with_child(header("Pane title as"));
        for (i, (field, label)) in FIELDS.into_iter().enumerate() {
            col.add_child(check(
                2 + i,
                label,
                p.primary == field,
                Action::Primary(field),
            ));
        }
        if !p.expanded {
            col.add_child(header("Additional metadata"));
            for (i, (field, label)) in FIELDS
                .into_iter()
                .filter(|(f, _)| *f != p.primary)
                .enumerate()
            {
                col.add_child(check(
                    5 + i,
                    label,
                    p.secondary == field,
                    Action::Secondary(field),
                ));
            }
        }
        col.add_child(check(
            7,
            "Show details on hover",
            p.hover_details,
            Action::HoverDetails,
        ));
        col.finish()
    }

    fn transfer_items(
        &self,
        workspace: WorkspaceId,
        suggested_path: Option<&crate::links::RemotePath>,
        upload_pane: Option<u64>,
    ) -> [Box<dyn Element>; 2] {
        use crate::sftp::Direction;

        [
            (8, "Upload File…", "upload_file", Direction::Upload, None),
            (
                9,
                "Download File…",
                "download_file",
                Direction::Download,
                suggested_path.cloned(),
            ),
        ]
        .map(|(index, title, id, direction, path)| {
            SavePosition::new(
                self.option(
                    index,
                    title,
                    None,
                    Action::TransferFile {
                        workspace,
                        direction,
                        preset: path,
                        upload_pane: if direction == Direction::Upload {
                            upload_pane
                        } else {
                            None
                        },
                    },
                ),
                id,
            )
            .for_single_frame()
            .finish()
        })
    }

    fn terminal_menu(&self, selected: bool, pane: u64) -> Box<dyn Element> {
        let ssh_workspace = self
            .workspace_id()
            .filter(|&workspace| matches!(self.panel.transport(workspace), Ok(Some(_))));
        let path = self.panel.terminal_file.as_ref();
        let mut col = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        if selected {
            col.add_child(self.option(
                0,
                "Copy",
                None,
                Action::Key(AppChord::Primary.keystroke("c"), None),
            ));
        } else {
            col.add_child(self.option(0, "Select all", None, Action::SelectAll));
        }
        col.add_child(self.option(
            1,
            "Paste",
            None,
            Action::Key(AppChord::Primary.keystroke("v"), None),
        ));
        if let (Some(workspace), Some(file)) =
            (ssh_workspace, path.filter(|path| path.confirmed_file))
        {
            col.add_child(self.option(
                10,
                "Download This File…",
                None,
                Action::TransferFile {
                    workspace,
                    direction: crate::sftp::Direction::Download,
                    preset: Some(file.clone()),
                    upload_pane: None,
                },
            ));
            col.add_child(self.option(
                11,
                "Copy Remote Path",
                None,
                Action::CopyRemotePath(file.path.clone()),
            ));
        }
        col.add_child(self.session_divider());
        col.add_child(self.option(
            3,
            "Split Pane Right",
            Some(OptionMark::Shortcut(Binding::Platform(
                "⌘D",
                "Ctrl+Shift+D",
            ))),
            Action::Split(Direction::Right),
        ));
        col.add_child(self.option(
            4,
            "Split Pane Down",
            Some(OptionMark::Shortcut(Binding::Platform(
                "⌘⇧D",
                "Ctrl+Shift+Alt+D",
            ))),
            Action::Split(Direction::Down),
        ));
        col.add_child(self.option(5, "Split Pane Left", None, Action::Split(Direction::Left)));
        col.add_child(self.option(6, "Split Pane Up", None, Action::Split(Direction::Up)));
        if let Some(tab) = self.current()
            && tab.panes.len() > 1
        {
            col.add_child(self.option(
                7,
                "Close Pane",
                Some(OptionMark::Shortcut(Binding::Platform(
                    "⌘W",
                    "Ctrl+Shift+W",
                ))),
                Action::ClosePane(tab.focused),
            ));
        }
        if let Some(workspace) = ssh_workspace {
            col.add_child(self.session_divider());
            let suggested_path = path.filter(|path| !path.confirmed_file);
            let upload_pane = self.tmux.is_some().then_some(pane);
            for item in self.transfer_items(workspace, suggested_path, upload_pane) {
                col.add_child(item);
            }
        }
        col.finish()
    }

    fn find_bar(&self, find: &crate::terminal::Find) -> Box<dyn Element> {
        let colors = self.colors;
        let field = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(7.)
            .with_child(tinted_icon(colors.muted, "search.svg", 14.))
            .with_child(
                Expanded::new(
                    1.,
                    find.query
                        .view(self.ui, 13., colors, &self.marked, None, true),
                )
                .finish(),
            )
            .finish();
        let field = find
            .query
            .with_text_cursor(input_frame(colors, field, true));
        let mut row = Flex::row()
            .with_main_axis_size(MainAxisSize::Max)
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(6.)
            .with_child(Expanded::new(1., field).finish());
        if !find.status.is_empty() {
            row.add_child(
                Shrinkable::new(
                    1.,
                    Container::new(dialog_caption(colors, self.ui, find.status.clone()))
                        .with_horizontal_padding(7.)
                        .with_vertical_padding(4.)
                        .with_background_color(colors.overlay(16))
                        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(5.)))
                        .finish(),
                )
                .finish(),
            );
        }
        for (mouse, (id, icon, hint, action)) in find.buttons.iter().zip([
            (
                "find_previous",
                "chevron-up.svg",
                format!(
                    "Previous match · {} / {}",
                    SHIFT_ENTER.displayed(),
                    Binding::App(AppChord::Alternate, "g").displayed()
                ),
                Action::FindMatch { forward: false },
            ),
            (
                "find_next",
                "chevron-down.svg",
                format!(
                    "Next match · {} / {}",
                    ENTER.displayed(),
                    Binding::App(AppChord::Primary, "g").displayed()
                ),
                Action::FindMatch { forward: true },
            ),
            (
                "find_close",
                "close.svg",
                format!("Close search · {}", ESC.displayed()),
                Action::CloseFind,
            ),
        ]) {
            row.add_child(
                SavePosition::new(
                    icon_button(
                        colors,
                        self.ui,
                        mouse,
                        icon,
                        hint,
                        ButtonTooltipPosition::BelowRight,
                        action,
                    ),
                    id,
                )
                .for_single_frame()
                .finish(),
            );
        }
        ConstrainedBox::new(
            floating_panel(colors, row.finish())
                .with_uniform_padding(8.)
                .finish(),
        )
        .with_width(390.)
        .finish()
    }

    pub fn with_menu(
        &self,
        content: Box<dyn Element>,
        update: &crate::updates::Status,
    ) -> Box<dyn Element> {
        let colors = self.colors;
        // SavePosition records pane bounds only inside a Stack namespace.
        let mut stack = Stack::new().with_child(content);
        if let Some(find) = &self.find {
            stack = stack.with_positioned_overlay_child(
                SavePosition::new(self.find_bar(find), "history_find")
                    .for_single_frame()
                    .finish(),
                OffsetPositioning::offset_from_parent(
                    vec2f(-12., 8.),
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
            .or(self
                .panel
                .menu
                .filter(|menu| matches!(menu, Menu::Confirm(..))))
            .or_else(|| {
                self.panel
                    .picker
                    .as_ref()
                    .filter(|p| p.is_transfer())
                    .map(|_| Menu::FileTransfer)
            })
            .or(self.panel.menu)
        else {
            return stack.finish();
        };
        let modal = self.panel.naming()
            || matches!(
                menu,
                Menu::Settings
                    | Menu::Confirm(..)
                    | Menu::Error
                    | Menu::FileTransfer
                    | Menu::CheckingDirectory(_)
                    | Menu::DirectoryError(_)
            );
        if modal {
            stack = stack.with_child(
                Rect::new()
                    .with_background(Fill::Solid(ColorU::new(0, 0, 0, 86)))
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
            | Menu::Advanced(_, pos)
            | Menu::NewTab(pos) => (self.creation_menu(menu), at(pos)),
            Menu::NewWorkspace
            | Menu::CheckingDirectory(_)
            | Menu::DirectoryError(_)
            | Menu::EditWorkspace(_)
            | Menu::ChangeDirectory(_)
            | Menu::FileTransfer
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
                self.preferences_panel(update),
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
                    None,
                    Action::ForSource(source, Box::new(Action::ClosePane(id))),
                ),
                at(pos),
            ),
            Menu::Session(workspace, session, pos) => (
                self.item_menu(Target::End, Some((workspace, session))),
                at(pos),
            ),
            Menu::Terminal(pos, selected, pane) => (self.terminal_menu(selected, pane), at(pos)),
        };
        let popup = if modal {
            body
        } else {
            ConstrainedBox::new(
                floating_panel(colors, body)
                    .with_uniform_padding(8.)
                    .with_corner_radius(CornerRadius::with_all(Radius::Pixels(10.)))
                    .finish(),
            )
            .with_width(if matches!(menu, Menu::Terminal(..)) {
                248.
            } else {
                216.
            })
            .finish()
        };
        let popup = EventHandler::new(popup)
            .on_left_mouse_down(|_, _, _| DispatchEventResult::StopPropagation)
            .finish();
        stack
            .with_positioned_overlay_child(
                Dismiss::new(
                    SavePosition::new(popup, "popup")
                        .for_single_frame()
                        .finish(),
                )
                .prevent_interaction_with_other_elements()
                .on_dismiss(move |ctx, _| {
                    if !matches!(menu, Menu::FileTransfer) {
                        ctx.dispatch_typed_action(Action::Dismiss);
                    }
                })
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
        if let (Some(id), Some(session)) = (
            self.workspace_id(),
            self.tmux.as_ref().and_then(|t| t.session),
        ) && self.panel.managed(id) == Some(session)
        {
            return false;
        }
        self.compact_windows(tabs, groups)
    }

    fn compact_windows(&self, tabs: &[Tab], groups: &[Group]) -> bool {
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

    fn tab_list(
        &self,
        source: crate::Source,
        tabs: &[Tab],
        groups: &[Group],
        nested: bool,
    ) -> Box<dyn Element> {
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
                        TreeRow::Group(
                            g,
                            collapsed,
                            Bell::folded(
                                collapsed,
                                tabs.iter()
                                    .filter(|tab| tab.group == t.group)
                                    .map(|tab| &tab.bell),
                            ),
                        ),
                        active,
                        g.data.name.as_deref().unwrap_or("New Group"),
                        None,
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
            let (primary, title) = t.sidebar_title(self.panel.primary);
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
                TreeRow::Tab(t),
                foreground && t.id == self.active,
                &title,
                (!metadata.is_empty()).then(|| metadata.join(" · ")),
            );
            let has_panes = !tmux_split && t.panes.len() > 1;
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
                    let focus = Action::Focus(id).for_row(source, self.source);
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
                        .with_background_color(if active {
                            colors.active_surface()
                        } else {
                            colors.overlay(0)
                        })
                        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)))
                        .finish();
                    list.add_child(
                        Container::new(
                            SavePosition::new(
                                item,
                                &if foreground {
                                    format!("pane_item_{id}")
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
            .with_padding_left(scale * TREE_INDENT * if nested { 2. } else { 1. })
            .finish()
    }

    pub fn sidebar(&self, update_available: bool) -> Box<dyn Element> {
        let colors = self.colors;
        let scale = self.prefs.sidebar_size.factor();
        let active_workspace = self.workspace_id();
        if self.panel.hidden {
            return Flex::column().with_child(self.sidebar_toggle()).finish();
        }
        let mut tree = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_spacing(8.)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        let query = self.panel.query().to_lowercase();
        for folder in &self.panel.folders {
            let id = folder.workspace.id;
            let collapsed = folder.collapsed && query.is_empty();
            let (tabs, groups) = self.local_view(id);
            let local_matches = !collapsed && tabs.iter().any(|t| self.matches(t));
            let mut sessions = (!collapsed)
                .then(|| self.sidebar_sessions(folder))
                .into_iter()
                .flatten()
                .filter(|session| {
                    query.is_empty()
                        || session.matches_label(&query)
                        || session
                            .view
                            .as_ref()
                            .is_some_and(|v| v.tabs.iter().any(|t| self.matches(t)))
                })
                .peekable();
            if !local_matches
                && sessions.peek().is_none()
                && !folder.workspace.name.to_lowercase().contains(&query)
            {
                continue;
            }
            let mut list = Flex::column()
                .with_main_axis_size(MainAxisSize::Min)
                .with_spacing(3. * scale)
                .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
                .with_child(self.folder_header(folder, collapsed));
            if local_matches {
                list.add_child(self.tab_list(crate::Source::local(id), tabs, groups, false));
            }
            for SidebarSession {
                id: session,
                label,
                mouse,
                view,
            } in sessions
            {
                let Some(name) = label else {
                    if let Some(view) = view {
                        list.add_child(self.tab_list(view.source, view.tabs, view.groups, false));
                    }
                    continue;
                };
                let selected = view.as_ref().is_some_and(|v| Some(v.source) == self.source);
                let single = view
                    .as_ref()
                    .is_some_and(|v| self.compact_windows(v.tabs, v.groups));
                let row = if let Some(view) = view.as_ref().filter(|_| single) {
                    self.row(
                        view.source,
                        TreeRow::CompactSession(&view.tabs[0], mouse),
                        selected,
                        name,
                        None,
                    )
                } else {
                    let label = Text::new_inline(name.to_owned(), self.ui, 12. * scale)
                        .with_color(colors.fg)
                        .with_clip(ClipConfig::ellipsis())
                        .copyable();
                    let unread = view.as_ref().is_some_and(|v| {
                        Bell::folded(
                            !v.tmux.window_list.expanded(&self.panel),
                            v.tabs.iter().map(|tab| &tab.bell),
                        )
                    });
                    let content = layout::compact_content(
                        self.tree_icon(
                            "tmux.svg",
                            unread,
                            mouse,
                            &format!("{}_session_{session}", id.socket()),
                        ),
                        label,
                        None,
                    );
                    let managed = self.panel.managed(id) == Some(session);
                    let row = Hoverable::new(mouse.clone(), move |state| {
                        layout::pane_row(
                            content,
                            tree_row_padding(false, scale),
                            CornerRadius::default(),
                            state.is_hovered(),
                            selected,
                            if selected {
                                Some(Fill::Solid(colors.active_surface()))
                            } else {
                                state.is_hovered().then(|| Fill::Solid(colors.overlay(15)))
                            },
                            Fill::Solid(ColorU {
                                a: 128,
                                ..colors.accent
                            }),
                        )
                    })
                    .on_click(move |ctx, _, _| {
                        ctx.dispatch_typed_action(Action::OpenTmux(id, session))
                    })
                    .with_defer_events_to_children()
                    .on_right_click(move |ctx, _, pos| {
                        if !managed {
                            ctx.dispatch_typed_action(Action::Menu(Menu::Session(id, session, pos)))
                        }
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
                                ctx.dispatch_typed_action(Action::ForSource(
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
                    list.add_child(self.tab_list(view.source, view.tabs, view.groups, true));
                }
            }
            let region = Hoverable::new(folder.region.clone(), move |_| {
                region_frame(colors, list.finish(), 5.)
                    .with_background_color(colors.overlay(if Some(id) == active_workspace {
                        10
                    } else {
                        0
                    }))
                    .finish()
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
            .with_child(self.sidebar_footer(update_available))
            .finish();
        let inner = Container::new(panel).with_background_color(colors.surface());
        layout::resizable_panel(
            self.panel.width.clone(),
            DropTarget::new(inner.finish(), Target::End).finish(),
            DragBarSide::Right,
        )
    }
}
