mod about;
mod bell;
mod grid;
mod hints;
mod input;
mod links;
mod native;
mod panes;
mod picker;
mod settings;
mod workspace;
pub use settings::install as install_settings;
#[cfg(target_os = "macos")]
#[path = "../vendor/alacritty/alacritty/src/macos/proc.rs"]
mod proc;
mod sftp;
mod shell_integration;
mod shortcuts;
mod sidebar;
mod ssh;
#[path = "../vendor/warp/app/src/workspace/tab_group.rs"]
mod tab_group;
mod terminal;
mod tmux;
mod updates;

use alacritty_terminal::{event::Event, tty};
use input::{FormField, Input};
use panes::{Direction, PaneNode};
use pathfinder_geometry::{
    rect::RectF,
    vector::{Vector2F, vec2f},
};
use settings::{Colors, Preferences, SettingsPanel, Store};
use sidebar::{Field, Menu, Panel};
use std::{borrow::Cow, cell::Cell, collections::HashMap, path::PathBuf, rc::Rc};
use tab_group::{TabGroup, TabGroupId};
use terminal::{GridSize, Pointer, PointerAction, Session};
use warpui::{
    AddWindowOptions, AppContext, AssetProvider, CursorInfo, Element, Entity, SingletonEntity,
    TypedActionView, View, ViewContext,
    clipboard::ClipboardContent,
    elements::{
        Container, CrossAxisAlignment, DispatchEventResult, DraggableState, EventHandler, Expanded,
        Flex, MouseStateHandle, ParentElement,
    },
    fonts::{Cache, FamilyId},
    keymap::Keystroke,
    platform::{self, TerminationMode, WindowBounds},
};
use workspace::{WorkspaceConfig, WorkspaceId};

pub struct Assets;

impl AssetProvider for Assets {
    fn get(&self, path: &str) -> anyhow::Result<Cow<'_, [u8]>> {
        if path == about::ICON_PATH {
            return Ok(Cow::Borrowed(about::ICON_BYTES));
        }
        if path == "tmux.svg" {
            return Ok(Cow::Borrowed(include_bytes!("../assets/tmux.svg")));
        }
        if path == "terminal.svg" {
            return Ok(Cow::Borrowed(include_bytes!("../assets/terminal.svg")));
        }
        if path == "chevron-up.svg" {
            return Ok(Cow::Borrowed(include_bytes!("../assets/chevron-up.svg")));
        }
        if path == "close.svg" {
            return Ok(Cow::Borrowed(include_bytes!("../assets/close.svg")));
        }
        if path == "check.svg" {
            return Ok(Cow::Borrowed(include_bytes!("../assets/check.svg")));
        }
        if path == "alert.svg" {
            return Ok(Cow::Borrowed(include_bytes!("../assets/alert.svg")));
        }
        if path == "terminal-command-failure.svg" {
            return Ok(Cow::Borrowed(include_bytes!("../assets/terminal-command-failure.svg")));
        }
        macro_rules! icons {
            ($($name:literal),*)=>{match path {
                $($name=>include_bytes!(concat!("../vendor/warp/app/assets/bundled/svg/",$name)) as &[u8],)*
                _=>anyhow::bail!("Unknown bundled icon: {path}"),
            }};
        }
        Ok(Cow::Borrowed(icons!(
            "plus.svg",
            "folder.svg",
            "settings.svg",
            "gear.svg",
            "chevron-down.svg",
            "chevron-right.svg",
            "left-panel-close.svg",
            "left-panel-open.svg",
            "search.svg"
        )))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Tab(u64),
    Group(TabGroupId),
    End,
}

#[derive(Clone, Debug)]
enum Action {
    CopyText(String),
    CopyRemotePath(String),
    SelectErrorText(Option<String>),
    FindMatch { forward: bool },
    CloseFind,
    WorkspaceType(bool),
    BrowseDirectory,
    DropDirectory(Vec<String>),
    DropTerminalFiles(u64, Vec<String>),
    Picker(picker::Action),
    TransferFile {
        workspace: WorkspaceId,
        direction: sftp::Direction,
        preset: Option<links::RemotePath>,
        upload_pane: Option<u64>,
    },
    OpenInHome,
    InputPointer(Option<FormField>, input::Pointer),
    ToggleWorkspace(WorkspaceId),
    ToggleWindows(Source),
    TogglePanes(Source, u64),
    SelectWorkspace(WorkspaceId),
    DeleteWorkspace(WorkspaceId),
    MoveWorkspace(WorkspaceId, WorkspaceId),
    MoveSession(WorkspaceId, u64, u64),
    SwapTerminals(u64, u64),
    ForSource(Source, Box<Action>),
    OpenTmux(WorkspaceId, u64),
    NewTerminal(WorkspaceId, Option<String>),
    PlainTerminal(WorkspaceId, Option<String>),
    RetryRestore(WorkspaceId, String),
    SubmitName,
    ConfirmClose,
    Settings,
    UpdateSettings,
    CheckForUpdates,
    Apply(Preferences),
    RestorePageDefaults(settings::Page),
    EditSetting(settings::Field),
    ToggleFonts,
    SettingsPage(settings::Page),
    OpenAboutLink(Cow<'static, str>),
    Add,
    Split(Direction),
    Focus(u64),
    ClosePane(u64),
    Divider(warpui::EntityId, bool),
    Resize(Option<Vector2F>),
    ViewPanes(bool),
    Close(u64),
    Toggle,
    NewGroup(u64),
    Ungroup(TabGroupId),
    Click(Target),
    Menu(Menu),
    Dismiss,
    Density(bool),
    Primary(Field),
    Secondary(Field),
    HoverDetails,
    SelectAll,
    Rename(Target),
    ConfirmRename,
    Reset(u64),
    Move(u64, Target),
    Search,
    CancelHints,
    Key(Keystroke, Option<String>),
    Text(String),
    Marked(String, usize),
    HoverLink(u64, Option<links::Hit>),
    Mouse(u64, f32, f32, Pointer, bool, bool),
    ZoomPane(u64, f32, bool),
}

impl Action {
    fn for_row(self, source: Source, current: Option<Source>) -> Self {
        if current == Some(source) {
            self
        } else {
            Self::ForSource(source, Box::new(self))
        }
    }
}

struct Pane {
    zoom: Option<(u8, [u16; 2])>,
    zoom_remainder: f32,
    explicit_command: bool,
    id: u64,
    session: Rc<Session>,
    title: String,
    directory: Option<PathBuf>,
    branch: Option<String>,
    branch_check: Option<std::time::Instant>,
    mouse: MouseStateHandle,
    pointer: MouseStateHandle,
    command_hover: Rc<Cell<Option<usize>>>,
}

impl Pane {
    fn zoom_by(&mut self, prefs: &Preferences, delta: f32, precise: bool) -> anyhow::Result<bool> {
        let steps = if precise {
            // Accumulate trackpad pixels rather than changing size on every small movement.
            self.zoom_remainder += delta / 40.;
            let steps = self.zoom_remainder.trunc();
            self.zoom_remainder -= steps;
            steps
        } else {
            self.zoom_remainder = 0.;
            delta.signum()
        };
        let current = self.zoom.map_or(prefs.font_size, |(size, _)| size);
        let size = (f32::from(current) + steps).clamp(9., 32.) as u8;
        if size != current {
            self.zoom = if size == prefs.font_size {
                None
            } else {
                let mut local = Preferences {
                    font_size: size,
                    ..prefs.clone()
                };
                local.measure_font()?;
                Some((size, local.cell))
            };
        }
        Ok(size != current)
    }

    fn busy(&self) -> bool {
        self.explicit_command || self.session.busy()
    }
}

#[derive(Default)]
struct Disclosure {
    collapsed: bool,
    mouse: MouseStateHandle,
}

struct Tab {
    bell: bell::Bell,
    pane_list: Disclosure,
    id: u64,
    root: PaneNode,
    tmux_layout: Option<(tmux::Layout, String)>,
    tmux_title: Option<tmux::WindowTitle>,
    panes: Vec<Pane>,
    focused: u64,
    name: Option<String>,
    group: Option<TabGroupId>,
    mouse: MouseStateHandle,
    drag: DraggableState,
}

impl Tab {
    fn pane(&self, id: u64) -> &Pane {
        self.panes
            .iter()
            .find(|p| p.id == id)
            .expect("pane tree and sessions must agree")
    }
    fn focused(&self) -> &Pane {
        self.pane(self.focused)
    }
    fn manual_title(&self) -> Option<&str> {
        self.name.as_deref().or_else(|| {
            self.tmux_title
                .as_ref()
                .filter(|title| !title.automatic)
                .map(|title| title.text.as_str())
        })
    }

    fn title(&self) -> &str {
        self.name
            .as_deref()
            .or_else(|| self.tmux_title.as_ref().map(|title| title.text.as_str()))
            .unwrap_or(&self.focused().title)
    }
}

struct Group {
    data: TabGroup,
    mouse: MouseStateHandle,
    menu_mouse: MouseStateHandle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Source {
    workspace: WorkspaceId,
    connection: u64,
}

impl Source {
    fn local(workspace: WorkspaceId) -> Self {
        Self {
            workspace,
            connection: 0,
        }
    }
}

struct LocalRuntime {
    selected: Source,
    tx: async_channel::Sender<(u64, Event)>,
    restore_unavailable: bool,
}

struct Workspace {
    deferred_restore: Option<(WorkspaceId, String)>,
    persistent: bool,
    tmux: Option<TmuxWorkspace>,
    source: Option<Source>,
    next_source: u64,
    parked: HashMap<Source, TerminalView>,
    workspaces: HashMap<WorkspaceId, LocalRuntime>,
    tmux_prefix: bool,
    find: Option<terminal::Find>,
    hints: Option<hints::Mode>,
    hint_targets: hints::Visible,
    prefs: Preferences,
    settings: SettingsPanel,
    shell_integration: shell_integration::Integration,
    colors: Colors,
    tabs: Vec<Tab>,
    groups: Vec<Group>,
    next: u64,
    active: u64,
    panel: Panel,
    grid_pressed: Option<u64>,
    link: links::Hover,
    resizing: Option<warpui::EntityId>,
    ui: FamilyId,
    mono: FamilyId,
    renderer: Rc<std::cell::RefCell<native::TerminalRenderer>>,
    marked: String,
    marked_caret: usize,
    cursor: Rc<Cell<RectF>>,
    hold: bool,
}

enum Launch {
    PlainTabs(Vec<Option<String>>),
    Split(Direction),
    Tmux(tmux::Target),
    Managed {
        target: Option<tmux::Target>,
        tabs: Vec<Option<String>>,
    },
}

fn should_inherit_current_directory(request: &Launch, workspace_directory: Option<&str>) -> bool {
    match request {
        Launch::PlainTabs(_) => workspace_directory.is_none(),
        Launch::Split(_) => true,
        Launch::Tmux(_) | Launch::Managed { .. } => false,
    }
}

struct TmuxWorkspace {
    launch_retry: Option<Action>,
    window_list: Disclosure,
    add: MouseStateHandle,
    remote: bool,
    session: Option<u64>,
    name: String,
    client: tmux::Client,
    tx: async_channel::Sender<(u64, Event)>,
    viewport: grid::LastViewport,
    drag: Option<Vector2F>,
}

fn tmux_split_direction(key: &str) -> Option<Direction> {
    match key {
        "%" => Some(Direction::Right),
        "\"" => Some(Direction::Down),
        _ => None,
    }
}

#[derive(Default)]
struct TerminalView {
    tmux: Option<TmuxWorkspace>,
    tabs: Vec<Tab>,
    groups: Vec<Group>,
    active: u64,
}

enum WindowStart {
    NewTerminal(Option<tty::Shell>),
    AttachFirstSession,
    Tmux(WorkspaceId, tmux::Target),
}

pub fn open(ctx: &mut AppContext, shell: Option<tty::Shell>, hold: bool) {
    ensure_settings(ctx);
    let catalog = if shell.is_some() {
        Ok(vec![WorkspaceConfig::command()])
    } else {
        workspace::catalog(ctx, false)
    };
    open_window(ctx, WindowStart::NewTerminal(shell), hold, false, catalog);
}

pub use workspace::{reopen, save as save_workspace};

fn ensure_settings(ctx: &mut AppContext) {
    if !ctx.has_singleton_model::<Store>() {
        install_settings(ctx, settings::path());
    }
}

fn open_window(
    ctx: &mut AppContext,
    start: WindowStart,
    hold: bool,
    hidden: bool,
    catalog: anyhow::Result<Vec<WorkspaceConfig>>,
) -> warpui::WindowId {
    ensure_settings(ctx);
    let store = Store::as_ref(ctx);
    let [width, height] = store.prefs.window_size;
    let options = AddWindowOptions {
        title: Some("fterm".into()),
        #[cfg(target_os = "linux")]
        native_title_bar: !store.borderless,
        #[cfg(target_os = "macos")]
        native_title_bar: false,
        window_bounds: WindowBounds::ExactSize(vec2f(width.into(), height.into())),
        ..Default::default()
    };
    ctx.add_window(options, move |ctx| {
        schedule_clock_tick(ctx);
        let (errors, render_errors) = async_channel::bounded(1);
        ctx.spawn_stream_local(
            render_errors,
            |view: &mut Workspace, message, ctx| {
                view.panel.report_error(message);
                ctx.notify();
            },
            |_, _| {},
        );
        let (ui, mono) = Cache::handle(ctx).update(ctx, |cache, _| {
            let (ui, mono) = settings::default_fonts().expect("Cannot discover default fonts");
            (
                cache
                    .get_or_load_system_font(ui)
                    .unwrap_or_else(|err| panic!("Cannot load UI font {ui}: {err}")),
                cache
                    .get_or_load_system_font(mono)
                    .unwrap_or_else(|err| panic!("Cannot load monospace UI font {mono}: {err}")),
            )
        });
        let store = Store::as_ref(ctx);
        let prefs = store.prefs.clone();
        let settings_warning = store.error.clone().or_else(|| store.font_warning.clone());
        ctx.observe(
            &updates::Checker::handle(ctx),
            |_: &mut Workspace, _, ctx| {
                ctx.notify();
            },
        );
        ctx.subscribe_to_model(
            &Store::handle(ctx),
            |workspace: &mut Workspace, _, prefs, ctx| {
                if workspace.prefs.font_size != prefs.font_size
                    || workspace.prefs.font_family != prefs.font_family
                    || workspace.prefs.line_spacing != prefs.line_spacing
                    || workspace.prefs.character_spacing != prefs.character_spacing
                {
                    let tabs = workspace
                        .tabs
                        .iter_mut()
                        .filter(|_| workspace.tmux.is_none())
                        .chain(
                            workspace
                                .parked
                                .values_mut()
                                .filter(|v| v.tmux.is_none())
                                .flat_map(|v| &mut v.tabs),
                        );
                    for pane in tabs.flat_map(|tab| &mut tab.panes) {
                        pane.zoom = None;
                        pane.zoom_remainder = 0.;
                    }
                }
                workspace.prefs = prefs.clone();
                workspace.colors = prefs.theme.colors();
                ctx.notify();
            },
        );
        let mut workspace = Workspace {
            persistent: !matches!(&start, WindowStart::NewTerminal(Some(_))),
            tmux: None,
            source: None,
            deferred_restore: None,
            next_source: 1,
            parked: HashMap::new(),
            workspaces: HashMap::new(),
            find: None,
            hints: None,
            hint_targets: Default::default(),
            colors: prefs.theme.colors(),
            prefs,
            settings: SettingsPanel::default(),
            shell_integration: Default::default(),
            tabs: vec![],
            groups: vec![],
            active: 0,
            tmux_prefix: false,
            next: 1,
            panel: Panel::default(),
            grid_pressed: None,
            link: Default::default(),
            resizing: None,
            ui,
            mono,
            renderer: Rc::new(std::cell::RefCell::new(native::TerminalRenderer::new(
                errors,
            ))),
            cursor: Rc::new(Cell::new(RectF::new(vec2f(0., 0.), vec2f(8., 18.)))),
            marked: String::new(),
            marked_caret: 0,
            hold,
        };
        workspace.panel.hidden = hidden;
        if let Some(warning) = settings_warning {
            workspace.panel.report_error(warning);
        }
        match catalog {
            Ok(items) => {
                let initial = match &start {
                    WindowStart::Tmux(id, _) => Some(*id),
                    _ => items.first().filter(|w| w.ssh.is_none()).map(|w| w.id),
                };
                workspace.panel.init_tree(items);
                if let WindowStart::Tmux(id, tmux::Target::Restore(name)) = &start
                    && workspace.panel.is_remote(*id)
                {
                    workspace.panel.hidden = false;
                    workspace.deferred_restore = Some((*id, name.clone()));
                } else if let Some(id) = initial {
                    match start {
                        WindowStart::AttachFirstSession => workspace.attach_first_session(id, ctx),
                        WindowStart::NewTerminal(shell) => {
                            workspace.select_workspace(id, ctx);
                            workspace.add(shell, ctx);
                        }
                        WindowStart::Tmux(_, target) => {
                            workspace.select_workspace(id, ctx);
                            workspace.switch_tmux(target, ctx);
                        }
                    }
                }
            }
            Err(err) => {
                workspace
                    .panel
                    .report_error(format!("Cannot load workspaces: {err:#}"));
            }
        }
        ctx.focus_self();
        workspace
    })
    .0
}

fn event_sender(
    source: Source,
    ctx: &mut ViewContext<Workspace>,
) -> async_channel::Sender<(u64, Event)> {
    let (tx, events) = async_channel::unbounded();
    ctx.spawn_stream_local(
        events,
        move |view: &mut Workspace, (id, event), ctx| {
            if matches!(event, Event::Bell) {
                view.ring(source, id, ctx);
                return;
            }
            let exited = matches!(event, Event::Exit);
            view.in_source(source, |view, foreground| {
                view.on_event(id, event, ctx, foreground)
            });
            if exited {
                view.read_current(ctx);
            }
        },
        |_, _| {},
    );
    tx
}

impl LocalRuntime {
    fn new(id: WorkspaceId, ctx: &mut ViewContext<Workspace>) -> Self {
        let selected = Source::local(id);
        Self {
            selected,
            tx: event_sender(selected, ctx),
            restore_unavailable: false,
        }
    }
}

impl Workspace {
    fn workspace_id(&self) -> Option<WorkspaceId> {
        self.source.map(|source| source.workspace)
    }

    fn swap_terminal(&mut self, state: &mut TerminalView) {
        std::mem::swap(&mut self.tmux, &mut state.tmux);
        std::mem::swap(&mut self.tabs, &mut state.tabs);
        std::mem::swap(&mut self.groups, &mut state.groups);
        std::mem::swap(&mut self.active, &mut state.active);
    }

    fn in_source(&mut self, source: Source, update: impl FnOnce(&mut Self, bool)) {
        if self.source == Some(source) {
            update(self, true);
        } else if let Some(mut state) = self.parked.remove(&source) {
            // Pane IDs can overlap across sources; apply events to their original terminal set.
            self.swap_terminal(&mut state);
            update(self, false);
            self.swap_terminal(&mut state);
            self.parked.insert(source, state);
        }
    }

    fn switch_terminal(&mut self, source: Source, mut state: TerminalView) {
        self.swap_terminal(&mut state);
        if let Some(previous) = self.source.replace(source) {
            self.parked.insert(previous, state);
        }
        self.workspaces.get_mut(&source.workspace).unwrap().selected = source;
        self.reset_terminal_ui();
    }

    fn reset_terminal_ui(&mut self) {
        self.link = Default::default();
        self.tmux_prefix = false;
        self.find = None;
        self.grid_pressed = None;
        self.resizing = None;
        if let Some(tmux) = &mut self.tmux {
            tmux.drag = None;
        }
        self.panel.reset_terminal(self.active);
        self.marked.clear();
    }

    fn select_workspace(&mut self, target: WorkspaceId, ctx: &mut ViewContext<Self>) {
        self.panel.cancel();
        self.expand_workspace(target, ctx);
        if self.workspace_id() == Some(target) {
            return;
        }
        let source = self
            .workspaces
            .entry(target)
            .or_insert_with(|| LocalRuntime::new(target, ctx))
            .selected;
        let view = self.parked.remove(&source).unwrap_or_default();
        self.switch_terminal(source, view);
    }

    fn switch_local(&mut self) {
        self.panel.cancel();
        if self.tmux.is_some()
            && let Some(id) = self.workspace_id()
        {
            let source = Source::local(id);
            let local = self.parked.remove(&source).unwrap_or_default();
            self.switch_terminal(source, local);
        }
    }

    fn switch_tmux(&mut self, target: tmux::Target, ctx: &mut ViewContext<Self>) {
        if matches!(target, tmux::Target::Open(_) | tmux::Target::Create(_)) {
            self.launch(Launch::Tmux(target), ctx);
        } else {
            self.connect_tmux(target, None, ctx);
        }
    }

    fn connect_tmux(
        &mut self,
        target: tmux::Target,
        directory: Option<String>,
        ctx: &mut ViewContext<Self>,
    ) -> bool {
        self.panel.cancel();
        let Some(workspace) = self.workspace_id() else {
            self.panel.new_workspace();
            return false;
        };
        if let tmux::Target::Attach(id) = target
            && let Some(view) = self.session_view(workspace, id)
        {
            let source = view.source;
            if let Some(state) = self.parked.remove(&source) {
                self.switch_terminal(source, state);
            }
            return true;
        }
        let launch_retry = match &target {
            tmux::Target::Managed { tab, .. } => Some(Action::NewTerminal(workspace, tab.clone())),
            tmux::Target::Restore(name) => Some(Action::RetryRestore(workspace, name.clone())),
            _ => None,
        };
        let name = match &target {
            tmux::Target::Managed { session, .. } => session.clone(),
            tmux::Target::Open(name) | tmux::Target::Create(name) | tmux::Target::Restore(name) => {
                name.clone()
            }
            tmux::Target::Attach(_) => "Connecting…".into(),
        };
        let remote = match self.panel.transport(workspace) {
            Ok(remote) => remote,
            Err(err) => {
                self.panel.report_error(err.into());
                return false;
            }
        };
        let is_remote = remote.is_some();
        let shell = if !is_remote
            && matches!(
                target,
                tmux::Target::Open(_) | tmux::Target::Create(_) | tmux::Target::Managed { .. }
            ) {
            self.tmux_shell()
        } else {
            None
        };
        let (client, updates) = tmux::Client::connect_to(
            &workspace.socket(),
            target,
            shell.as_deref(),
            remote,
            directory,
        );
        let source = Source {
            workspace,
            connection: self.next_source,
        };
        let tx = event_sender(source, ctx);
        self.next_source += 1;
        self.switch_terminal(
            source,
            TerminalView {
                tmux: Some(TmuxWorkspace {
                    launch_retry,
                    window_list: Default::default(),
                    add: Default::default(),
                    remote: is_remote,
                    session: None,
                    name,
                    client,
                    tx,
                    viewport: Default::default(),
                    drag: None,
                }),
                ..Default::default()
            },
        );
        ctx.spawn_stream_local(
            updates,
            move |view: &mut Workspace, update, ctx| view.on_tmux(source, update, ctx),
            |_, _| {},
        );
        true
    }

    fn local_tabs(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.iter().filter(|_| self.tmux.is_none()).chain(
            self.parked
                .values()
                .filter(|v| v.tmux.is_none())
                .flat_map(|v| &v.tabs),
        )
    }

    fn confirmed_tmux_name(&self) -> Option<&str> {
        let tmux = self.tmux.as_ref()?;
        tmux.session.map(|_| tmux.name.as_str())
    }

    fn managed_session(&self) -> bool {
        self.tmux
            .as_ref()
            .and_then(|t| t.session)
            .is_some_and(|session| {
                self.workspace_id()
                    .is_some_and(|id| self.panel.managed(id) == Some(session))
            })
    }

    fn starting_managed_session(&self) -> bool {
        self.tmux
            .as_ref()
            .is_some_and(|tmux| matches!(tmux.launch_retry, Some(Action::NewTerminal(..))))
    }

    fn restore_pending(&self, id: WorkspaceId) -> bool {
        self.deferred_restore
            .as_ref()
            .is_some_and(|(workspace, _)| *workspace == id)
            && (self.workspace_id() != Some(id) || self.tmux.is_none())
    }

    fn tmux_command(&mut self, command: String) -> bool {
        self.control_tmux(|commands| commands.send(command))
    }

    fn shell_decoration_env(
        &mut self,
        shell: Option<&tty::Shell>,
    ) -> std::collections::BTreeMap<String, String> {
        if !self.prefs.command_decorations {
            return Default::default();
        }
        let result = match shell {
            Some(shell) => self.shell_integration.environment(shell.program()),
            None => tty::system_shell()
                .map_err(anyhow::Error::from)
                .and_then(|shell| self.shell_integration.environment(&shell)),
        };
        match result {
            Ok(env) => env,
            Err(error) => {
                self.panel
                    .report_error(format!("Cannot load terminal command decorations: {error:#}"));
                Default::default()
            }
        }
    }

    fn tmux_shell(&mut self) -> Option<String> {
        let mut options = tty::Options::default();
        if let Err(error) = self.prefs.apply_shell(&mut options) {
            self.panel.report_error(format!(
                "{error}. Using system shell. Open Settings to fix."
            ));
        }
        let env = self.shell_decoration_env(options.shell.as_ref());
        let (path, login) = if let Some(shell) = options.shell {
            (shell.program().to_owned(), self.prefs.login_shell)
        } else if !env.is_empty() {
            match tty::system_shell() {
                Ok(shell) => (shell, true),
                Err(error) => {
                    self.panel.report_error(format!(
                        "Cannot find system shell for command decorations: {error}"
                    ));
                    return None;
                }
            }
        } else {
            return None;
        };
        let path = ssh::quote(&path);
        let login = if login { " -l" } else { "" };
        let env = env
            .into_iter()
            .map(|(key, value)| format!("{} ", ssh::quote(&format!("{key}={value}"))))
            .collect::<String>();
        Some(format!("exec /usr/bin/env SHELL={path} {env}{path}{login}"))
    }

    fn tmux_create(&mut self, mut command: String) {
        if self.tmux.as_ref().is_some_and(|t| !t.remote)
            && let Some(shell) = self.tmux_shell()
        {
            command.push(' ');
            command.push_str(&tmux::window_name_arg(&shell));
        }
        self.control_tmux(|commands| commands.create(command));
    }

    fn control_tmux(&mut self, send: impl FnOnce(tmux::Commands) -> anyhow::Result<()>) -> bool {
        let Some(tmux) = &self.tmux else { return false };
        match send(tmux.client.commands()) {
            Ok(()) => true,
            Err(err) => {
                self.panel
                    .report_error(format!("Cannot control tmux: {err}"));
                false
            }
        }
    }

    fn on_tmux(&mut self, source: Source, update: tmux::Update, ctx: &mut ViewContext<Self>) {
        if self.source != Some(source) && !self.parked.contains_key(&source) {
            return;
        }
        // OpenSSH can close multiplexed channels before the master exit reaches the UI.
        // The master callback retires all of these views and offers one reconnect.
        if matches!(update, tmux::Update::Disconnected(_))
            && let Ok(Some(remote)) = self.panel.transport(source.workspace)
            && !remote.has_control_socket()
        {
            return;
        }
        let restore_unavailable = matches!(update, tmux::Update::RestoreUnavailable);
        if restore_unavailable
            || matches!(update, tmux::Update::Ended | tmux::Update::Disconnected(_))
        {
            if let tmux::Update::Disconnected(error) = update {
                let mut retry = None;
                self.in_source(source, |view, _| {
                    retry = view.tmux.as_mut().and_then(|t| t.launch_retry.take());
                });
                if let Some(retry) = retry {
                    let plain = match &retry {
                        Action::NewTerminal(id, name) => {
                            Some(Action::PlainTerminal(*id, name.clone()))
                        }
                        _ => None,
                    };
                    self.panel
                        .launch_error(source.workspace, error, retry, plain);
                } else {
                    self.panel.report_workspace_error(source.workspace, error);
                }
            }
            let runtime = self.workspaces.get_mut(&source.workspace).unwrap();
            if runtime.selected == source {
                runtime.restore_unavailable |= restore_unavailable;
                runtime.selected = Source::local(source.workspace);
            }
            if self.source == Some(source) {
                self.switch_local();
            }
            self.parked.remove(&source);
            self.read_current(ctx);
            self.refresh_sessions(source.workspace, ctx);
            ctx.notify();
            return;
        }
        if let tmux::Update::Error(error) = update {
            self.panel.report_workspace_error(source.workspace, error);
            ctx.notify();
            return;
        }
        if let tmux::Update::Session(id, name) = &update {
            self.workspaces
                .get_mut(&source.workspace)
                .unwrap()
                .restore_unavailable = false;
            self.deferred_restore
                .take_if(|(workspace, _)| *workspace == source.workspace);
            self.panel.record_session(source.workspace, *id, name);
            self.refresh_sessions(source.workspace, ctx);
            ctx.notify();
        }
        self.in_source(source, |view, foreground| {
            view.update_tmux(update, ctx, foreground)
        });
    }

    fn update_tmux(&mut self, update: tmux::Update, ctx: &mut ViewContext<Self>, foreground: bool) {
        match update {
            tmux::Update::Session(id, name) => {
                if let Some(tmux) = &mut self.tmux {
                    if tmux.session.is_none()
                        && !tmux.remote
                        && let Err(err) = tmux
                            .client
                            .commands()
                            .send("refresh-client -B 'fterm-cwd:%*:#{pane_current_path}'".into())
                    {
                        self.panel
                            .report_error(format!("Cannot track tmux directories: {err}"));
                    }
                    tmux.session = Some(id);
                    tmux.launch_retry = None;
                    tmux.name = name;
                }
            }
            tmux::Update::Windows(windows) => {
                self.sync_tmux(windows, foreground);
                if foreground {
                    self.read_current(ctx);
                }
                ctx.notify();
                return;
            }
            tmux::Update::History(id, mut grid) => {
                if let Some(i) = self.owner(id) {
                    let session = &self.tabs[i].pane(id).session;
                    let GridSize(cols, rows, _) = session.size.get();
                    grid.resize(true, rows, cols);
                    *session.grid.lock().grid_mut() = *grid;
                }
                return;
            }
            tmux::Update::Directory(id, path) => {
                if let Some(i) = self.owner(id) {
                    self.tabs[i].pane(id).session.update_tmux_directory(path);
                    self.on_event(id, Event::Wakeup, ctx, foreground);
                }
                return;
            }
            tmux::Update::Output(id, bytes) => {
                if let Some(i) = self.owner(id) {
                    self.tabs[i].pane(id).session.tmux_output(&bytes);
                    self.on_event(id, Event::Wakeup, ctx, foreground);
                }
                return;
            }
            tmux::Update::Ended
            | tmux::Update::RestoreUnavailable
            | tmux::Update::Disconnected(_)
            | tmux::Update::Error(_) => unreachable!(),
        }
        if foreground {
            ctx.notify();
        }
    }

    fn sync_tmux(&mut self, windows: Vec<tmux::Window>, foreground: bool) {
        let Some(tmux) = &self.tmux else { return };
        let commands = tmux.client.commands();
        let previous = self.current_pane().map(|pane| pane.id);
        let retained: std::collections::HashSet<_> = windows
            .iter()
            .flat_map(|window| window.panes.iter().map(move |pane| (window.id, pane.id)))
            .collect();
        for tab in &mut self.tabs {
            if tab
                .panes
                .iter()
                .any(|pane| !retained.contains(&(tab.id, pane.id)))
            {
                tab.bell.clear();
            }
        }
        let mut panes: HashMap<_, _> = self
            .tabs
            .iter_mut()
            .flat_map(|tab| tab.panes.drain(..).map(|pane| (pane.id, pane)))
            .collect();
        self.tabs
            .retain(|tab| windows.iter().any(|window| window.id == tab.id));
        let active = windows
            .iter()
            .find(|window| window.active)
            .or_else(|| windows.first())
            .map(|w| w.id);
        let mut preceding = None;
        for mut window in windows {
            let (group_name, title) = tmux::split_title(&window.title.text);
            let group = group_name.map(|name| {
                if let Some(group) = self
                    .groups
                    .iter()
                    .find(|g| g.data.name.as_deref() == Some(name))
                {
                    return group.data.id;
                }
                let data = TabGroup {
                    name: Some(name.into()),
                    ..TabGroup::new()
                };
                let id = data.id;
                self.groups.push(Group {
                    data,
                    mouse: Default::default(),
                    menu_mouse: Default::default(),
                });
                id
            });
            if group.is_some() {
                window.title.text = title.to_owned();
            }
            let window_panes = window
                .panes
                .iter()
                .map(|info| {
                    if let Some(pane) = panes.remove(&info.id) {
                        pane.session.tmux_resize(info.width, info.height);
                        pane
                    } else {
                        let session = Session::tmux(
                            info,
                            tmux.tx.clone(),
                            self.prefs.cell,
                            commands.clone(),
                            tmux.remote,
                        );
                        Pane {
                            zoom: None,
                            zoom_remainder: 0.,
                            explicit_command: false,
                            id: info.id,
                            title: "Terminal".into(),
                            directory: session.directory(),
                            session: Rc::new(session),
                            branch: None,
                            branch_check: None,
                            mouse: Default::default(),
                            pointer: Default::default(),
                            command_hover: Default::default(),
                        }
                    }
                })
                .collect();
            if let Some(i) = self.index(window.id) {
                let tab = &mut self.tabs[i];
                tab.root.update_tmux(&window.layout);
                tab.tmux_layout = Some((window.layout, window.encoded));
                tab.tmux_title = Some(window.title);
                tab.group = group;
                tab.focused = window.focused;
                tab.panes = window_panes;
            } else {
                let i = preceding.and_then(|id| self.index(id)).map_or(0, |i| i + 1);
                self.tabs.insert(
                    i,
                    Tab {
                        bell: Default::default(),
                        pane_list: self.panel.pane_list(),
                        id: window.id,
                        root: PaneNode::from_tmux(&window.layout),
                        tmux_layout: Some((window.layout, window.encoded)),
                        tmux_title: Some(window.title),
                        panes: window_panes,
                        focused: window.focused,
                        name: None,
                        group,
                        mouse: Default::default(),
                        drag: Default::default(),
                    },
                );
            }
            preceding = Some(window.id);
        }
        // Windows in a named group need not be adjacent in tmux.
        let mut first = HashMap::new();
        let mut positions = HashMap::new();
        for (index, tab) in self.tabs.iter().enumerate() {
            let position = tab
                .group
                .map_or(index, |id| *first.entry(id).or_insert(index));
            positions.insert(tab.id, position);
        }
        self.tabs.sort_by_key(|tab| positions[&tab.id]);
        self.prune();
        if foreground
            && let Some(Menu::Item(Target::Tab(id), _)) = self.panel.menu
            && self.index(id).is_none()
        {
            self.panel.cancel();
        }
        if let Some(id) = active
            && (self.active != id || self.current_pane().map(|pane| pane.id) != previous)
        {
            if foreground
                && !self.panel.naming()
                && !matches!(
                    self.panel.menu,
                    Some(
                        Menu::Workspace(..)
                            | Menu::WorkspaceAdd(..)
                            | Menu::Advanced(..)
                            | Menu::NewTab(_)
                    )
                )
            {
                self.select(id);
            } else {
                self.active = id;
            }
        }
    }

    fn resize_tmux_divider(
        &mut self,
        divider: warpui::EntityId,
        position: Option<Vector2F>,
        ctx: &ViewContext<Self>,
    ) {
        let (Some(tmux), Some(tab)) = (&self.tmux, self.current()) else {
            return;
        };
        let Some((layout, encoded)) = &tab.tmux_layout else {
            return;
        };
        let mut path = Vec::new();
        if let Some((index, fraction)) =
            tab.root
                .tmux_divider(divider, position, self.prefs.cell, ctx, &mut path)
        {
            let mut layout = layout.clone();
            if layout.move_divider(&path, index, fraction)
                && let Err(err) = tmux
                    .client
                    .commands()
                    .resize_layout(tab.id, encoded, &layout)
            {
                self.panel
                    .report_error(format!("Cannot resize tmux panes: {err}"));
            }
        }
    }

    fn index(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }
    fn current(&self) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == self.active)
    }
    fn current_pane(&self) -> Option<&Pane> {
        self.current().map(Tab::focused)
    }
    fn owner(&self, id: u64) -> Option<usize> {
        self.tabs
            .iter()
            .position(|t| t.panes.iter().any(|p| p.id == id))
    }
    fn group_mut(&mut self, id: TabGroupId) -> Option<&mut TabGroup> {
        self.groups
            .iter_mut()
            .find(|g| g.data.id == id)
            .map(|g| &mut g.data)
    }
    fn group_name(&self, group: Option<TabGroupId>) -> Option<&str> {
        let id = group?;
        self.groups
            .iter()
            .find(|g| g.data.id == id)?
            .data
            .name
            .as_deref()
    }

    fn rename_tmux_window(&mut self, id: u64, group: Option<&str>, title: &str) -> bool {
        if title.trim().is_empty()
            || title.chars().any(char::is_control)
            || group.is_some_and(|g| {
                g.trim().is_empty()
                    || g.contains(tmux::GROUP_SEPARATOR)
                    || g.chars().any(char::is_control)
            })
        {
            self.panel
                .report_error("Use a single-line name without ' :: ' in the group name.".into());
            return false;
        }
        let name = match group {
            Some(group) => format!("{group}{}{title}", tmux::GROUP_SEPARATOR),
            None => title.to_owned(),
        };
        self.tmux_command(format!(
            "rename-window -t @{id} {}",
            tmux::window_name_arg(&name)
        ))
    }

    fn can_ungroup_tmux(&mut self, group: TabGroupId, tab: Option<u64>) -> bool {
        if self.tabs.iter().any(|t| {
            t.group == Some(group)
                && tab.is_none_or(|id| t.id == id)
                && tmux::split_title(t.title()).0.is_some()
        }) {
            self.panel
                .report_error("Remove ' :: ' from the tab title before ungrouping.".into());
            return false;
        }
        true
    }

    fn regroup_tmux(&mut self, id: TabGroupId, name: Option<&str>) {
        if name.is_none() && !self.can_ungroup_tmux(id, None) {
            return;
        }
        let members: Vec<_> = self
            .tabs
            .iter()
            .filter(|t| t.group == Some(id))
            .map(|t| (t.id, t.title().to_owned()))
            .collect();
        for (id, title) in members {
            if !self.rename_tmux_window(id, name, &title) {
                break;
            }
        }
    }
    fn select(&mut self, id: u64) {
        self.link = Default::default();
        self.find = None;
        let Some(i) = self.index(id) else { return };
        if let Some(g) = self.tabs[i].group.and_then(|g| self.group_mut(g)) {
            g.collapsed = false;
        }
        self.active = id;
        self.grid_pressed = None;
        self.resizing = None;
        self.panel.cancel();
        self.marked.clear();
        self.panel.reveal(id);
    }

    fn choose_tab(&mut self, id: u64) {
        if self.index(id).is_some()
            && (self.tmux.is_none() || self.control_tmux(|commands| commands.select(id, None)))
        {
            if let Some(workspace) = self.workspace_id() {
                self.panel.reveal_workspace(workspace);
            }
            self.select(id);
        }
    }

    fn focus_pane(&mut self, index: usize, id: u64) -> bool {
        let window = self.tabs[index].id;
        if self.tmux.is_some() && !self.control_tmux(|commands| commands.select(window, Some(id))) {
            return false;
        }
        self.tabs[index].focused = id;
        true
    }

    fn drop_terminal_files(&mut self, id: u64, paths: &[String], ctx: &mut ViewContext<Self>) {
        if self.panel.menu.is_some() {
            return;
        }
        let Some(index) = self.index(self.active) else {
            return;
        };
        let Some(pane) = self.tabs[index].panes.iter().find(|pane| pane.id == id) else {
            return;
        };
        if pane.session.remote {
            let Some(workspace) = self.workspace_id() else {
                self.panel
                    .report_error("An active SSH workspace is required to upload files.".into());
                return;
            };
            self.begin_drop_upload(workspace, self.tmux.is_some().then_some(id), paths, ctx);
            return;
        }
        let text = match terminal::dropped_paths_text(paths) {
            Ok(text) => text,
            Err(error) => {
                self.panel.report_error(error.to_string());
                return;
            }
        };
        if self.tabs[index].focused != id && !self.focus_pane(index, id) {
            return;
        }
        self.find = None;
        self.marked.clear();
        self.link = Default::default();
        self.tabs[index].pane(id).session.paste(text);
    }

    fn launch(&mut self, request: Launch, ctx: &mut ViewContext<Self>) {
        let Some(id) = self.workspace_id() else {
            return;
        };
        let config = self.panel.config(id);
        let directory = config.working_directory.clone();
        if config.ssh.is_none()
            && should_inherit_current_directory(&request, directory.as_deref())
            && let Some(path) = self
                .current_pane()
                .and_then(|t| t.session.directory().or_else(|| t.directory.clone()))
        {
            self.open_terminal(request, None, Some(path), None);
            return;
        }
        let Some(path) = directory
            .as_ref()
            .filter(|p| !matches!(p.as_str(), "~" | "~/"))
        else {
            self.launch_checked(request, directory, ctx);
            return;
        };
        let remote = match self.panel.transport(id) {
            Ok(remote) => remote,
            Err(error) => {
                self.panel.report_workspace_error(id, error.into());
                return;
            }
        };
        let host = config.ssh.as_ref().map_or("Local", |ssh| ssh.host.as_str());
        let description = format!("{host} · {path}");
        let token = uuid::Uuid::new_v4();
        self.panel.menu = Some(Menu::CheckingDirectory(token));
        self.panel.session_error = None;
        let checked_path = path.clone();
        let open_name = match &request {
            Launch::Tmux(tmux::Target::Open(name)) => Some(name.clone()),
            _ => None,
        };
        ctx.spawn(
            async move {
                if let Some(remote) = remote {
                    remote.check_directory(&checked_path)
                } else {
                    let result = workspace::check_local_directory(&checked_path);
                    // CLI --tmux can still attach when the configured start path disappeared.
                    if result.is_err()
                        && let Some(name) = open_name
                        && tmux::list_sessions(&id.socket(), None)?
                            .iter()
                            .any(|(_, existing)| *existing == name)
                    {
                        return Ok(());
                    }
                    result
                }
            },
            move |view, result, ctx| {
                if !matches!(view.panel.menu, Some(Menu::CheckingDirectory(t)) if t == token)
                    || view.workspace_id() != Some(id)
                {
                    return;
                }
                match result {
                    Ok(()) => {
                        view.panel.cancel();
                        view.launch_checked(request, directory, ctx);
                    }
                    Err(error) => {
                        view.panel.menu = Some(Menu::DirectoryError(id));
                        view.panel.session_error = Some(format!("{description}\n{error:#}"));
                        view.panel.retry = Some(request);
                    }
                }
                ctx.notify();
            },
        );
    }

    fn launch_checked(
        &mut self,
        request: Launch,
        directory: Option<String>,
        ctx: &mut ViewContext<Self>,
    ) {
        if let Launch::Tmux(target) = request {
            self.connect_tmux(target, directory, ctx);
            return;
        }
        if let Launch::Managed { target, tabs } = request {
            let mut tabs = tabs.into_iter();
            if let Some(target) = target {
                let initial_directory = if matches!(target, tmux::Target::Managed { .. }) {
                    tabs.next();
                    directory.clone()
                } else {
                    None
                };
                if !self.connect_tmux(target, initial_directory, ctx) {
                    return;
                }
            }
            let (Some(tmux), Some(source)) = (&mut self.tmux, self.source) else {
                self.panel
                    .report_error("The tmux connection is no longer available.".into());
                return;
            };
            if tmux.session.is_none()
                && tmux.launch_retry.is_none()
                && let Some(name) = tabs.as_slice().first()
            {
                tmux.launch_retry = Some(Action::NewTerminal(source.workspace, name.clone()));
            }
            self.panel.reveal_workspace(source.workspace);
            for name in tabs {
                self.add_tmux_tab(name.as_deref(), directory.as_deref());
            }
            return;
        }
        let Some(id) = self.workspace_id() else {
            return;
        };
        if self.panel.is_remote(id) {
            self.open_terminal(request, None, None, directory.as_deref());
        } else {
            match workspace::local_directory(directory.as_deref()) {
                Ok(path) => self.open_terminal(request, None, Some(path), None),
                Err(err) => self.panel.report_workspace_error(id, err.to_string()),
            }
        }
    }

    fn start_pane(
        &mut self,
        shell: Option<tty::Shell>,
        working_directory: Option<PathBuf>,
        remote_path: Option<&str>,
    ) -> Option<Pane> {
        let remote = match self.panel.transport(self.workspace_id()?) {
            Ok(remote) => remote,
            Err(err) => {
                self.panel.report_error(err.into());
                return None;
            }
        };
        let id = self.next;
        let explicit_command = shell.is_some();
        let size = self.current_pane().map_or_else(
            || {
                let [w, h] = self.prefs.window_size;
                let [cw, ch] = self.prefs.cell;
                let columns =
                    (f32::from(w) - sidebar::DEFAULT_WIDTH - SIDEBAR_PANE_PADDING - PANE_PADDING)
                        / f32::from(cw);
                let lines = (f32::from(h) - TITLE_HEIGHT - 2. * PANE_PADDING) / f32::from(ch);
                GridSize(
                    (columns as usize).max(2),
                    (lines as usize).max(1),
                    self.prefs.cell,
                )
            },
            |t| t.session.size.get(),
        );
        let mut options = tty::Options {
            working_directory: working_directory.clone(),
            shell,
            ..Default::default()
        };
        if let Some(transport) = &remote {
            options.shell = Some(tty::Shell::new(
                "/usr/bin/ssh".into(),
                transport.shell_args(remote_path),
            ));
        } else if let Err(err) = self.prefs.apply_shell(&mut options) {
            self.panel
                .report_error(format!("{err}. Using system shell. Open Settings to fix."));
        }
        if remote.is_none() && !explicit_command {
            options.env.extend(self.shell_decoration_env(options.shell.as_ref()));
        }
        let tx = self.workspaces[&self.workspace_id()?].tx.clone();
        let session = match Session::start(id, tx, size, options) {
            Ok(mut session) => {
                session.remote = remote.is_some();
                Rc::new(session)
            }
            Err(err) => {
                self.panel
                    .report_error(format!("Cannot open terminal: {err}"));
                return None;
            }
        };
        self.next += 1;
        Some(Pane {
            zoom: None,
            zoom_remainder: 0.,
            explicit_command,
            id,
            session,
            title: "Terminal".into(),
            directory: working_directory,
            branch: None,
            branch_check: None,
            mouse: Default::default(),
            pointer: Default::default(),
            command_hover: Default::default(),
        })
    }
    fn add(&mut self, shell: Option<tty::Shell>, ctx: &mut ViewContext<Self>) {
        if shell.is_some() {
            self.open_terminal(
                Launch::PlainTabs(vec![None]),
                shell,
                std::env::var_os("HOME").map(PathBuf::from),
                None,
            );
        } else if self.persistent
            && !self.hold
            && self.tmux.is_none()
            && self.tabs.is_empty()
            && let Some(id) = self.workspace_id()
        {
            self.new_terminal(id, None, ctx);
        } else {
            self.add_tab(None, ctx);
        }
    }

    fn add_tab(&mut self, name: Option<&str>, ctx: &mut ViewContext<Self>) {
        let Some(workspace) = self.workspace_id() else {
            self.panel.new_workspace();
            return;
        };
        self.panel.reveal_workspace(workspace);
        if self.managed_session() || self.starting_managed_session() {
            self.launch(
                Launch::Managed {
                    target: None,
                    tabs: vec![name.map(str::to_owned)],
                },
                ctx,
            );
        } else if self.tmux.is_some() {
            self.add_tmux_tab(name, None);
        } else {
            self.launch(Launch::PlainTabs(vec![name.map(str::to_owned)]), ctx);
        }
    }

    fn add_tmux_tab(&mut self, name: Option<&str>, directory: Option<&str>) {
        let tab = self.current();
        let grouped;
        let name = match (name, tab.and_then(|tab| self.group_name(tab.group))) {
            (Some(name), Some(group)) if tmux::split_title(name).0.is_none() => {
                grouped = format!("{group}{}{name}", tmux::GROUP_SEPARATOR);
                Some(grouped.as_str())
            }
            _ => name,
        };
        self.tmux_create(tmux::new_window(
            tab.map(|tab| (tab.id, tab.focused)),
            name,
            directory,
        ));
    }

    fn open_terminal(
        &mut self,
        request: Launch,
        shell: Option<tty::Shell>,
        local: Option<PathBuf>,
        remote: Option<&str>,
    ) {
        match request {
            Launch::PlainTabs(names) => {
                let mut shell = shell;
                for name in names {
                    let Some(pane) = self.start_pane(shell.take(), local.clone(), remote) else {
                        return;
                    };
                    self.insert_plain_tab(name, pane);
                }
            }
            Launch::Split(direction) => {
                let Some(pane) = self.start_pane(shell, local, remote) else {
                    return;
                };
                if let Some(i) = self.index(self.active) {
                    self.tabs[i].insert_pane(pane, direction);
                    self.select(self.active);
                }
            }
            Launch::Tmux(_) | Launch::Managed { .. } => unreachable!(),
        }
    }

    fn insert_plain_tab(&mut self, name: Option<String>, pane: Pane) {
        if let Some(id) = self.workspace_id() {
            self.workspaces.get_mut(&id).unwrap().restore_unavailable = false;
        }
        let id = pane.id;
        let group = self.current().and_then(|t| t.group);
        let index = self.index(self.active).map_or(0, |i| i + 1);
        self.tabs.insert(
            index,
            Tab {
                bell: Default::default(),
                pane_list: self.panel.pane_list(),
                id,
                root: PaneNode::Leaf(id),
                tmux_layout: None,
                tmux_title: None,
                focused: id,
                panes: vec![pane],
                name,
                group,
                mouse: Default::default(),
                drag: Default::default(),
            },
        );
        self.select(id);
    }
    fn split(&mut self, direction: Direction, ctx: &mut ViewContext<Self>) {
        let Some(i) = self.index(self.active) else {
            return;
        };
        self.panel.cancel();
        if self.tmux.is_some() {
            let axis = match direction {
                Direction::Left | Direction::Right => "-h",
                Direction::Up | Direction::Down => "-v",
            };
            let before = if matches!(direction, Direction::Left | Direction::Up) {
                " -b"
            } else {
                ""
            };
            // Named sessions follow tmux's active pane, including queued prefix keys.
            let target = if self.managed_session() {
                format!("%{}", self.tabs[i].focused)
            } else {
                format!("@{}", self.tabs[i].id)
            };
            self.tmux_create(format!(
                "split-window {axis}{before} -t {target} -c '#{{pane_current_path}}' -P -F '#{{window_id}} #{{pane_id}}'"
            ));
            return;
        }
        self.launch(Launch::Split(direction), ctx);
    }
    fn close_pane(&mut self, id: u64, ctx: &mut ViewContext<Self>, foreground: bool) {
        if foreground && self.current_pane().is_some_and(|p| p.id == id) {
            self.find = None;
        }
        if foreground && self.link.hit.as_ref().is_some_and(|hit| hit.pane == id) {
            self.link = Default::default();
        }
        let Some(i) = self.owner(id) else { return };
        if self.tabs[i].panes.len() == 1 {
            self.close(self.tabs[i].id, ctx, foreground);
            return;
        }
        let tab = &mut self.tabs[i];
        let focused = tab.focused == id;
        tab.bell.clear();
        tab.remove_pane(id);
        if foreground && tab.id == self.active {
            self.panel.cancel();
            self.resizing = None;
            if focused {
                self.marked.clear();
                self.grid_pressed = None;
            }
        }
    }
    fn prune(&mut self) {
        self.groups
            .retain(|g| self.tabs.iter().any(|t| t.group == Some(g.data.id)));
    }
    fn close(&mut self, id: u64, ctx: &mut ViewContext<Self>, foreground: bool) {
        let Some(i) = self.index(id) else { return };
        self.tabs.remove(i);
        self.prune();
        if !foreground {
            if self.active == id {
                self.active = self
                    .tabs
                    .get(i.min(self.tabs.len().saturating_sub(1)))
                    .map_or(0, |tab| tab.id);
            }
            return;
        }
        self.panel.cancel();
        if self.tabs.is_empty() {
            self.link = Default::default();
            if self.persistent {
                self.active = 0;
                self.grid_pressed = None;
                self.marked.clear();
                self.resizing = None;
            } else if ctx.window_ids().count() == 1 {
                ctx.terminate_app(TerminationMode::Cancellable, None);
            } else {
                ctx.close_window();
            }
        } else if self.active == id {
            self.select(self.tabs[i.min(self.tabs.len() - 1)].id);
        }
    }
    fn move_tab(&mut self, id: u64, target: Target) {
        let Some(from) = self.index(id) else { return };
        let (at, group) = match target {
            Target::Tab(other) => {
                let Some(i) = self.index(other) else { return };
                (i + usize::from(from < i), self.tabs[i].group)
            }
            Target::Group(g) => {
                let Some(i) = self.tabs.iter().rposition(|t| t.group == Some(g)) else {
                    return;
                };
                (i + 1, Some(g))
            }
            Target::End => (self.tabs.len(), None),
        };
        if self.tmux.is_some()
            && group.is_none()
            && let Some(old) = self.tabs[from].group
            && !self.can_ungroup_tmux(old, Some(id))
        {
            return;
        }
        let mut tab = self.tabs.remove(from);
        if self.tmux.is_some() && tab.group != group {
            let name = self.group_name(group).map(str::to_owned);
            if !self.rename_tmux_window(id, name.as_deref(), tab.title()) {
                self.tabs.insert(from, tab);
                return;
            }
        }
        tab.group = group;
        self.tabs.insert(at - usize::from(from < at), tab);
        self.prune();
        self.choose_tab(id);
    }
    fn on_event(&mut self, id: u64, event: Event, ctx: &mut ViewContext<Self>, foreground: bool) {
        let Some(i) = self.owner(id) else { return };
        let visible = foreground && self.tabs[i].id == self.active;
        let tab = self.tabs[i].panes.iter_mut().find(|p| p.id == id).unwrap();
        match event {
            Event::Wakeup => {
                if visible
                    && let Some(hit) = &self.link.hit
                    && (hit.valid || !hit.is_openable())
                    && hit.pane == id
                    && !hit.unchanged(&tab.session)
                {
                    self.link.invalidate();
                    ctx.notify();
                }
                let mut directory_changed = false;
                if let Some(cwd) = tab.session.directory()
                    && tab.directory.as_ref() != Some(&cwd)
                {
                    tab.directory = Some(cwd);
                    tab.branch = None;
                    tab.branch_check = None;
                    directory_changed = true;
                } else if !visible {
                    return;
                }
                if foreground && self.panel.needs_branch() {
                    tab.refresh_branch(ctx);
                }
                // Grid reads live PTY content during layout; reuse the existing view tree.
                if visible
                    && !directory_changed
                    && !(self.prefs.command_decorations && tab.command_hover.get().is_some())
                    && let Some(window) = ctx.windows().platform_window(ctx.window_id())
                {
                    window.as_ctx().request_redraw();
                    return;
                }
            }
            Event::Title(title) => tab.title = title,
            Event::ResetTitle => tab.title = "Terminal".into(),
            // tmux answers application terminal queries itself.
            Event::PtyWrite(text) if !tab.session.is_tmux() => tab.session.write(text),
            Event::ColorRequest(n, fmt) if !tab.session.is_tmux() => {
                tab.session.write(fmt(grid::palette(self.colors, n)))
            }
            Event::TextAreaSizeRequest(fmt) if !tab.session.is_tmux() => {
                tab.session.write(fmt(tab.session.size.get().window()))
            }
            Event::Exit if self.hold && !tab.session.is_tmux() && id == 1 => {
                tab.session.grid.lock().abandon_command();
                tab.title = "Exited".into();
            }
            Event::Exit => self.close_pane(id, ctx, foreground),
            _ => return,
        }
        ctx.notify();
    }
    fn search_output(&mut self, advance: bool, forward: bool) {
        if let Some(session) = self.current_pane().map(|p| p.session.clone())
            && let Some(find) = &mut self.find
        {
            find.search(&session, advance, forward);
        }
    }

    fn close_find(&mut self) {
        self.find = None;
        self.marked.clear();
    }

    fn can_hint(&self) -> bool {
        self.panel.menu.is_none()
            && self.panel.picker.is_none()
            && self.panel.current_error().is_none()
            && self.panel.edit.is_none()
            && self.find.is_none()
            && self.marked.is_empty()
    }

    fn recording_shortcut(&self) -> bool {
        matches!(self.panel.menu, Some(Menu::Settings))
            && matches!(self.settings.edit, Some((settings::Field::HintShortcut, _)))
    }

    fn active_input(&mut self) -> Option<&mut Input> {
        if matches!(self.panel.menu, Some(Menu::Confirm(..))) {
            None
        } else if self.panel.picker.is_some() {
            self.panel.picker.as_mut()?.input()
        } else if self.panel.naming() {
            Some(self.panel.form_input_mut(self.panel.field))
        } else if matches!(self.panel.menu, Some(Menu::Settings)) {
            self.settings.edit.as_mut().map(|(_, input)| input)
        } else if self.panel.menu.is_none() {
            if let Some(find) = &mut self.find {
                Some(&mut find.query)
            } else {
                self.panel.input()
            }
        } else {
            None
        }
    }

    fn input_key(&mut self, k: &Keystroke, key: &str, ctx: &mut ViewContext<Self>) -> bool {
        let naming = self.panel.picker.is_none() && self.panel.naming();
        let directory = naming && self.panel.field == FormField::Directory;
        let settings = matches!(self.panel.menu, Some(Menu::Settings));
        let finding = self.find.is_some() && self.panel.menu.is_none();
        let Some(input) = self.active_input() else {
            return false;
        };
        let command = shortcuts::is_text_shortcut(k);
        let changed = match key {
            "a" if command => {
                input.select_all();
                false
            }
            "c" if command => {
                if !finding || input.has_selection() {
                    copy_text(ctx, input.selected_or_all());
                } else if let Some(text) = self
                    .current_pane()
                    .and_then(|pane| pane.session.grid.lock().selection_to_string())
                {
                    copy_text(ctx, &text);
                }
                return true;
            }
            "x" if command => {
                if !input.has_selection() {
                    return true;
                }
                copy_text(ctx, input.selected_or_all());
                input.insert("")
            }
            "v" if command => {
                let clipboard = ctx.clipboard().read();
                let text = if directory {
                    clipboard.plain_text.trim_end_matches(['\r', '\n'])
                } else if naming || settings {
                    clipboard.plain_text.trim()
                } else {
                    &clipboard.plain_text
                };
                !text.is_empty() && input.insert(text)
            }
            "backspace" | "delete" => input.delete(key == "backspace"),
            key => {
                let key = match key {
                    "left" if k.cmd => "home",
                    "right" if k.cmd => "end",
                    _ => key,
                };
                if !input.navigate(key, k.shift) {
                    return false;
                }
                false
            }
        };
        self.marked.clear();
        if changed {
            if naming {
                self.panel.field_changed();
            } else if finding {
                self.search_output(false, false);
            }
        }
        true
    }

    fn key(&mut self, k: &Keystroke, sequence: Option<&String>, ctx: &mut ViewContext<Self>) {
        let tmux_prefix = std::mem::take(&mut self.tmux_prefix);
        if self.recording_shortcut() {
            if k.key == "escape" {
                self.settings.edit = None;
                self.settings.error = None;
            } else {
                match hints::Shortcut::try_from(k.clone()) {
                    Ok(hint_shortcut) => self.save_preferences(
                        Preferences {
                            hint_shortcut,
                            ..self.prefs.clone()
                        },
                        ctx,
                    ),
                    Err(error) => self.settings.error = Some(error.into()),
                }
            }
            return;
        }
        if self.prefs.hint_shortcut.matches(k) {
            if self.hints.take().is_none() && self.can_hint() {
                self.hints = hints::Mode::new(&self.hint_targets.borrow());
            }
            return;
        }
        if let Some(mode) = &mut self.hints {
            if k.key == "escape" {
                self.hints = None;
            } else {
                let target = mode.key(k, &self.hint_targets.borrow());
                if let Some(target) = target {
                    self.hints = None;
                    self.handle_action(&target.action(self), ctx);
                }
            }
            return;
        }
        let shortcut = is_app_shortcut(k);
        let key = k.key.to_ascii_lowercase();
        if self.input_key(k, &key, ctx) {
            return;
        }
        let secondary = if cfg!(target_os = "macos") {
            k.shift
        } else {
            k.alt
        };
        if self.panel.naming() {
            match key.as_str() {
                "escape" => {
                    self.marked.clear();
                    self.panel.cancel();
                }
                "enter" | "numpadenter" => self.submit_name(ctx),
                "tab" => {
                    self.marked.clear();
                    self.panel.next_field(k.shift);
                }
                _ => (),
            }
            return;
        }
        if matches!(
            self.panel.menu,
            Some(Menu::CheckingDirectory(_) | Menu::DirectoryError(_))
        ) {
            if key == "escape" {
                self.panel.cancel();
            }
            return;
        }
        if matches!(self.panel.menu, Some(Menu::Confirm(..))) {
            if k.key == "escape" || k.key == "enter" {
                self.panel.cancel();
            }
            return;
        }
        if shortcut && key == "," {
            self.find = None;
            self.show_settings();
            return;
        }
        if matches!(self.panel.menu, Some(Menu::Settings)) {
            match key.as_str() {
                "escape" if self.settings.choosing_font => self.toggle_fonts(),
                "escape" => {
                    self.marked.clear();
                    self.settings.error = None;
                    if self.settings.edit.take().is_none() {
                        self.panel.cancel();
                    }
                }
                "enter" | "numpadenter" => self.submit_setting(ctx),
                "q" if shortcut => ctx.terminate_app(TerminationMode::Cancellable, None),
                _ => (),
            }
            return;
        }
        if self.panel.menu.take().is_some() && !shortcut {
            return;
        }
        if shortcut && key == "f" {
            self.panel.cancel();
            self.marked.clear();
            self.find = Some(Default::default());
            return;
        }
        if self.find.is_some() {
            match key.as_str() {
                "escape" => {
                    self.close_find();
                    return;
                }
                "enter" | "numpadenter" => {
                    self.search_output(true, !k.shift);
                    return;
                }
                "g" if shortcut => {
                    self.search_output(true, !secondary);
                    return;
                }
                _ if !shortcut => return,
                _ => (),
            }
        }
        if self.tmux.is_some()
            && self.panel.edit.is_none()
            && self.find.is_none()
            && let Some((id, pane)) = self.current().map(|tab| (tab.id, tab.focused))
            && !k.cmd
            && !k.alt
            && !k.meta
        {
            let prefix_key = k.ctrl && !k.shift && k.key == "b";
            if tmux_prefix
                && !k.ctrl
                && let Some(direction) = tmux_split_direction(&k.key)
            {
                self.split(direction, ctx);
                return;
            }
            if tmux_prefix && !k.ctrl && !k.shift {
                let direction = match k.key.as_str() {
                    "left" => "-L",
                    "right" => "-R",
                    "up" => "-U",
                    "down" => "-D",
                    "escape" => return,
                    _ => "",
                };
                if !direction.is_empty() {
                    if self.managed_session() {
                        self.control_tmux(|commands| commands.navigate(id, pane, direction));
                    } else {
                        self.tmux_command(format!("select-pane -t @{id} {direction}"));
                    }
                    return;
                }
            } else if prefix_key && !tmux_prefix {
                self.tmux_prefix = true;
                return;
            }
        }
        if shortcut {
            match key.as_str() {
                "q" => ctx.terminate_app(TerminationMode::Cancellable, None),
                "n" => open(ctx, None, false),
                "t" => self.handle_action(&Action::Add, ctx),
                "d" => self.split(
                    if secondary {
                        Direction::Down
                    } else {
                        Direction::Right
                    },
                    ctx,
                ),
                "w" => {
                    if let Some(pane) = self.current_pane() {
                        self.request_close(workspace::Close::Pane(pane.id), ctx);
                    }
                }
                "b" if k.shift => self.toggle(),
                "c" => {
                    if let Some(text) = self
                        .current_pane()
                        .and_then(|t| t.session.grid.lock().selection_to_string())
                    {
                        ctx.clipboard().write(ClipboardContent {
                            plain_text: text,
                            ..Default::default()
                        });
                    }
                }
                "v" => {
                    let text = ctx.clipboard().read().plain_text;
                    if let Some(t) = self.current_pane() {
                        t.session.paste(text);
                    }
                }
                key if !self.tabs.is_empty() => {
                    let n = self.tabs.len();
                    let i = self.index(self.active).unwrap();
                    let index = match key {
                        "[" | "{" if k.shift => (i + n - 1) % n,
                        "]" | "}" if k.shift => (i + 1) % n,
                        "9" => n - 1,
                        _ => match key.parse::<usize>() {
                            Ok(v @ 1..=8) if v <= n => v - 1,
                            _ => return,
                        },
                    };
                    self.choose_tab(self.tabs[index].id);
                }
                _ => (),
            }
        } else if self.panel.edit.is_some() {
            match k.key.as_str() {
                "escape" => {
                    self.marked.clear();
                    self.panel.cancel();
                }
                "enter" | "numpadenter" => self.commit(ctx),
                _ => (),
            }
        } else if let Some(t) = self.current_pane()
            && !k.cmd
            && let Some(text) = sequence
        {
            t.session.input(text.clone());
        }
    }
    fn toggle(&mut self) {
        self.panel.hidden = !self.panel.hidden;
        self.panel.cancel();
        self.panel.reveal(self.active);
    }
}

const PANE_PADDING: f32 = 12.;
const SIDEBAR_PANE_PADDING: f32 = 16.;
const TERMINAL_FRAME_INSET: f32 = 8.;
// Leave room for the native macOS window controls.
const TITLE_HEIGHT: f32 = if cfg!(target_os = "macos") { 28. } else { 0. };

fn schedule_clock_tick(ctx: &mut ViewContext<Workspace>) {
    let delay = 60_000 - chrono::Utc::now().timestamp_millis().rem_euclid(60_000);
    ctx.spawn(
        warpui::r#async::Timer::after(std::time::Duration::from_millis(delay as u64)),
        |view, _, ctx| {
            if !view.panel.hidden {
                ctx.notify();
            }
            schedule_clock_tick(ctx);
        },
    );
}

impl Entity for Workspace {
    type Event = ();
}
impl View for Workspace {
    fn ui_name() -> &'static str {
        "Workspace"
    }
    fn active_cursor_position(&self, _: &ViewContext<Self>) -> Option<CursorInfo> {
        Some(CursorInfo {
            position: self.cursor.get(),
            font_size: self
                .current_pane()
                .and_then(|pane| pane.zoom)
                .map_or(self.prefs.font_size, |(size, _)| size)
                .into(),
        })
    }
    fn render(&self, ctx: &AppContext) -> Box<dyn Element> {
        let update = &updates::Checker::as_ref(ctx).status;
        let mut row = Flex::row().with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        row.add_child(self.sidebar(matches!(update, updates::Status::Available { .. })));
        let mut right = Flex::column().with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        if let Some(id) = self.panel.fallback_notice
            && self.workspace_id() == Some(id)
        {
            right.add_child(
                warpui::elements::Text::new(
                    if self.panel.is_remote(id) {
                        "Remote tmux not found. This shell won't persist. Install tmux on the remote host."
                    } else {
                        "Local tmux not found. This shell won't persist. Install tmux on this computer."
                    },
                    self.ui,
                    13.,
                )
                .with_color(self.colors.fg)
                .finish(),
            );
        }
        if let Some(t) = self.current() {
            let root = t.root.render(t, self, TERMINAL_FRAME_INSET);
            let root = if let Some(tmux) = &self.tmux {
                grid::TmuxViewport {
                    child: root,
                    commands: tmux.client.commands(),
                    window: t.id,
                    cell: self.prefs.cell,
                    last_size: tmux.viewport.clone(),
                }
                .finish()
            } else {
                root
            };
            right.add_child(Expanded::new(1., root).finish());
        } else if self.tmux.is_none() && self.persistent {
            right.add_child(Expanded::new(1., self.empty_workspace()).finish());
        }
        // Split the existing grid inset between the frame and its outer margin.
        let inset = TERMINAL_FRAME_INSET;
        let left = if self.panel.hidden {
            PANE_PADDING
        } else {
            SIDEBAR_PANE_PADDING
        };
        let terminal = sidebar::region_frame(self.colors, right.finish(), inset)
            .with_uniform_margin(PANE_PADDING - inset)
            .with_margin_left(left - inset)
            .finish();
        row.add_child(Expanded::new(1., terminal).finish());
        let content = Container::new(row.finish())
            .with_padding_top(TITLE_HEIGHT)
            .with_background_color(self.colors.bg)
            .finish();
        let content = EventHandler::new(content)
            .with_always_handle()
            .on_mouse_dragged(move |ctx, _, pos| {
                ctx.dispatch_typed_action(Action::Resize(Some(pos)));
                DispatchEventResult::PropagateToParent
            })
            .on_left_mouse_up(move |ctx, _, _| {
                ctx.dispatch_typed_action(Action::Resize(None));
                DispatchEventResult::PropagateToParent
            })
            .finish();
        let content = self.with_menu(content, update);
        grid::WorkspaceInput {
            child: content,
            empty: self.current().is_none(),
            hinting: self.hints.is_some() && self.can_hint(),
            recording_shortcut: self.recording_shortcut(),
            hint_shortcut: self.prefs.hint_shortcut.clone(),
            hint_targets: self.hint_targets.clone(),
        }
        .finish()
    }
}

impl TypedActionView for Workspace {
    type Action = Action;
    fn handle_action(&mut self, action: &Action, ctx: &mut ViewContext<Self>) {
        if let Action::HoverLink(id, hit) = action {
            if self.panel.picker.is_none() {
                self.hover_link(*id, hit.as_ref(), ctx);
            }
            return;
        }
        if self.hints.is_some() && !self.can_hint() {
            self.hints = None;
        }
        let retrying_ssh = self.panel.current_error().is_some()
            && matches!(action, Action::SelectWorkspace(_));
        if let Some(message) = self.panel.current_error() {
            match action {
                Action::NewTerminal(..)
                | Action::PlainTerminal(..)
                | Action::RetryRestore(..)
                | Action::SelectWorkspace(..) => {
                    self.panel.dismiss_error();
                }
                Action::Key(key, _)
                    if is_app_shortcut(key) && key.key.eq_ignore_ascii_case("c") =>
                {
                    copy_text(
                        ctx,
                        self.panel.selected_error_text.as_deref().unwrap_or(message),
                    );
                    return;
                }
                Action::Key(key, _)
                    if !matches!(key.key.as_str(), "escape" | "enter" | "numpadenter") =>
                {
                    return;
                }
                Action::Dismiss | Action::Key(..) => {
                    self.panel.dismiss_error();
                    ctx.notify();
                    return;
                }
                Action::Text(_)
                | Action::Marked(..)
                | Action::InputPointer(..)
                | Action::DropTerminalFiles(..)
                | Action::Mouse(..)
                | Action::ZoomPane(..) => {
                    return;
                }
                _ => {}
            }
        }
        if self.panel.picker.is_some()
            && !retrying_ssh
            && !matches!(self.panel.menu, Some(Menu::Confirm(..)))
        {
            match action {
                Action::Key(key, _) => {
                    if !self.input_key(key, &key.key.to_ascii_lowercase(), ctx) {
                        self.picker_key(key, ctx);
                    }
                }
                Action::InputPointer(_, pointer) => {
                    self.panel.picker.as_mut().unwrap().point_input(*pointer);
                    self.marked.clear();
                }
                Action::Text(text) => {
                    if let Some(input) = self.active_input() {
                        input.insert(text);
                        self.marked.clear();
                    }
                }
                Action::Marked(text, caret) if self.active_input().is_some() => {
                    self.marked.clone_from(text);
                    self.marked_caret = *caret;
                }
                Action::CopyText(text) => copy_text(ctx, text),
                Action::Picker(action) => self.picker_action(action, ctx),
                Action::Dismiss => self.picker_action(&picker::Action::Dismiss, ctx),
                _ => return,
            }
            ctx.notify();
            return;
        }
        if self.await_ssh(action, ctx) {
            ctx.notify();
            return;
        }
        if !matches!(
            action,
            Action::Key(..) | Action::Marked(..) | Action::Text(..)
        ) {
            self.tmux_prefix = false;
        }
        match *action {
            Action::CopyText(ref text) => copy_text(ctx, text),
            Action::CopyRemotePath(ref path) => {
                copy_text(ctx, path);
                self.panel.cancel();
            }
            Action::FindMatch { forward } => self.search_output(true, forward),
            Action::CloseFind => self.close_find(),
            Action::SelectErrorText(ref selection) => {
                self.panel.selected_error_text = selection.clone().filter(|s| !s.is_empty());
            }
            Action::WorkspaceType(remote) => {
                self.marked.clear();
                self.panel.set_remote(remote);
            }
            Action::BrowseDirectory => {
                self.marked.clear();
                self.panel.select_field(FormField::Directory);
                self.browse_directory(ctx);
            }
            Action::TransferFile {
                workspace,
                direction,
                ref preset,
                upload_pane,
            } => {
                self.begin_transfer(workspace, direction, preset.as_ref(), upload_pane, ctx);
            }
            Action::OpenInHome => {
                if let Some(request) = self.panel.retry.take() {
                    self.panel.cancel();
                    self.launch_checked(request, Some("~".into()), ctx);
                }
            }
            Action::DropDirectory(ref paths) => {
                self.marked.clear();
                self.panel.drop_directory(paths);
            }
            Action::DropTerminalFiles(id, ref paths) => self.drop_terminal_files(id, paths, ctx),
            Action::InputPointer(field, pointer) => {
                if let Some(field) = field {
                    if !self.panel.naming() {
                        return;
                    }
                    if matches!(pointer, input::Pointer::Press(..)) {
                        self.panel.select_field(field);
                    }
                }
                if let Some(input) = self.active_input() {
                    input.pointer(pointer);
                    self.marked.clear();
                }
            }
            Action::ToggleWorkspace(id) => self.toggle_workspace(id, ctx),
            Action::ToggleWindows(source) => {
                self.in_source(source, |view, _| {
                    if let Some(tmux) = &mut view.tmux {
                        tmux.window_list.collapsed = tmux.window_list.expanded(&view.panel);
                    }
                });
                self.panel.cancel();
            }
            Action::TogglePanes(source, id) => {
                self.in_source(source, |view, _| {
                    if let Some(index) = view.index(id) {
                        let list = &mut view.tabs[index].pane_list;
                        list.collapsed = list.expanded(&view.panel);
                    }
                });
                self.panel.cancel();
            }
            Action::DeleteWorkspace(id) => self.delete_workspace(id, ctx),
            Action::MoveWorkspace(id, neighbor) => self.move_workspace(id, neighbor, ctx),
            Action::MoveSession(id, session, neighbor) => {
                self.move_session(id, session, neighbor, ctx)
            }
            Action::SwapTerminals(tab, neighbor) => {
                if self.tmux.is_none()
                    && let (Some(from), Some(to)) = (self.index(tab), self.index(neighbor))
                    && self.tabs[from].group == self.tabs[to].group
                {
                    self.tabs.swap(from, to);
                }
                self.panel.cancel();
            }
            Action::SelectWorkspace(id) => {
                self.select_workspace(id, ctx);
                if self.restore_pending(id)
                    && let Some((_, name)) = &self.deferred_restore
                {
                    self.switch_tmux(tmux::Target::Restore(name.clone()), ctx);
                }
            }
            Action::ForSource(source, ref action) => {
                if matches!(**action, Action::Click(Target::Group(_))) {
                    self.in_source(source, |view, _| view.panel_action(action));
                    ctx.notify();
                    return;
                }
                if source.connection == 0 {
                    self.select_workspace(source.workspace, ctx);
                    self.switch_local();
                } else if self.source != Some(source) {
                    let Some(state) = self.parked.remove(&source) else {
                        return;
                    };
                    self.switch_terminal(source, state);
                }
                self.handle_action(action, ctx);
                return;
            }
            Action::Menu(menu @ (Menu::Workspace(id, _) | Menu::WorkspaceAdd(id, _))) => {
                self.find = None;
                self.marked.clear();
                self.panel.cancel();
                self.panel.session_error = None;
                self.panel.menu = Some(menu);
                self.refresh_sessions(id, ctx);
            }
            Action::Menu(Menu::NewWorkspace) => {
                self.find = None;
                self.marked.clear();
                self.panel.new_workspace();
            }
            Action::Menu(menu @ (Menu::EditWorkspace(id) | Menu::ChangeDirectory(id))) => {
                self.find = None;
                self.marked.clear();
                self.panel.edit_workspace(menu, id);
            }
            Action::Menu(menu @ (Menu::NewTmux(_) | Menu::NameTab(_))) => {
                self.panel.cancel();
                self.find = None;
                self.marked.clear();
                *self.panel.form_input_mut(FormField::Name) = Input::default();
                self.panel.session_error = None;
                self.panel.menu = Some(menu);
            }
            Action::SubmitName => self.submit_name(ctx),
            Action::OpenTmux(workspace, session) => {
                self.select_workspace(workspace, ctx);
                self.switch_tmux(tmux::Target::Attach(session), ctx);
            }
            Action::NewTerminal(id, ref name) => self.new_terminal(id, name.clone(), ctx),
            Action::PlainTerminal(id, ref name) => {
                self.select_workspace(id, ctx);
                self.switch_local();
                self.add_tab(name.as_deref(), ctx);
            }
            Action::RetryRestore(id, ref name) => {
                self.select_workspace(id, ctx);
                self.switch_tmux(tmux::Target::Restore(name.clone()), ctx);
            }
            Action::Settings | Action::UpdateSettings => {
                self.find = None;
                self.show_settings();
                if matches!(action, Action::UpdateSettings) {
                    self.select_settings_page(settings::Page::About);
                }
            }
            Action::CheckForUpdates => {
                updates::Checker::handle(ctx).update(ctx, updates::Checker::check_now);
            }
            Action::Apply(ref prefs) => self.save_preferences(prefs.clone(), ctx),
            Action::RestorePageDefaults(page) => self.restore_page_defaults(page, ctx),
            Action::ToggleFonts => self.toggle_fonts(),
            Action::SettingsPage(page) => self.select_settings_page(page),
            Action::OpenAboutLink(ref url) => {
                if !about::open_link(url) {
                    self.panel.report_error(format!("Cannot open {url}"));
                }
            }
            Action::EditSetting(field) => {
                self.marked.clear();
                self.settings.edit = Some((field, Input::default()));
                self.settings.error = None;
            }
            Action::CancelHints => self.hints = None,
            Action::Key(ref key, ref sequence) => self.key(key, sequence.as_ref(), ctx),
            Action::Marked(ref text, _) if matches!(self.panel.menu, Some(Menu::Settings)) => {
                if self.settings.edit.is_some() {
                    self.marked.clone_from(text);
                }
            }
            Action::Marked(ref text, caret) => {
                self.marked.clone_from(text);
                self.marked_caret = caret;
            }
            Action::ConfirmRename => {
                if matches!(self.panel.edit, Some((Target::Tab(_) | Target::Group(_), _))) {
                    self.commit(ctx);
                }
            }
            Action::Dismiss => {
                self.marked.clear();
                self.panel.cancel();
            }
            Action::Text(ref text) => {
                let tmux_prefix = std::mem::take(&mut self.tmux_prefix);
                self.marked.clear();
                if let Some(input) = self.active_input() {
                    if input.insert(text) {
                        if self.panel.naming() {
                            self.panel.field_changed();
                        } else if self.find.is_some() && self.panel.menu.is_none() {
                            self.search_output(false, false);
                        }
                    }
                } else if self.panel.menu.is_none() {
                    if tmux_prefix
                        && self.tmux.is_some()
                        && let Some(direction) = tmux_split_direction(text)
                    {
                        self.split(direction, ctx);
                    } else if let Some(t) = self.current_pane() {
                        t.session.input(text.clone());
                    }
                }
            }
            Action::Split(direction) => self.split(direction, ctx),
            Action::Focus(id) => {
                if let Some(i) = self.owner(id)
                    && self.focus_pane(i, id)
                {
                    self.choose_tab(self.tabs[i].id);
                }
            }
            Action::ClosePane(id) => {
                self.panel.cancel();
                self.request_close(workspace::Close::Pane(id), ctx);
            }
            Action::Divider(id, reset) => {
                self.grid_pressed = None;
                self.resizing = (!reset).then_some(id);
                if let Some(tmux) = &mut self.tmux {
                    tmux.drag = None;
                    if reset {
                        self.resize_tmux_divider(id, None, ctx);
                    }
                } else if reset && let Some(i) = self.index(self.active) {
                    self.tabs[i].root.resize(id, None, ctx);
                }
            }
            Action::Resize(position) => {
                let Some(id) = self.resizing else { return };
                if let Some(tmux) = &mut self.tmux {
                    if let Some(pos) = position {
                        tmux.drag = Some(pos);
                        return;
                    }
                    let pos = tmux.drag.take();
                    self.resizing = None;
                    if pos.is_some() {
                        self.resize_tmux_divider(id, pos, ctx);
                    }
                } else if let (Some(pos), Some(i)) = (position, self.index(self.active)) {
                    self.tabs[i].root.resize(id, Some(pos), ctx);
                } else {
                    self.resizing = None;
                }
            }
            Action::ZoomPane(id, delta, precise) => {
                if self.panel.menu.is_some() {
                    return;
                }
                if self.tmux.is_some() {
                    return;
                }
                let Some(i) = self.index(self.active) else {
                    return;
                };
                let Some(pane) = self.tabs[i].panes.iter_mut().find(|pane| pane.id == id) else {
                    return;
                };
                match pane.zoom_by(&self.prefs, delta, precise) {
                    Ok(false) => return,
                    Ok(true) => (),
                    Err(err) => self
                        .panel
                        .report_error(format!("Cannot resize terminal font: {err}")),
                }
            }
            Action::Mouse(id, x, y, event, shift, open) => {
                if self.panel.menu.is_some() {
                    return;
                }
                match event {
                    Pointer::Press(_) => self.grid_pressed = Some(id),
                    Pointer::Drag | Pointer::Release if self.grid_pressed != Some(id) => return,
                    Pointer::Release | Pointer::Right(_) | Pointer::Middle => {
                        self.grid_pressed = None;
                    }
                    _ => (),
                }
                let Some(i) = self.index(self.active) else {
                    return;
                };
                if !self.tabs[i].panes.iter().any(|p| p.id == id) {
                    return;
                }
                if matches!(
                    event,
                    Pointer::Press(_) | Pointer::Right(_) | Pointer::Middle
                ) {
                    self.find = None;
                    self.panel.cancel();
                    self.resizing = None;
                    if self.tabs[i].focused != id {
                        self.marked.clear();
                        self.focus_pane(i, id);
                    }
                }
                let t = self.tabs[i].pane(id);
                if open {
                    let previous = self.link.take_openable(id);
                    let current = t
                        .session
                        .link_at(id, vec2f(x, y))
                        .filter(links::Hit::is_openable);
                    if previous.is_some() || current.is_some() {
                        self.grid_pressed = None;
                        match current {
                            Some(hit) if previous.as_ref().is_none_or(|old| old.matches(&hit)) => {
                                hit.open(ctx)
                            }
                            _ => self
                                .panel
                                .report_error("The link is no longer available.".into()),
                        }
                        ctx.notify();
                        return;
                    }
                }
                if matches!(event, Pointer::Scroll(_)) {
                    self.link.invalidate();
                }
                match t.session.pointer(x, y, event, shift) {
                    Some(PointerAction::Copy(text)) => ctx.clipboard().write(ClipboardContent {
                        plain_text: text,
                        ..Default::default()
                    }),
                    Some(PointerAction::Paste) => {
                        let text = ctx.clipboard().read().plain_text;
                        if !text.is_empty() {
                            t.session.paste(text);
                        }
                    }
                    Some(PointerAction::ContextMenu(position, selected)) => {
                        if t.session.remote {
                            self.panel.terminal_file = t
                                .session
                                .link_at(id, vec2f(x, y))
                                .and_then(|hit| self.link.remote_path(hit));
                        }
                        self.panel.menu = Some(Menu::Terminal(position, selected, id));
                    }
                    None => (),
                }
            }
            Action::SelectAll => {
                self.panel.cancel();
                if let Some(t) = self.current_pane() {
                    t.session.select_all();
                }
            }
            Action::Density(_)
            | Action::Primary(_)
            | Action::Secondary(_)
            | Action::HoverDetails => {
                self.panel.configure(action);
                if self.panel.needs_branch() {
                    for tab in self.tabs.iter_mut().flat_map(|t| &mut t.panes) {
                        tab.refresh_branch(ctx);
                    }
                }
            }
            Action::Close(id) => self.request_close(workspace::Close::Tab(id), ctx),
            Action::ConfirmClose => {
                if let Some(Menu::Confirm(target, ..)) = self.panel.menu.take() {
                    self.finish_close(target, ctx);
                }
            }
            Action::Add => {
                self.panel.cancel();
                self.add(None, ctx);
            }
            Action::Toggle => self.toggle(),
            _ => {
                self.find = None;
                self.panel_action(action)
            }
        }
        self.read_current(ctx);
        ctx.notify();
    }
}

pub fn app_builder() -> platform::AppBuilder {
    #[cfg(target_os = "macos")]
    {
        use objc2::runtime::AnyObject;
        use objc2_foundation::{NSDictionary, NSNumber, NSString, NSUserDefaults};

        // Prefer key repeat over AppKit's accent picker without overriding user preferences.
        let defaults = NSDictionary::<NSString, AnyObject>::from_slices(
            &[&*NSString::from_str("ApplePressAndHoldEnabled")],
            &[&NSNumber::new_bool(false)],
        );
        // SAFETY: The dictionary contains only property-list keys and values.
        unsafe { NSUserDefaults::standardUserDefaults().registerDefaults(&defaults) };
    }
    let builder = platform::AppBuilder::new(workspace::callbacks(), Box::new(Assets), None);
    #[cfg(target_os = "macos")]
    let builder = {
        let mut builder = builder;
        about::install_menu(&mut builder);
        builder
    };
    #[cfg(target_os = "linux")]
    let builder = {
        use platform::linux::AppBuilderExt;
        let mut builder = builder;
        builder.set_window_class("fterm".into());
        builder
    };
    builder
}

fn copy_text(ctx: &mut ViewContext<Workspace>, text: &str) {
    ctx.clipboard().write(ClipboardContent {
        plain_text: text.to_owned(),
        ..Default::default()
    });
}

fn is_app_shortcut(key: &Keystroke) -> bool {
    #[cfg(target_os = "macos")]
    {
        key.cmd
    }
    #[cfg(target_os = "linux")]
    {
        key.ctrl
            && key.shift
            && !key.cmd
            && !key.meta
            && if key.alt {
                matches!(key.key.as_str(), "d" | "g")
            } else {
                matches!(
                    key.key.as_str(),
                    "q" | "n"
                        | "t"
                        | "d"
                        | "w"
                        | "b"
                        | "c"
                        | "v"
                        | "f"
                        | "g"
                        | ","
                        | "["
                        | "]"
                        | "1"
                        | "2"
                        | "3"
                        | "4"
                        | "5"
                        | "6"
                        | "7"
                        | "8"
                        | "9"
                )
            }
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn wayland_shortcuts_leave_terminal_control_keys_available() {
    for key in ["c", "d", "v", "w"] {
        assert!(!is_app_shortcut(
            &Keystroke::parse(format!("ctrl-{key}")).unwrap()
        ));
    }
    for key in ["c", "v"] {
        assert!(is_app_shortcut(
            &shortcuts::AppChord::Primary.keystroke(key)
        ));
    }
}

pub fn run() -> anyhow::Result<()> {
    tty::setup_env();
    let mut args = std::env::args().skip(1).peekable();
    let mut hold = false;
    #[cfg(target_os = "linux")]
    let mut borderless = false;
    let mut shell = None;
    let mut tmux_name = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--hold" => hold = true,
            #[cfg(target_os = "linux")]
            "--borderless" => borderless = true,
            "--tmux" => {
                let name = args
                    .next_if(|arg| !arg.starts_with('-'))
                    .unwrap_or_else(|| tmux::DEFAULT_SESSION.into());
                tmux::validate_name(&name)?;
                tmux_name = Some(name);
            }
            "--version" => {
                let compositor = if cfg!(target_os = "macos") {
                    "Metal"
                } else {
                    "Wayland"
                };
                println!(
                    "fterm {} (WarpUI {compositor} + Alacritty OpenGL)",
                    env!("CARGO_PKG_VERSION")
                );
                return Ok(());
            }
            "-e" | "--command" => {
                shell = Some(tty::Shell::new(
                    args.next()
                        .ok_or_else(|| anyhow::anyhow!("expected command after -e"))?,
                    args.collect(),
                ));
                break;
            }
            _ => anyhow::bail!("Unsupported argument: {arg}"),
        }
    }
    anyhow::ensure!(
        tmux_name.is_none() || (!hold && shell.is_none()),
        "--tmux cannot be combined with -e or --hold"
    );
    #[cfg(target_os = "linux")]
    anyhow::ensure!(
        std::env::var("WAYLAND_DISPLAY").is_ok_and(|name| !name.is_empty()),
        "fterm requires a native Wayland session on Linux (WAYLAND_DISPLAY; X11 is not supported)"
    );
    #[cfg(target_os = "linux")]
    settings::default_fonts()?;
    app_builder().run(move |ctx| {
        #[cfg(target_os = "linux")]
        if borderless {
            ensure_settings(ctx);
            Store::handle(ctx).update(ctx, |store, _| store.borderless = true);
        }
        if let Some(name) = tmux_name {
            ensure_settings(ctx);
            let catalog = workspace::catalog(ctx, true);
            open_window(
                ctx,
                WindowStart::Tmux(WorkspaceId::LEGACY_TMUX, tmux::Target::Open(name)),
                false,
                false,
                catalog,
            );
        } else if shell.is_some() {
            open(ctx, shell, hold);
        } else {
            workspace::reopen(ctx, hold);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_local_tabs_prefer_workspace_directory() {
        assert!(!should_inherit_current_directory(
            &Launch::PlainTabs(vec![None]),
            Some("~/workspace")
        ));
        assert!(should_inherit_current_directory(
            &Launch::PlainTabs(vec![None]),
            None
        ));
    }

    #[test]
    fn split_inherits_current_pane_directory() {
        assert!(should_inherit_current_directory(
            &Launch::Split(Direction::Right),
            Some("~/workspace")
        ));
    }
}
