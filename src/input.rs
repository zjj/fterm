use std::{cell::Cell, ops::Range, rc::Rc, sync::Arc};

use pathfinder_geometry::{
    rect::RectF,
    vector::{Vector2F, vec2f},
};
use unicode_segmentation::UnicodeSegmentation;
use warpui::{
    ClipBounds,
    color::ColorU,
    elements::*,
    event::DispatchedEvent,
    fonts::{FamilyId, Properties},
    platform::{Cursor, LineStyle},
    text_layout::{ClipConfig, DEFAULT_TOP_BOTTOM_RATIO, Line, StyleAndFont, TextStyle},
};

use crate::{Action, Colors};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FormField {
    Name,
    Host,
    User,
    Port,
    Directory,
}

impl FormField {
    pub const ALL: [Self; 5] = [
        Self::Name,
        Self::Host,
        Self::User,
        Self::Port,
        Self::Directory,
    ];
}

#[derive(Default)]
pub(super) struct Input {
    text: String,
    caret: usize,
    anchor: usize,
    dragging: Rc<Cell<bool>>,
    scroll: Rc<Cell<f32>>,
    mouse: MouseStateHandle,
}

impl From<&str> for Input {
    fn from(text: &str) -> Self {
        let mut input = Self::default();
        input.insert(text);
        input
    }
}

impl Input {
    pub fn as_str(&self) -> &str {
        &self.text
    }

    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    pub fn selected_or_all(&self) -> &str {
        let range = self.selection();
        if range.is_empty() {
            &self.text
        } else {
            &self.text[range]
        }
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.caret
    }

    fn move_to(&mut self, caret: usize, extend: bool) {
        self.caret = caret;
        if !extend {
            self.anchor = caret;
        }
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.text.len();
    }

    pub fn select_filename(&mut self) {
        let end = self.text.len();
        self.move_to(end, false);
        if let Some(slash) = self.text.rfind('/')
            && boundaries(&self.text).any(|i| i == slash + 1)
        {
            self.anchor = slash + 1;
        }
    }

    pub fn navigate(&mut self, key: &str, extend: bool) -> bool {
        let selection = self.selection();
        let caret = match key {
            "left" if !extend && !selection.is_empty() => selection.start,
            "right" if !extend && !selection.is_empty() => selection.end,
            "left" => self.text[..self.caret]
                .grapheme_indices(true)
                .next_back()
                .map_or(0, |(i, _)| i),
            "right" => {
                self.caret
                    + self.text[self.caret..]
                        .graphemes(true)
                        .next()
                        .map_or(0, str::len)
            }
            "home" => 0,
            "end" => self.text.len(),
            _ => return false,
        };
        self.move_to(caret, extend);
        true
    }

    pub fn delete(&mut self, backwards: bool) -> bool {
        if !self.has_selection() {
            self.navigate(if backwards { "left" } else { "right" }, true);
        }
        self.insert("")
    }

    pub fn insert(&mut self, text: &str) -> bool {
        let text = text.split(['\r', '\n']).next().unwrap_or_default();
        let selection = self.selection();
        let changed = self.text[selection.clone()] != *text;
        let end = selection.start + text.len();
        self.text.replace_range(selection, text);
        let caret = boundaries(&self.text)
            .find(|&i| i >= end)
            .unwrap_or(self.text.len());
        self.move_to(caret, false);
        changed
    }

    pub fn pointer(&mut self, pointer: Pointer) {
        let (offset, extend) = match pointer {
            Pointer::Press(offset, extend) => (offset, extend),
            Pointer::Drag(offset) => (offset, true),
        };
        if boundaries(&self.text).any(|i| i == offset) {
            self.move_to(offset, extend);
        }
    }

    pub fn cancel_drag(&mut self) {
        self.dragging.set(false);
    }

    pub fn with_text_cursor(&self, field: Box<dyn Element>) -> Box<dyn Element> {
        Hoverable::new(self.mouse.clone(), move |_| field)
            .with_cursor(Cursor::IBeam)
            .finish()
    }

    pub fn view(
        &self,
        font: FamilyId,
        font_size: f32,
        colors: Colors,
        marked: &str,
        form_field: Option<(FormField, bool)>,
        fill_width: bool,
    ) -> Box<dyn Element> {
        let active = form_field.is_none_or(|(_, active)| active);
        let mut text = self.text.clone();
        text.insert_str(self.caret, marked);
        let mut chars = 0;
        let mut stops: Vec<_> = self
            .text
            .grapheme_indices(true)
            .map(|(byte, grapheme)| {
                let stop = (byte, chars);
                chars += grapheme.chars().count();
                stop
            })
            .collect();
        stops.push((self.text.len(), chars));
        LineInput {
            text,
            caret: self.caret,
            selection: self.selection(),
            stops,
            marked: marked.len(),
            marked_chars: marked.chars().count(),
            active,
            dragging: self.dragging.clone(),
            form_field: form_field.map(|(field, _)| field),
            font,
            font_size,
            colors,
            layout: None,
            size: None,
            origin: None,
            scroll: self.scroll.clone(),
            offset: 0.,
            fill_width,
        }
        .finish()
    }
}

fn boundaries(text: &str) -> impl Iterator<Item = usize> + '_ {
    text.grapheme_indices(true)
        .map(|(i, _)| i)
        .chain([text.len()])
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Pointer {
    Press(usize, bool),
    Drag(usize),
}

struct LineInput {
    text: String,
    caret: usize,
    selection: Range<usize>,
    stops: Vec<(usize, usize)>,
    marked: usize,
    marked_chars: usize,
    active: bool,
    dragging: Rc<Cell<bool>>,
    form_field: Option<FormField>,
    font: FamilyId,
    font_size: f32,
    colors: Colors,
    layout: Option<Arc<Line>>,
    size: Option<Vector2F>,
    origin: Option<Point>,
    scroll: Rc<Cell<f32>>,
    offset: f32,
    fill_width: bool,
}

impl LineInput {
    fn x(&self, line: &Line, offset: usize) -> f32 {
        let index = self
            .stops
            .binary_search_by_key(&offset, |&(byte, _)| byte)
            .expect("caret is on a grapheme boundary");
        let chars = self.stops[index].1;
        line.caret_position_for_index(
            chars
                + if offset >= self.caret {
                    self.marked_chars
                } else {
                    0
                },
        )
    }
}

impl Element for LineInput {
    fn layout(
        &mut self,
        constraint: SizeConstraint,
        ctx: &mut LayoutContext,
        app: &AppContext,
    ) -> Vector2F {
        let text = if self.form_field == Some(FormField::Directory) && self.text.is_empty() {
            "Home (default)"
        } else {
            &self.text
        };
        let line = ctx.text_layout_cache.layout_line(
            text,
            LineStyle {
                font_size: self.font_size,
                line_height_ratio: DEFAULT_UI_LINE_HEIGHT_RATIO,
                baseline_ratio: DEFAULT_TOP_BOTTOM_RATIO,
                fixed_width_tab_size: None,
            },
            &[(
                0..text.chars().count(),
                StyleAndFont::new(self.font, Properties::default(), TextStyle::new()),
            )],
            f32::INFINITY,
            ClipConfig::end(),
            &app.font_cache().text_layout_system(),
        );
        let width = if self.fill_width && constraint.max.x().is_finite() {
            constraint.max.x()
        } else {
            (line.width + 2.).clamp(constraint.min.x(), constraint.max.x())
        };
        let size = vec2f(
            width,
            line.height().clamp(constraint.min.y(), constraint.max.y()),
        );
        if self.active {
            let caret = self.x(&line, self.caret);
            let minimum = (caret + 2. - width).max(0.);
            self.offset = self
                .scroll
                .get()
                .clamp(0., (line.width + 2. - width).max(0.))
                .clamp(minimum, caret.max(minimum));
            self.scroll.set(self.offset);
        }
        self.layout = Some(line);
        self.size = Some(size);
        size
    }

    fn after_layout(&mut self, _: &mut AfterLayoutContext, _: &AppContext) {}

    fn paint(&mut self, origin: Vector2F, ctx: &mut PaintContext, app: &AppContext) {
        let point = Point::from_vec2f(origin, ctx.scene.z_index());
        self.origin = Some(point);
        let (Some(line), Some(size)) = (&self.layout, self.size) else {
            return;
        };
        let Some(bounds) = ctx.scene.visible_rect(point, size) else {
            return;
        };
        ctx.scene.start_layer(ClipBounds::BoundedBy(bounds));
        let text_origin = origin - vec2f(self.offset, 0.);
        if self.active && !self.selection.is_empty() && self.marked == 0 {
            let a = self.x(line, self.selection.start);
            let b = self.x(line, self.selection.end);
            ctx.scene
                .draw_rect_without_hit_recording(RectF::new(
                    text_origin + vec2f(a.min(b), 0.),
                    vec2f((b - a).abs(), size.y()),
                ))
                .with_background(ColorU::new(
                    self.colors.accent.r,
                    self.colors.accent.g,
                    self.colors.accent.b,
                    100,
                ));
        }
        line.paint(
            RectF::new(text_origin, vec2f(line.width + 1., size.y())),
            &Default::default(),
            if self.text.is_empty() {
                self.colors.muted
            } else {
                self.colors.fg
            },
            app.font_cache(),
            ctx.scene,
        );
        if self.active {
            let caret = RectF::new(
                text_origin + vec2f(self.x(line, self.caret), 1.),
                vec2f(1., (size.y() - 2.).max(0.)),
            );
            ctx.scene
                .draw_rect_without_hit_recording(caret)
                .with_background(self.colors.fg);
            if self.form_field.is_some() {
                ctx.position_cache
                    .cache_position_for_one_frame("active_name_input".into(), caret);
            }
        }
        ctx.scene.stop_layer();
    }

    fn dispatch_event(
        &mut self,
        event: &DispatchedEvent,
        ctx: &mut EventContext,
        _: &AppContext,
    ) -> bool {
        let (Some(origin), Some(size), Some(line)) = (self.origin, self.size, &self.layout) else {
            return false;
        };
        let inside = |ctx: &EventContext, position| {
            ctx.visible_rect(origin, size)
                .is_some_and(|bounds| bounds.contains_point(position))
                && !ctx.is_covered(Point::from_vec2f(position, origin.z_index()))
        };
        let offset = |position: Vector2F| {
            let x = position.x() - origin.x() + self.offset;
            self.stops
                .iter()
                .map(|&(i, _)| i)
                .min_by(|&a, &b| {
                    (self.x(line, a) - x)
                        .abs()
                        .total_cmp(&(self.x(line, b) - x).abs())
                })
                .unwrap_or(0)
        };
        let pointer = match event.raw_event() {
            Event::DragAndDropFiles { paths, location }
                if self.form_field == Some(FormField::Directory) && inside(ctx, *location) =>
            {
                ctx.dispatch_typed_action(Action::DropDirectory(paths.clone()));
                return true;
            }
            Event::LeftMouseDown {
                position,
                modifiers,
                ..
            } if inside(ctx, *position) => {
                self.dragging.set(true);
                Pointer::Press(offset(*position), modifiers.shift && self.active)
            }
            Event::LeftMouseDragged { position, .. } if self.dragging.get() => {
                Pointer::Drag(offset(*position))
            }
            Event::LeftMouseUp { .. } if self.dragging.replace(false) => return true,
            Event::MouseMoved { position, .. } if inside(ctx, *position) => {
                ctx.set_cursor(Cursor::IBeam, origin.z_index());
                return true;
            }
            Event::RightMouseDown {
                position,
                shift: true,
                ..
            } if inside(ctx, *position) => {
                let mut value = self.text.clone();
                value.replace_range(self.caret..self.caret + self.marked, "");
                ctx.dispatch_typed_action(Action::CopyText(value));
                return true;
            }
            _ => return false,
        };
        ctx.dispatch_typed_action(Action::InputPointer(self.form_field, pointer));
        true
    }

    fn size(&self) -> Option<Vector2F> {
        self.size
    }
    fn origin(&self) -> Option<Point> {
        self.origin
    }
}

#[test]
fn renaming_a_conflicting_upload_preserves_the_directory() {
    for path in ["~/项目/日志.txt", "~/项目/"] {
        let mut input = Input::from(path);
        input.select_filename();
        input.insert("新日志.txt");
        assert_eq!(input.as_str(), "~/项目/新日志.txt");
    }
}

#[test]
fn edits_at_grapheme_boundaries_and_replaces_selection() {
    let mut input = Input::from("a👩‍💻e\u{301}中");
    input.navigate("left", false);
    input.navigate("left", true);
    input.navigate("left", true);
    assert_eq!(input.selected_or_all(), "👩‍💻e\u{301}");
    assert!(input.insert("字"));
    assert_eq!(input.as_str(), "a字中");
    assert!(input.delete(false));
    assert!(input.delete(true));
    assert_eq!(input.as_str(), "a");
}

#[test]
fn drag_selection_can_reverse_and_shift_click_extends_it() {
    let mut input = Input::from("abcd");
    input.pointer(Pointer::Press(2, false));
    input.pointer(Pointer::Drag(4));
    assert_eq!(input.selected_or_all(), "cd");
    input.pointer(Pointer::Drag(1));
    assert_eq!(input.selected_or_all(), "b");
    input.pointer(Pointer::Press(0, true));
    assert_eq!(input.selected_or_all(), "ab");
    input.navigate("right", false);
    assert!(!input.has_selection());
    input.insert("X");
    assert_eq!(input.as_str(), "abXcd");
}
