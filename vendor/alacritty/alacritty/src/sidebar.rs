//! Per-window tab order and interaction. PTY identities never depend on row numbers.

use std::time::{Duration, Instant};

use unicode_width::UnicodeWidthStr;
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::keyboard::{Key, NamedKey};
use winit::window::CursorIcon;

use crate::display::SizeInfo;

pub type SessionId = u64;
pub const FIRST: SessionId = 1;
pub const DEFAULT_WIDTH: f32 = 220.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    New,
    Activate(SessionId),
    Close(SessionId),
    Resize,
}

struct Tab {
    id: SessionId,
    title: String,
    name: Option<String>,
}

impl Tab {
    fn label(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.title)
    }
}

struct Group {
    name: String,
    collapsed: bool,
    tabs: Vec<Tab>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Item {
    Group(usize),
    Tab(SessionId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hit {
    Item(Item),
    Rename(Item),
    Reset(SessionId),
    Close(SessionId),
    Move(SessionId, usize),
    Ungroup(usize),
}

pub struct Row {
    pub text: String,
    pub selected: bool,
    pub accent: bool,
    pub editing: bool,
    hit: Hit,
}

struct Edit {
    item: Item,
    text: String,
    preedit: String,
    replace: bool,
}

#[derive(Clone, Copy)]
enum Drag {
    Divider,
    Tab(SessionId, f64),
}

pub struct Sidebar {
    groups: Vec<Group>,
    pub active: SessionId,
    pub pending: Option<Command>,
    width: f32,
    hidden: bool,
    scroll: usize,
    scroll_remainder: f32,
    reveal: Option<Item>,
    pointer: (f64, f64),
    drag: Option<Drag>,
    last_click: Option<(Item, Instant)>,
    menu: Option<Item>,
    edit: Option<Edit>,
    terminal_drag: bool,
    sidebar_press: bool,
}

impl Sidebar {
    pub fn new(title: String) -> Self {
        let tab = Tab { id: FIRST, title, name: None };
        let root = Group { name: "Ungrouped".into(), collapsed: false, tabs: vec![tab] };
        Self {
            groups: vec![root],
            active: FIRST,
            pending: None,
            width: DEFAULT_WIDTH,
            hidden: false,
            scroll: 0,
            scroll_remainder: 0.,
            reveal: None,
            pointer: (f64::INFINITY, 0.),
            drag: None,
            last_click: None,
            menu: None,
            edit: None,
            terminal_drag: false,
            sidebar_press: false,
        }
    }

    pub fn width(&self, full_width: f32, scale: f32) -> f32 {
        if self.hidden { 0. } else { (self.width * scale).min(full_width * 0.55).floor() }
    }

    pub fn toggle(&mut self) {
        self.hidden = !self.hidden;
        self.edit = None;
        self.menu = None;
        self.drag = None;
        self.pending = Some(Command::Resize);
    }

    fn tabs(&self) -> impl Iterator<Item = &Tab> {
        self.groups.iter().flat_map(|g| &g.tabs)
    }

    pub fn len(&self) -> usize {
        self.tabs().count()
    }

    fn location(&self, id: SessionId) -> Option<(usize, usize)> {
        self.groups
            .iter()
            .enumerate()
            .find_map(|(i, group)| group.tabs.iter().position(|tab| tab.id == id).map(|j| (i, j)))
    }

    pub fn update_title(&mut self, id: SessionId, title: String) {
        if let Some((i, j)) = self.location(id) {
            self.groups[i].tabs[j].title = title;
        }
    }

    pub fn update_active_title(&mut self, title: String) {
        self.update_title(self.active, title);
    }

    pub fn add(&mut self, id: SessionId, title: String) {
        let (i, j) = self.location(self.active).unwrap();
        self.groups[i].tabs.insert(j + 1, Tab { id, title, name: None });
    }

    pub fn activate(&mut self, id: SessionId) -> String {
        let (i, j) = self.location(id).unwrap();
        self.groups[i].collapsed = false;
        self.active = id;
        self.reveal = Some(Item::Tab(id));
        self.menu = None;
        self.edit = None;
        self.groups[i].tabs[j].title.clone()
    }

    pub fn remove(&mut self, id: SessionId) -> Option<SessionId> {
        let index = self.tabs().position(|tab| tab.id == id)?;
        let (i, j) = self.location(id)?;
        self.groups[i].tabs.remove(j);
        if self.menu == Some(Item::Tab(id)) {
            self.menu = None;
        }
        if self.edit.as_ref().is_some_and(|edit| edit.item == Item::Tab(id)) {
            self.edit = None;
        }
        if id != self.active {
            return None;
        }
        self.tabs().nth(index).or_else(|| self.tabs().last()).map(|t| t.id)
    }

    pub fn close_active(&mut self) {
        self.pending = Some(Command::Close(self.active));
    }

    pub fn select_index(&mut self, index: usize) {
        let id = self.tabs().nth(index).map(|t| t.id);
        self.pending = id.map(Command::Activate);
    }

    pub fn cycle(&mut self, forward: bool) {
        let pos = self.tabs().position(|t| t.id == self.active).unwrap();
        let count = self.len();
        self.select_index((pos + if forward { 1 } else { count - 1 }) % count);
    }

    fn move_tab(&mut self, id: SessionId, group: usize, mut pos: usize) {
        let Some((i, j)) = self.location(id) else { return };
        let tab = self.groups[i].tabs.remove(j);
        if i == group && j < pos {
            pos -= 1;
        }
        self.groups[group].tabs.insert(pos, tab);
        self.groups[group].collapsed = false;
        self.reveal = Some(Item::Tab(id));
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        let mut push = |item, text: String, selected, accent| {
            let text = match &self.edit {
                Some(edit) if edit.item == item => format!("{}{}▏", edit.text, edit.preedit),
                _ => text,
            };
            let editing = self.edit.as_ref().is_some_and(|e| e.item == item);
            rows.push(Row { text, selected, accent, editing, hit: Hit::Item(item) });
            if self.menu != Some(item) {
                return;
            }
            let mut option = |text: String, hit| {
                rows.push(Row { text, selected: false, accent: true, editing: false, hit });
            };
            option("  Rename".into(), Hit::Rename(item));
            match item {
                Item::Group(i) => option("  Ungroup".into(), Hit::Ungroup(i)),
                Item::Tab(id) => {
                    option("  Dynamic title".into(), Hit::Reset(id));
                    option("  Close tab".into(), Hit::Close(id));
                    for (i, group) in self.groups.iter().enumerate() {
                        option(format!("  → {}", group.name), Hit::Move(id, i));
                    }
                },
            }
        };
        let mut n = 0;
        for (i, group) in self.groups.iter().enumerate() {
            if i != 0 {
                let arrow = if group.collapsed { "▸" } else { "▾" };
                let active = group.collapsed && group.tabs.iter().any(|t| t.id == self.active);
                push(Item::Group(i), format!("{arrow} {}", group.name), active, true);
            }
            for tab in &group.tabs {
                n += 1;
                if !group.collapsed {
                    let indent = if i == 0 { "" } else { "  " };
                    push(
                        Item::Tab(tab.id),
                        format!("{indent}{n:>2}  {}", tab.label()),
                        tab.id == self.active,
                        false,
                    );
                }
            }
        }
        rows
    }

    fn capacity(size: SizeInfo) -> usize {
        ((size.height() / (2. * size.cell_height())) as usize).saturating_sub(1).max(1)
    }

    pub fn visible_rows(&mut self, size: SizeInfo) -> impl Iterator<Item = Row> + use<> {
        let rows = self.rows();
        let capacity = Self::capacity(size);
        if let Some(item) = self.reveal.take() {
            if let Some(index) = rows.iter().position(|r| r.hit == Hit::Item(item)) {
                self.scroll = self.scroll.clamp((index + 1).saturating_sub(capacity), index);
            }
        }
        self.scroll = self.scroll.min(rows.len().saturating_sub(capacity));
        rows.into_iter().skip(self.scroll).take(capacity)
    }

    fn rename(&mut self, item: Item) {
        let text = match item {
            Item::Group(i) => self.groups[i].name.clone(),
            Item::Tab(id) => self.tabs().find(|t| t.id == id).unwrap().label().to_owned(),
        };
        self.reveal = Some(item);
        self.edit = Some(Edit { item, text, replace: true, preedit: String::new() });
    }

    fn finish_edit(&mut self) {
        let Some(edit) = self.edit.take() else { return };
        let name = edit.text.trim();
        if !name.is_empty() {
            match edit.item {
                Item::Group(i) => self.groups[i].name = name.into(),
                Item::Tab(id) => {
                    let (i, j) = self.location(id).unwrap();
                    self.groups[i].tabs[j].name = Some(name.into());
                },
            }
        }
    }

    fn click(&mut self, hit: Hit, right: bool) {
        self.menu = None;
        match hit {
            Hit::Item(item) => {
                if right && item != Item::Group(0) {
                    self.menu = Some(item);
                    self.last_click = None;
                    return;
                }
                let now = Instant::now();
                if self.last_click.take().is_some_and(|(last, at)| {
                    last == item && now.duration_since(at) < Duration::from_millis(400)
                }) {
                    self.rename(item);
                    return;
                }
                self.last_click = Some((item, now));
                match item {
                    Item::Group(i) => self.groups[i].collapsed ^= true,
                    Item::Tab(id) => {
                        self.pending = Some(Command::Activate(id));
                        self.drag = Some(Drag::Tab(id, self.pointer.1));
                    },
                }
            },
            Hit::Rename(item) => self.rename(item),
            Hit::Close(id) => self.pending = Some(Command::Close(id)),
            Hit::Reset(id) => {
                let (i, j) = self.location(id).unwrap();
                self.groups[i].tabs[j].name = None;
            },
            Hit::Move(id, i) => self.move_tab(id, i, self.groups[i].tabs.len()),
            Hit::Ungroup(i) => {
                let group = self.groups.remove(i);
                self.groups[0].tabs.extend(group.tabs);
                self.last_click = None;
            },
        }
    }

    fn pointer_button(&mut self, size: SizeInfo, pressed: bool, right: bool, scale: f32) {
        let (x, y) = (self.pointer.0 as f32, self.pointer.1 as f32);
        let row = y / (2. * size.cell_height());
        let index = (row as usize).saturating_sub(1) + self.scroll;
        let hit = self.rows().get(index).map(|r| r.hit);
        if !pressed {
            if let Some(Drag::Tab(id, start)) = self.drag.take() {
                if (y - start as f32).abs() > 4. * scale {
                    self.last_click = None;
                    match hit {
                        _ if row < 1. => self.move_tab(id, 0, 0),
                        Some(Hit::Item(Item::Group(i))) => {
                            self.move_tab(id, i, self.groups[i].tabs.len())
                        },
                        Some(Hit::Item(Item::Tab(target))) => {
                            let (i, j) = self.location(target).unwrap();
                            self.move_tab(id, i, j + usize::from(row.fract() >= 0.5));
                        },
                        _ => self.move_tab(id, 0, self.groups[0].tabs.len()),
                    }
                }
            }
            return;
        }
        self.finish_edit();
        if x >= size.origin_x() - 5. * scale {
            self.drag = Some(Drag::Divider);
        } else if row < 1. {
            self.menu = None;
            if x < size.origin_x() / 3. {
                self.toggle();
            } else if x < size.origin_x() * 2. / 3. {
                self.groups.push(Group {
                    name: "New group".into(),
                    collapsed: false,
                    tabs: Vec::new(),
                });
                self.rename(Item::Group(self.groups.len() - 1));
            } else {
                self.pending = Some(Command::New);
            }
        } else if let Some(hit) = hit {
            self.click(hit, right);
            if self.menu.is_some() {
                let capacity = Self::capacity(size);
                let actions = match hit {
                    Hit::Item(Item::Tab(_)) => 3 + self.groups.len(),
                    _ => 2,
                };
                self.scroll =
                    self.scroll.max((index + 1 + actions).saturating_sub(capacity).min(index));
            }
        } else {
            self.menu = None;
        }
    }

    pub fn cursor(&self, size: SizeInfo, scale: f32) -> CursorIcon {
        if matches!(self.drag, Some(Drag::Divider))
            || self.pointer.0 as f32 >= size.origin_x() - 5. * scale
        {
            CursorIcon::ColResize
        } else {
            CursorIcon::Pointer
        }
    }

    /// Consume sidebar input before the terminal sees it; translate only terminal coordinates.
    pub fn input(&mut self, event: &mut WindowEvent, size: SizeInfo, scale: f32) -> bool {
        let left = f64::from(size.origin_x());
        let inside = self.pointer.0 < left;
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = (position.x, position.y);
                if matches!(self.drag, Some(Drag::Divider)) {
                    self.width = (position.x as f32 / scale).clamp(132., 480.);
                    self.pending = Some(Command::Resize);
                    return true;
                }
                if (position.x < left || self.drag.is_some()) && !self.terminal_drag {
                    return true;
                }
                position.x = (position.x - left).max(0.);
            },
            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = *state == ElementState::Pressed;
                if self.terminal_drag || (!inside && !self.sidebar_press) {
                    self.terminal_drag = pressed;
                    self.finish_edit();
                    self.menu = None;
                    return false;
                }
                self.sidebar_press = pressed;
                if matches!(button, MouseButton::Left | MouseButton::Right) {
                    self.pointer_button(size, pressed, *button == MouseButton::Right, scale);
                }
                return true;
            },
            WindowEvent::MouseWheel { delta, .. } if inside => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => *y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / (size.cell_height() * 2.),
                };
                self.scroll_remainder -= dy;
                let steps = self.scroll_remainder.trunc() as isize;
                self.scroll_remainder -= steps as f32;
                self.scroll = self
                    .scroll
                    .saturating_add_signed(steps)
                    .min(self.rows().len().saturating_sub(Self::capacity(size)));
                return true;
            },
            WindowEvent::Touch(touch) => {
                if touch.location.x < left {
                    return true;
                }
                touch.location.x -= left;
            },
            WindowEvent::Focused(false) => {
                self.drag = None;
                self.terminal_drag = false;
                self.sidebar_press = false;
                self.menu = None;
                self.finish_edit();
            },
            WindowEvent::KeyboardInput { event, .. } if self.edit.is_some() => {
                let edit = self.edit.as_mut().unwrap();
                if event.state == ElementState::Pressed && edit.preedit.is_empty() {
                    match &event.logical_key {
                        Key::Named(NamedKey::Enter) => self.finish_edit(),
                        Key::Named(NamedKey::Escape) => self.edit = None,
                        Key::Named(NamedKey::Backspace) => {
                            if edit.replace {
                                edit.text.clear()
                            } else {
                                edit.text.pop();
                            }
                            edit.replace = false;
                        },
                        _ => {
                            if let Some(text) = &event.text {
                                edit.insert(text);
                            }
                        },
                    }
                }
                return true;
            },
            WindowEvent::Ime(Ime::Commit(text)) if self.edit.is_some() => {
                self.edit.as_mut().unwrap().insert(text);
                return true;
            },
            WindowEvent::Ime(Ime::Preedit(text, _)) if self.edit.is_some() => {
                self.edit.as_mut().unwrap().preedit.clone_from(text);
                return true;
            },
            WindowEvent::KeyboardInput { event, .. } if self.menu.is_some() => {
                if event.state == ElementState::Pressed {
                    self.menu = None;
                }
                return true;
            },
            WindowEvent::Ime(Ime::Commit(_) | Ime::Preedit(..)) if self.menu.is_some() => {
                return true;
            },
            _ => (),
        }
        false
    }
}

impl Edit {
    fn insert(&mut self, text: &str) {
        if self.replace {
            self.text.clear();
            self.replace = false;
        }
        self.preedit.clear();
        for ch in text.chars().filter(|ch| !ch.is_control()) {
            if self.text.width() >= 128 {
                break;
            }
            self.text.push(ch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tabs() -> Sidebar {
        let mut sidebar = Sidebar::new("one".into());
        for id in 2..=12 {
            sidebar.add(id, id.to_string());
            sidebar.activate(id);
        }
        sidebar.groups.push(Group { name: "dev".into(), collapsed: false, tabs: Vec::new() });
        sidebar
    }

    #[test]
    fn collapsed_groups_preserve_numbering_and_ungroup_keeps_sessions() {
        let mut list = tabs();
        list.move_tab(3, 1, 0);
        list.move_tab(5, 1, 1);
        list.click(Hit::Item(Item::Group(1)), false);
        assert_eq!(list.rows().len(), 11);
        list.select_index(10);
        assert_eq!(list.pending.take(), Some(Command::Activate(3)));
        list.activate(3);
        assert!(!list.groups[1].collapsed);
        list.click(Hit::Ungroup(1), false);
        assert_eq!(list.len(), 12);
        assert_eq!(list.active, 3);
        list.cycle(true);
        assert_eq!(list.pending, Some(Command::Activate(5)));
    }

    #[test]
    fn closing_after_reorder_selects_next_then_previous() {
        let mut list = tabs();
        list.move_tab(2, 0, 12);
        assert_eq!(list.remove(4), None);
        assert_eq!(list.active, 12);
        assert_eq!(list.remove(12), Some(2));
        list.activate(2);
        assert_eq!(list.remove(2), Some(11));
        list.activate(11);
        assert_eq!(list.remove(12), None);
        assert_eq!(list.active, 11);
    }

    #[test]
    fn custom_name_survives_background_titles_and_is_window_local() {
        let mut list = tabs();
        let other = tabs();
        list.rename(Item::Tab(2));
        list.edit.as_mut().unwrap().insert("服务");
        list.finish_edit();
        list.update_title(2, "vim".into());
        assert_eq!(list.activate(2), "vim");
        assert_eq!(list.groups[0].tabs[1].label(), "服务");
        assert_eq!(other.groups[0].tabs[1].label(), "2");
        list.click(Hit::Reset(2), false);
        assert_eq!(list.groups[0].tabs[1].label(), "vim");
    }

    #[test]
    fn hidden_sidebar_keeps_keyboard_order_and_reveals_selected_tab() {
        let mut list = tabs();
        let size = SizeInfo::new(800., 160., 10., 16., 0., 0., false);
        list.toggle();
        assert_eq!(list.width(1600., 2.), 0.);
        list.cycle(true);
        assert_eq!(list.pending.take(), Some(Command::Activate(1)));
        list.activate(1);
        list.cycle(false);
        assert_eq!(list.pending.take(), Some(Command::Activate(12)));
        list.activate(12);
        list.toggle();
        assert!(list.visible_rows(size).last().unwrap().selected);
        assert_eq!(list.width(1600., 2.), 440.);
    }

    #[test]
    fn dragging_to_group_and_restoring_name_does_not_change_session() {
        let mut list = tabs();
        let size = SizeInfo::new(1100., 800., 10., 16., 0., 0., false);
        list.pointer = (30., 48.);
        list.drag = Some(Drag::Tab(12, 400.));
        list.pointer.1 = 432.;
        list.pointer_button(size, false, false, 1.);
        assert_eq!(list.location(12), Some((1, 0)));
        list.click(Hit::Rename(Item::Tab(12)), false);
        let mut commit = WindowEvent::Ime(Ime::Commit("本地".into()));
        assert!(list.input(&mut commit, size, 1.));
        list.finish_edit();
        assert_eq!(list.groups[1].tabs[0].label(), "本地");
        list.click(Hit::Reset(12), false);
        assert_eq!(list.groups[1].tabs[0].label(), "12");
        assert_eq!(list.active, 12);
    }
}
