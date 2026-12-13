//! Local adapter for Warp's compact vertical tabs (AGPL-3.0-only).
#[path = "../vendor/warp/app/src/workspace/view/vertical_tabs/layout.rs"]
mod layout;

pub(super) const DEFAULT_WIDTH: f32 = layout::PANEL_WIDTH;

use crate::{
    Action, Group, Pane, Tab, TabGroup, Target, Workspace, panes::Direction, tmux, workspace::Close,
};
use pathfinder_geometry::vector::{Vector2F, vec2f};
use std::any::Any;
use unicode_segmentation::UnicodeSegmentation;
use warpui::{color::ColorU, elements::*, text_layout::ClipConfig};

use crate::settings::Colors;

impl DropTargetData for Target {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Menu {
    Sessions,
    NewTmux,
    NewTab(Vector2F),
    NameTab(Vector2F),
    NameGroup(u64),
    Confirm(crate::workspace::Close, usize, usize),
    Settings,
    View,
    Item(Target, Vector2F),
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

pub struct Panel {
    pub name_input: String,
    pub session_error: Option<String>,
    session_button: MouseStateHandle,
    sessions: Vec<(u64, String, MouseStateHandle)>,
    session_scroll: ClippedScrollStateHandle,
    session_request: u64,
    sessions_loading: bool,
    pub hidden: bool,
    pub menu: Option<Menu>,
    pub right_paste: bool,
    view_panes: bool,
    expanded: bool,
    primary: Field,
    secondary: Field,
    hover_details: bool,
    pub edit: Option<(Target, String)>,
    width: ResizableStateHandle,
    scroll: ClippedScrollStateHandle,
    controls: [MouseStateHandle; 6],
    menu_items: [MouseStateHandle; 10],
    remove_mouse: MouseStateHandle,
    empty: MouseStateHandle,
}
impl Default for Panel {
    fn default() -> Self {
        Self {
            name_input: String::new(),
            session_error: None,
            session_button: Default::default(),
            sessions: Vec::new(),
            session_scroll: Default::default(),
            session_request: 0,
            sessions_loading: false,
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
            empty: Default::default(),
        }
    }
}
impl Panel {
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
        self.scroll.reset_start();
        self.reveal(active);
    }
    pub(super) fn selecting_session(&self) -> bool {
        matches!(self.menu, Some(Menu::Sessions | Menu::NewTmux))
    }
    pub(super) fn naming(&self) -> bool {
        matches!(
            self.menu,
            Some(Menu::NewTmux | Menu::NameTab(_) | Menu::NameGroup(_))
        )
    }
    pub fn input(&mut self) -> Option<&mut String> {
        self.edit.as_mut().map(|(_, s)| s)
    }
    fn query(&self) -> &str {
        match &self.edit {
            Some((Target::End, s)) => s,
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
fn button(
    colors: Colors,
    mouse: &MouseStateHandle,
    child: Box<dyn Element>,
    action: Action,
) -> Box<dyn Element> {
    Hoverable::new(mouse.clone(), move |state| {
        Container::new(child)
            .with_uniform_padding(4.)
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)))
            .with_background_color(colors.overlay(if state.is_hovered() { 26 } else { 0 }))
            .finish()
    })
    .on_click(move |ctx, _, _| ctx.dispatch_typed_action(action.clone()))
    .finish()
}

impl Workspace {
    pub(super) fn show_sessions(&mut self, ctx: &mut warpui::ViewContext<Self>) {
        self.panel.cancel();
        self.panel.menu = Some(Menu::Sessions);
        self.panel.sessions.clear();
        self.panel.session_scroll.reset_start();
        self.panel.session_error = None;
        self.panel.sessions_loading = true;
        self.panel.session_request += 1;
        let request = self.panel.session_request;
        ctx.spawn(async { tmux::sessions() }, move |workspace, result, ctx| {
            let panel = &mut workspace.panel;
            if panel.session_request != request || !panel.selecting_session() {
                return;
            }
            panel.sessions_loading = false;
            match result {
                Ok(sessions) => {
                    panel.sessions = sessions
                        .into_iter()
                        .map(|(id, name)| (id, name, Default::default()))
                        .collect()
                }
                Err(err) => panel.session_error = Some(err.to_string()),
            }
            ctx.notify();
        });
    }

    pub(super) fn submit_name(&mut self, ctx: &mut warpui::ViewContext<Self>) {
        let name = self.panel.name_input.trim();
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
        if matches!(self.panel.menu, Some(Menu::NameTab(_))) {
            if name.is_empty() || name.chars().any(char::is_control) {
                self.panel.session_error = Some("Enter a single-line tab name.".into());
                return;
            }
            let name = name.to_owned();
            self.marked.clear();
            self.panel.cancel();
            self.add_tab(None, Some(&name));
            return;
        }
        if !matches!(self.panel.menu, Some(Menu::NewTmux)) {
            return;
        }
        if let Err(err) = tmux::validate_name(name) {
            self.panel.session_error = Some(err.to_string());
            return;
        }
        if self
            .panel
            .sessions
            .iter()
            .any(|(_, existing, _)| existing == name)
        {
            self.panel.session_error = Some("Session already exists.".into());
            return;
        }
        let target = tmux::Target::Create(name.to_owned());
        self.marked.clear();
        self.panel.cancel();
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
                .finish()
        };
        let item = |mouse: &MouseStateHandle, title: String, action: Action, key: &str| {
            SavePosition::new(button(self.colors, mouse, label(title), action), key)
                .for_single_frame()
                .finish()
        };
        let mouse = &self.panel.menu_items;
        if self.panel.naming() {
            let tmux = matches!(menu, Menu::NewTmux);
            col.add_child(label(
                if tmux {
                    "New tmux session name"
                } else if matches!(menu, Menu::NameGroup(_)) {
                    "New group name"
                } else {
                    "New tab name"
                }
                .into(),
            ));
            col.add_child(
                Container::new(
                    Text::new_inline(
                        format!("{}{}│", self.panel.name_input, self.marked),
                        self.ui,
                        13.,
                    )
                    .with_color(self.colors.fg)
                    .with_clip(ClipConfig::start())
                    .finish(),
                )
                .with_uniform_padding(6.)
                .with_background_color(self.colors.overlay(20))
                .finish(),
            );
            col.add_child(item(
                &mouse[0],
                "Create    ↩".into(),
                Action::SubmitName,
                if tmux {
                    "tmux_create"
                } else {
                    "named_tab_create"
                },
            ));
            col.add_child(item(
                &mouse[1],
                "Cancel    Esc".into(),
                Action::Dismiss,
                if tmux {
                    "tmux_cancel"
                } else {
                    "named_tab_cancel"
                },
            ));
        } else if let Menu::NewTab(pos) = menu {
            col.add_child(item(&mouse[0], "New Tab".into(), Action::Add, "new_tab"));
            col.add_child(item(
                &mouse[1],
                "New Tab with Name…".into(),
                Action::Menu(Menu::NameTab(pos)),
                "new_tab_with_name",
            ));
        } else {
            col.add_child(item(
                &mouse[0],
                if self.tmux.is_none() {
                    "✓  Local Terminal"
                } else {
                    "     Local Terminal"
                }
                .into(),
                Action::SelectLocal,
                "select_local",
            ));
            col.add_child(self.session_divider());
            col.add_child(
                Container::new(
                    Text::new_inline("tmux sessions", self.ui, 11.)
                        .with_color(self.colors.muted)
                        .finish(),
                )
                .with_uniform_padding(4.)
                .finish(),
            );
            if !self.panel.sessions.is_empty() {
                let mut list = Flex::column()
                    .with_main_axis_size(MainAxisSize::Min)
                    .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
                for (id, name, mouse) in &self.panel.sessions {
                    let selected = self
                        .tmux
                        .as_ref()
                        .is_some_and(|tmux| tmux.session == Some(*id));
                    let mark = if selected { "✓  " } else { "     " };
                    list.add_child(item(
                        mouse,
                        format!("{mark}{name}"),
                        Action::OpenTmux(tmux::Target::Attach(*id)),
                        &format!("tmux_session_{id}"),
                    ));
                }
                let scroll = ClippedScrollable::vertical(
                    self.panel.session_scroll.clone(),
                    list.finish(),
                    ScrollbarWidth::Custom(4.),
                    Fill::Solid(self.colors.overlay(40)),
                    Fill::Solid(self.colors.overlay(90)),
                    Fill::None,
                )
                .with_overlayed_scrollbar()
                .finish();
                col.add_child(
                    ConstrainedBox::new(scroll)
                        .with_height(26. * self.panel.sessions.len().min(7) as f32)
                        .finish(),
                );
            } else if self.panel.session_error.is_none() {
                col.add_child(
                    Container::new(
                        Text::new_inline(
                            if self.panel.sessions_loading {
                                "Loading…"
                            } else {
                                "No sessions yet"
                            },
                            self.ui,
                            12.,
                        )
                        .with_color(self.colors.muted)
                        .finish(),
                    )
                    .with_uniform_padding(4.)
                    .finish(),
                );
            }
            col.add_child(self.session_divider());
            col.add_child(item(
                &mouse[1],
                "＋ New tmux Session…".into(),
                Action::Menu(Menu::NewTmux),
                "new_tmux",
            ));
        }
        if !matches!(menu, Menu::NewTab(_))
            && let Some(error) = &self.panel.session_error
        {
            col.add_child(label(error.clone()));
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

    fn session_switcher(&self) -> Box<dyn Element> {
        let name = self
            .tmux
            .as_ref()
            .map_or_else(|| "Local Terminal".into(), |tmux| tmux.name.clone());
        let text = Text::new_inline(name, self.ui, 13.)
            .with_color(self.colors.fg)
            .with_clip(ClipConfig::ellipsis())
            .finish();
        let row = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(6.)
            .with_child(icon(self.colors, "terminal.svg", 14.))
            .with_child(Expanded::new(1., text).finish())
            .with_child(icon(self.colors, "chevron-down.svg", 12.))
            .finish();
        Container::new(
            SavePosition::new(
                button(
                    self.colors,
                    &self.panel.session_button,
                    row,
                    Action::Menu(Menu::Sessions),
                ),
                "session_switcher",
            )
            .for_single_frame()
            .finish(),
        )
        .with_horizontal_padding(8.)
        .with_padding_top(4.)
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
    pub fn commit(&mut self) {
        if let Some((Target::End, _)) = self.panel.edit {
            let first = self.tabs.iter().find(|t| self.matches(t)).map(|t| t.id);
            if let Some(id) = first {
                self.choose_tab(id);
            }
            return;
        }
        if let Some((target, text)) = self.panel.edit.take() {
            let name = (!text.trim().is_empty()).then(|| text.trim().to_owned());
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
                    self.panel.name_input.clear();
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
                self.panel.edit = Some((target, String::new()));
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
            Action::ViewPanes(value) => self.panel.view_panes = value,
            Action::Reset(id) => {
                if let Some(i) = self.index(id) {
                    let tab = &mut self.tabs[i];
                    if tab.name.take().is_none() && tab.manual_title().is_some() {
                        self.tmux_command(format!("set-option -w -t @{id} automatic-rename on"));
                    }
                }
            }
            Action::Move(id, target) => self.move_tab(id, target),
            Action::Rename(target) => self.panel.edit = Some((target, String::new())),
            Action::Search => {
                self.panel.scroll.reset_start();
                self.panel.edit = Some((Target::End, String::new()));
            }
            _ => (),
        }
    }
    fn settings_button(&self) -> Box<dyn Element> {
        let colors = self.colors;
        let active = matches!(self.panel.menu, Some(Menu::View));
        let font = self.ui;
        let button = Hoverable::new(self.panel.controls[4].clone(), move |state| {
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
                    .finish(),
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
    pub fn title_bar(&self) -> Box<dyn Element> {
        let gear = button(
            self.colors,
            &self.panel.controls[5],
            icon(self.colors, "gear.svg", 16.),
            Action::Settings,
        );
        let row = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(Expanded::new(1., Rect::new().finish()).finish())
            .with_child(
                SavePosition::new(gear, "preferences")
                    .for_single_frame()
                    .finish(),
            )
            .finish();
        ConstrainedBox::new(Container::new(row).with_padding_right(12.).finish())
            .with_height(crate::TITLE_HEIGHT)
            .finish()
    }
    fn controls(&self) -> Box<dyn Element> {
        let colors = self.colors;
        let m = &self.panel.controls;
        let searching = matches!(self.panel.edit, Some((Target::End, _)));
        let label = if searching {
            format!("{}{}│", self.panel.query(), self.marked)
        } else {
            "Search".into()
        };
        let search = Flex::row()
            .with_spacing(6.)
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(icon(colors, "search.svg", 12.))
            .with_child(
                Shrinkable::new(
                    1.,
                    Text::new_inline(label, self.ui, 12.)
                        .with_color(if searching { colors.fg } else { colors.muted })
                        .with_clip(ClipConfig::start())
                        .finish(),
                )
                .finish(),
            )
            .finish();
        let search = Container::new(button(colors, &m[1], search, Action::Search))
            .with_background_color(colors.overlay(13))
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)))
            .finish();
        let row = Flex::row()
            .with_spacing(4.)
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(button(
                colors,
                &m[0],
                icon(colors, "left-panel-close.svg", 16.),
                Action::Toggle,
            ))
            .with_child(Expanded::new(1., search).finish())
            .with_child(self.settings_button())
            .with_child(
                SavePosition::new(
                    button(
                        colors,
                        &m[2],
                        icon(colors, "folder.svg", 16.),
                        Action::NewGroup(self.active),
                    ),
                    "sidebar_group",
                )
                .for_single_frame()
                .finish(),
            )
            .with_child(
                SavePosition::new(
                    button(colors, &m[3], icon(colors, "plus.svg", 16.), Action::Add),
                    "sidebar_add",
                )
                .for_single_frame()
                .finish(),
            );
        Container::new(row.finish())
            .with_horizontal_padding(8.)
            .with_vertical_padding(4.)
            .finish()
    }
    fn row(
        &self,
        target: Target,
        mouse: &MouseStateHandle,
        selected: bool,
        title: &str,
        subtitle: Option<String>,
        image: &'static str,
    ) -> Box<dyn Element> {
        let colors = self.colors;
        let expanded = self.panel.expanded && matches!(target, Target::Tab(_));
        let tab = match target {
            Target::Tab(id) => Some(&self.tabs[self.index(id).unwrap()]),
            _ => None,
        };
        let split_count = tab.and_then(Tab::tmux_split_count);
        let details = if let Some(tab) = tab
            && self.panel.hover_details
            && self.panel.menu.is_none()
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
                            .finish(),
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
        let editing = matches!(&self.panel.edit, Some((item, _)) if *item == target);
        let title = match &self.panel.edit {
            Some((item, s)) if *item == target => format!("{s}{}│", self.marked),
            _ => title.to_owned(),
        };
        let title = Text::new_inline(title, self.ui, 12.)
            .with_clip(ClipConfig::ellipsis())
            .with_color(colors.fg)
            .finish();
        let title = if let (Some(tab), Some(count), false) = (tab, split_count, editing) {
            Flex::row()
                .with_main_axis_size(MainAxisSize::Min)
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_spacing(5.)
                .with_child(Shrinkable::new(1., title).finish())
                .with_child(
                    SavePosition::new(
                        Text::new_inline(format!("({count} panes)"), self.ui, 11.)
                            .with_color(colors.muted)
                            .finish(),
                        &format!("tab_{}_panes_{count}", tab.id),
                    )
                    .for_single_frame()
                    .finish(),
                )
                .finish()
        } else {
            title
        };
        let subtitle = subtitle.map(|s| {
            Text::new_inline(s, self.ui, if expanded { 12. } else { 10. })
                .with_clip(ClipConfig::start())
                .with_color(colors.muted)
                .finish()
        });
        let content = layout::compact_content(icon(colors, image, 16.), title, subtitle);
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
                Padding::uniform(if expanded { 13. } else { 8. }),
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
        .on_click(move |ctx, _, _| ctx.dispatch_typed_action(Action::Click(target)))
        .on_double_click(move |ctx, _, _| ctx.dispatch_typed_action(Action::Rename(target)))
        .on_right_click(move |ctx, _, pos| {
            ctx.dispatch_typed_action(Action::Menu(Menu::Item(target, pos)))
        })
        .with_propagate_drag()
        .finish();
        let row = if let Some(t) = tab {
            let id = t.id;
            let drag = Draggable::new(t.drag.clone(), row)
                .with_drop_target_at_pointer()
                .with_accepted_by_drop_target_fn(|_, _| AcceptedByDropTarget::Yes)
                .on_drop(move |ctx, _, _, data| {
                    if let Some(dest) = data.and_then(|d| d.as_any().downcast_ref::<Target>()) {
                        ctx.dispatch_typed_action(Action::Move(id, *dest));
                    }
                })
                .finish();
            SavePosition::new(drag, &format!("tab_{id}"))
                .for_single_frame()
                .finish()
        } else {
            row
        };
        DropTarget::new(row, target).finish()
    }
    fn item_menu(&self, target: Target) -> Box<dyn Element> {
        let colors = self.colors;
        let mut col = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        let mut options = vec![("Rename", Action::Rename(target))];
        match target {
            Target::Tab(id) => options.extend([
                ("Reset title", Action::Reset(id)),
                ("New group", Action::NewGroup(id)),
                ("Close Tab", Action::Close(id)),
            ]),
            Target::Group(g) => options.push(("Ungroup", Action::Ungroup(g))),
            Target::End => (),
        }
        for (mouse, (label, action)) in self.panel.menu_items.iter().zip(options) {
            let item = button(
                colors,
                mouse,
                Text::new_inline(label, self.ui, 12.)
                    .with_color(colors.fg)
                    .finish(),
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
                        .finish(),
                    Action::Move(id, Target::Group(g.data.id)),
                ));
            }
            if current.is_some() {
                col.add_child(button(
                    colors,
                    &self.panel.remove_mouse,
                    Text::new_inline("Remove from group", self.ui, 12.)
                        .with_color(colors.fg)
                        .finish(),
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
                .finish(),
            action,
        );
        SavePosition::new(item, &format!("option_{index}_{label}"))
            .for_single_frame()
            .finish()
    }

    fn close_dialog(&self, target: Close, count: usize, busy: usize) -> Box<dyn Element> {
        let colors = self.colors;
        let ui = self.ui;
        let title = match target {
            Close::Pane(_) => "Close pane?",
            Close::Tab(_) if count > 1 => "Close all panes in this tab?",
            Close::Tab(_) => "Close tab?",
            #[cfg(target_os = "linux")]
            Close::App {
                window: Some(_), ..
            } => "Close window?",
            #[cfg(target_os = "linux")]
            Close::App { window: None, .. } => "Quit fterm?",
        };
        let detail = match target {
            #[cfg(target_os = "linux")]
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
        let mut actions = Flex::row()
            .with_main_axis_alignment(MainAxisAlignment::End)
            .with_spacing(8.);
        let warning = ColorU::from_u32(colors.ansi[0][1]);
        for (index, label, action) in [
            (0, "Cancel", Action::Dismiss),
            (1, "Close Anyway", Action::ConfirmClose),
        ] {
            let item = Hoverable::new(self.panel.menu_items[index].clone(), move |state| {
                let hovered = state.is_hovered();
                let (background, border) = if index == 1 {
                    (
                        ColorU {
                            a: if hovered { 76 } else { 48 },
                            ..warning
                        },
                        ColorU { a: 168, ..warning },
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
                        .finish(),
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
            actions.add_child(
                SavePosition::new(
                    item,
                    if index == 0 {
                        "close_cancel"
                    } else {
                        "close_anyway"
                    },
                )
                .for_single_frame()
                .finish(),
            );
        }
        let mut body = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_spacing(8.);
        body.add_child(
            Text::new_inline(title, self.ui, 17.)
                .with_color(colors.fg)
                .finish(),
        );
        body.add_child(
            Text::new(detail, self.ui, 13.)
                .soft_wrap(cfg!(target_os = "linux"))
                .with_color(colors.muted)
                .finish(),
        );
        body.add_child(
            Container::new(actions.finish())
                .with_padding_top(10.)
                .finish(),
        );
        ConstrainedBox::new(
            Container::new(body.finish())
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
                    .finish(),
            )
            .with_vertical_padding(6.)
            .finish()
        };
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
            let start = find
                .query
                .grapheme_indices(true)
                .nth_back(37)
                .map_or(0, |(i, _)| i);
            let query = &find.query[start..];
            let text = format!(
                "Find in pane: {query}{}│  {}   ⇧↩ Previous   ↩ Next   Esc Close",
                self.marked, find.status
            );
            let label = Text::new_inline(text, self.ui, 12.)
                .with_color(colors.fg)
                .finish();
            stack = stack.with_positioned_overlay_child(
                SavePosition::new(
                    Container::new(label)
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
        let Some(menu) = self.panel.menu else {
            return stack.finish();
        };
        let at = |pos| {
            OffsetPositioning::offset_from_parent(
                pos,
                ParentOffsetBounds::WindowByPosition,
                ParentAnchor::TopLeft,
                ChildAnchor::TopLeft,
            )
        };
        let (body, position) = match menu {
            Menu::Sessions | Menu::NewTmux => (
                self.creation_menu(menu),
                OffsetPositioning::offset_from_save_position_element(
                    "session_switcher",
                    vec2f(0., 4.),
                    PositionedElementOffsetBounds::WindowByPosition,
                    PositionedElementAnchor::BottomLeft,
                    ChildAnchor::TopLeft,
                ),
            ),
            Menu::NewTab(pos) | Menu::NameTab(pos) => (self.creation_menu(menu), at(pos)),
            Menu::NameGroup(_) => (
                self.creation_menu(menu),
                OffsetPositioning::offset_from_parent(
                    vec2f(0., 0.),
                    ParentOffsetBounds::WindowByPosition,
                    ParentAnchor::Center,
                    ChildAnchor::Center,
                ),
            ),
            Menu::Confirm(target, count, busy) => (
                self.close_dialog(target, count, busy),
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
            Menu::Item(target, pos) => (self.item_menu(target), at(pos)),
            Menu::Terminal(pos, selected) => (self.terminal_menu(selected), at(pos)),
        };
        let popup = if matches!(menu, Menu::Settings | Menu::Confirm(..)) {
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

    pub fn sidebar(&self) -> Box<dyn Element> {
        let colors = self.colors;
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
        let mut list = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_spacing(4.)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        let mut last = None;
        for t in self.tabs.iter().filter(|t| self.matches(t)) {
            if let Some(g) = self.groups.iter().find(|g| Some(g.data.id) == t.group) {
                let collapsed = g.data.collapsed && self.panel.query().is_empty();
                if last != t.group {
                    let active = collapsed && self.current().is_some_and(|a| a.group == t.group);
                    let header = self.row(
                        Target::Group(g.data.id),
                        &g.mouse,
                        active,
                        g.data.name.as_deref().unwrap_or("New Group"),
                        None,
                        if collapsed {
                            "chevron-right.svg"
                        } else {
                            "chevron-down.svg"
                        },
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
                Target::Tab(t.id),
                &t.mouse,
                t.id == self.active,
                &title,
                (!metadata.is_empty()).then(|| metadata.join(" · ")),
                "terminal.svg",
            );
            list.add_child(
                Container::new(row)
                    .with_padding_left(if t.group.is_some() { 12. } else { 0. })
                    .finish(),
            );
            if self.panel.view_panes && t.panes.len() > 1 {
                for (i, id) in t.pane_ids().into_iter().enumerate() {
                    let child = t.pane(id);
                    let active = t.id == self.active && t.focused == id;
                    let label =
                        Text::new_inline(format!("{}  {}", i + 1, child.title), self.ui, 12.)
                            .with_color(if active { colors.fg } else { colors.muted })
                            .with_clip(ClipConfig::ellipsis())
                            .finish();
                    let item =
                        Container::new(button(colors, &child.mouse, label, Action::Focus(id)))
                            .with_background_color(colors.overlay(if active { 26 } else { 0 }))
                            .finish();
                    list.add_child(
                        Container::new(
                            SavePosition::new(item, &format!("pane_item_{id}"))
                                .for_single_frame()
                                .finish(),
                        )
                        .with_padding_left(if t.group.is_some() { 36. } else { 24. })
                        .finish(),
                    );
                }
            }
        }
        let groups = Container::new(list.finish())
            .with_horizontal_padding(8.)
            .with_padding_bottom(8.)
            .finish();
        let content = layout::panel_content(
            self.panel.scroll.clone(),
            groups,
            Fill::Solid(colors.overlay(38)),
            Fill::Solid(colors.overlay(90)),
            Flex::column()
                .with_main_axis_size(MainAxisSize::Min)
                .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
                .with_child(self.session_switcher())
                .with_child(self.controls())
                .finish(),
        );
        let inner = Hoverable::new(self.panel.empty.clone(), |_| {
            Container::new(content)
                .with_background_color(colors.overlay(13))
                .finish()
        })
        .on_double_click(|ctx, _, _| ctx.dispatch_typed_action(Action::Add))
        .on_right_click(|ctx, _, pos| ctx.dispatch_typed_action(Action::Menu(Menu::NewTab(pos))))
        .with_defer_events_to_children()
        .finish();
        layout::resizable_panel(
            self.panel.width.clone(),
            DropTarget::new(inner, Target::End).finish(),
            DragBarSide::Right,
        )
    }
}
