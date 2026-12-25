use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::native::TerminalRenderer;
use crate::terminal::{GridSize, Pointer, Session};
use crate::{Action, is_app_shortcut};
use alacritty::display::content::{RenderableCell, RenderableCellExtra, RenderableCursor};
use alacritty_terminal::command::CommandStatus;
use alacritty_terminal::term::{cell::Flags, color::Colors};
use alacritty_terminal::vte::ansi::{Color, CursorShape, Rgb};
use icu_normalizer::properties::CanonicalCompositionBorrowed;
use pathfinder_geometry::{
    rect::RectF,
    vector::{Vector2F, vec2f},
};
use std::sync::Arc;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use warpui::color::ColorU;
use warpui::elements::*;
use warpui::event::DispatchedEvent;
use warpui::image_cache::StaticImage;

// AppKit reports NSRange in UTF-16 code units, not bytes or terminal columns.
fn caret_columns(marked: &str, mut units: usize) -> usize {
    for (i, c) in marked.char_indices() {
        if units < c.len_utf16() {
            return marked[..i].width();
        }
        units -= c.len_utf16();
    }
    marked.width()
}

#[test]
fn ime_caret_respects_surrogate_pairs_and_cluster_widths() {
    assert_eq!(caret_columns("中🦀e\u{301}", 3), 4);
    assert_eq!(caret_columns("中🦀e\u{301}", 5), 5);
    assert_eq!(caret_columns("👩‍💻字", 5), 2);
}

#[cfg(target_os = "linux")]
fn ime_caret_units(text: &str, byte_offset: usize) -> usize {
    text[..text.floor_char_boundary(byte_offset)]
        .encode_utf16()
        .count()
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn wayland_ime_caret_uses_utf8_offsets() {
    let text = "中🦀e\u{301}";
    assert_eq!(caret_columns(text, ime_caret_units(text, 7)), 4);
    assert_eq!(caret_columns(text, ime_caret_units(text, 9)), 5);
}

pub fn palette(theme: crate::Colors, index: usize) -> Rgb {
    let rgb = |c: ColorU| Rgb {
        r: c.r,
        g: c.g,
        b: c.b,
    };
    let value = match index {
        0..16 => theme.ansi[index / 8][index % 8] >> 8,
        16..232 => {
            let n = index - 16;
            let level = |v: usize| if v == 0 { 0 } else { 55 + 40 * v as u8 };
            return Rgb {
                r: level(n / 36),
                g: level(n / 6 % 6),
                b: level(n % 6),
            };
        }
        232..=255 => 0x010101 * (8 + 10 * (index - 232) as u32),
        257 => return rgb(theme.bg),
        259..267 => theme.ansi[0][index - 259] >> 8,
        _ => return rgb(theme.fg),
    };
    Rgb {
        r: (value >> 16) as u8,
        g: (value >> 8) as u8,
        b: value as u8,
    }
}

fn color(theme: crate::Colors, colors: &Colors, value: Color) -> ColorU {
    let indexed = |n: usize| colors[n].unwrap_or_else(|| palette(theme, n));
    let rgb = match value {
        Color::Named(n) => indexed(n as usize),
        Color::Indexed(n) => indexed(n as usize),
        Color::Spec(rgb) => rgb,
    };
    ColorU::new(rgb.r, rgb.g, rgb.b, 255)
}

fn rgb(c: ColorU) -> alacritty::display::color::Rgb {
    Rgb {
        r: c.r,
        g: c.g,
        b: c.b,
    }
    .into()
}

struct PaneImage {
    dimensions: [i32; 2],
    scale: f32,
    image: Arc<StaticImage>,
    text_center: f32,
}

fn pixel_bounds(origin: Vector2F, size: Vector2F, scale: f32) -> RectF {
    let start = (origin * scale).round();
    let end = ((origin + size) * scale).round();
    RectF::new(start, end - start)
}

#[test]
fn split_images_match_physical_pixels_without_resampling() {
    for scale in [1., 2.] {
        let left = pixel_bounds(vec2f(260., 40.), vec2f(301.3, 607.8), scale);
        let right = pixel_bounds(vec2f(561.3, 40.), vec2f(466.7, 607.8), scale);
        assert_eq!(left.origin_x() + left.width(), right.origin_x());
        assert_eq!(right.origin_x(), right.origin_x().round());
        assert_eq!(left.width() + right.width(), 768. * scale);
        assert_eq!(right.height(), 608. * scale);
    }
}

pub(super) struct WorkspaceInput {
    pub child: Box<dyn Element>,
    pub empty: bool,
    pub hinting: bool,
    pub recording_shortcut: bool,
    pub hint_shortcut: crate::hints::Shortcut,
    pub hint_targets: crate::hints::Visible,
}

impl Element for WorkspaceInput {
    fn layout(
        &mut self,
        constraint: SizeConstraint,
        ctx: &mut LayoutContext,
        app: &AppContext,
    ) -> Vector2F {
        self.child.layout(constraint, ctx, app)
    }

    fn after_layout(&mut self, ctx: &mut AfterLayoutContext, app: &AppContext) {
        self.child.after_layout(ctx, app);
    }

    fn paint(&mut self, origin: Vector2F, ctx: &mut PaintContext, app: &AppContext) {
        self.hint_targets.borrow_mut().clear();
        self.child.paint(origin, ctx, app);
    }

    fn dispatch_event(
        &mut self,
        event: &DispatchedEvent,
        ctx: &mut EventContext,
        app: &AppContext,
    ) -> bool {
        let raw = event.raw_event();
        if let Event::KeyDown {
            keystroke,
            details,
            is_composing: false,
            ..
        } = raw
            && (self.recording_shortcut || keystroke.ctrl || keystroke.cmd)
        {
            let key = shortcut_key(keystroke, details.key_without_modifiers.as_deref());
            if self.recording_shortcut || self.hint_shortcut.matches(&key) {
                ctx.dispatch_typed_action(Action::Key(key, None));
                return true;
            }
        }
        if self.hinting || self.recording_shortcut {
            if dispatch_keyboard(raw, ctx, None, true) {
                return true;
            }
            if self.hinting
                && (raw.mouse_down_position().is_some() || matches!(raw, Event::ScrollWheel { .. }))
            {
                ctx.dispatch_typed_action(Action::CancelHints);
            }
        }
        self.child.dispatch_event(event, ctx, app)
            || (self.empty && dispatch_keyboard(raw, ctx, None, false))
    }

    fn size(&self) -> Option<Vector2F> {
        self.child.size()
    }

    fn origin(&self) -> Option<Point> {
        self.child.origin()
    }

    fn as_selectable_element(&self) -> Option<&dyn SelectableElement> {
        self.child.as_selectable_element()
    }
}

pub(super) type LastViewport = Rc<Cell<Option<(u64, [usize; 2])>>>;

pub(super) struct TmuxViewport {
    pub child: Box<dyn Element>,
    pub commands: crate::tmux::Commands,
    pub window: u64,
    pub cell: [u16; 2],
    pub last_size: LastViewport,
}

impl Element for TmuxViewport {
    fn layout(
        &mut self,
        constraint: SizeConstraint,
        ctx: &mut LayoutContext,
        app: &AppContext,
    ) -> Vector2F {
        let size = self.child.layout(constraint, ctx, app);
        let [width, height] = self.cell.map(f32::from);
        let [columns, rows] = [(size.x() / width) as usize, (size.y() / height) as usize];
        let viewport = Some((self.window, [columns, rows]));
        if columns >= 2
            && rows > 0
            && self.last_size.replace(viewport) != viewport
            && let Err(err) = self.commands.resize_viewport(self.window, columns, rows)
        {
            eprintln!("Cannot resize tmux workspace: {err}");
        }
        size
    }

    fn after_layout(&mut self, ctx: &mut AfterLayoutContext, app: &AppContext) {
        self.child.after_layout(ctx, app);
    }

    fn paint(&mut self, origin: Vector2F, ctx: &mut PaintContext, app: &AppContext) {
        self.child.paint(origin, ctx, app);
    }

    fn dispatch_event(
        &mut self,
        event: &DispatchedEvent,
        ctx: &mut EventContext,
        app: &AppContext,
    ) -> bool {
        self.child.dispatch_event(event, ctx, app)
    }

    fn size(&self) -> Option<Vector2F> {
        self.child.size()
    }

    fn origin(&self) -> Option<Point> {
        self.child.origin()
    }
}

const DEFAULT_COMMAND_DOT_DIAMETER: f32 = 6.;

pub struct Grid {
    pub link: Option<crate::links::Hit>,
    prefs: crate::Preferences,
    theme: crate::Colors,
    id: u64,
    session: Rc<Session>,
    renderer: Rc<RefCell<TerminalRenderer>>,
    cursor: Option<Rc<Cell<RectF>>>,
    marked: (String, usize),
    terminal_input: bool,
    origin: Option<Point>,
    size: Option<Vector2F>,
    cells: Vec<RenderableCell>,
    native_cursor: Option<RenderableCursor>,
    scratch: Vec<RenderableCell>,
    previous: Option<PaneImage>,
    cursor_offset: Vector2F,
    background: ColorU,
    pub(super) command_hover: Option<Rc<Cell<Option<usize>>>>,
    pub(super) command_gutter: f32,
    command_dots: Vec<(usize, CommandStatus)>,
    command_failure: Icon,
}

impl Grid {
    fn command_dot_diameter(&self) -> f32 {
        let font_scale =
            f32::from(self.prefs.font_size) / f32::from(crate::settings::DEFAULT_FONT_SIZE);
        (DEFAULT_COMMAND_DOT_DIAMETER * font_scale).min(self.command_gutter)
    }

    pub fn new(
        prefs: crate::Preferences,
        id: u64,
        session: Rc<Session>,
        renderer: Rc<RefCell<TerminalRenderer>>,
        cursor: Option<Rc<Cell<RectF>>>,
        terminal_input: bool,
        marked: (String, usize),
    ) -> Self {
        let theme = prefs.theme.colors();
        Self {
            link: None,
            theme,
            prefs,
            id,
            session,
            renderer,
            cursor,
            marked,
            terminal_input,
            origin: None,
            size: None,
            cells: vec![],
            scratch: vec![],
            native_cursor: None,
            previous: None,
            cursor_offset: Vector2F::zero(),
            background: ColorU::black(),
            command_hover: None,
            command_gutter: 0.,
            command_dots: Vec::new(),
            command_failure: Icon::new(
                "terminal-command-failure.svg",
                ColorU::from_u32(theme.ansi[0][1]),
            ),
        }
    }
}

impl Element for Grid {
    fn layout(
        &mut self,
        constraint: SizeConstraint,
        ctx: &mut LayoutContext,
        app: &AppContext,
    ) -> Vector2F {
        let size = constraint.max;
        self.size = Some(size);
        let [width, height] = self.prefs.cell.map(f32::from);
        self.session.resize(GridSize(
            ((size.x() / width) as usize).max(2),
            ((size.y() / height) as usize).max(1),
            self.prefs.cell,
        ));
        self.scratch.clear();
        let old_cursor = self.native_cursor;
        let old_background = self.background;
        self.native_cursor = None;
        let GridSize(cols, rows, _) = self.session.size.get();
        self.scratch.reserve(cols * rows);
        let term = self.session.grid.lock();
        let screen = term.renderable_content();
        self.command_dots.clear();
        if self.command_hover.is_some() {
            self.command_dots.extend(
                (0..rows).filter_map(|row| term.command_status(row).map(|status| (row, status))),
            );
            let diameter = self.command_dot_diameter();
            self.command_failure.layout(
                SizeConstraint::strict(vec2f(diameter, diameter)),
                ctx,
                app,
            );
        }
        let p = screen.cursor.point;
        self.cursor_offset = vec2f(
            p.column.0 as f32 * width,
            (p.line.0 + screen.display_offset as i32) as f32 * height,
        );
        self.background = color(
            self.theme,
            screen.colors,
            Color::Named(alacritty_terminal::vte::ansi::NamedColor::Background),
        );
        let (marked, caret) = &self.marked;
        let start = p.column.0.min(cols.saturating_sub(marked.width()));
        if !marked.is_empty() {
            self.cursor_offset = vec2f(
                (start + caret_columns(marked, *caret)).min(cols - 1) as f32 * width,
                self.cursor_offset.y(),
            );
        }
        let mut preedit = marked.chars().peekable();
        let mut composing = false;
        let mut skip = false;
        for cell in screen.display_iter {
            if skip {
                skip = false;
                continue;
            }
            let point =
                alacritty_terminal::term::point_to_viewport(screen.display_offset, cell.point)
                    .unwrap();
            let cursor = self.cursor.is_some()
                && cell.point == screen.cursor.point
                && screen.cursor.shape != CursorShape::Hidden;
            let selected = screen
                .selection
                .as_ref()
                .is_some_and(|s| s.contains(cell.point));
            let mut fg = color(self.theme, screen.colors, cell.fg);
            let mut bg = color(self.theme, screen.colors, cell.bg);
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if selected {
                bg = self.theme.selection;
            }
            if cursor && screen.cursor.shape == CursorShape::Block {
                std::mem::swap(&mut fg, &mut bg);
            } else if cursor {
                let width = if cell.flags.contains(Flags::WIDE_CHAR) {
                    2
                } else {
                    1
                };
                self.native_cursor = Some(RenderableCursor::new(
                    point,
                    screen.cursor.shape,
                    rgb(fg),
                    std::num::NonZeroU32::new(width).unwrap(),
                ));
            }
            composing |= cell.point.line == p.line && point.column.0 == start;
            let highlighted = self.link.as_ref().is_some_and(|hit| {
                hit.valid
                    && hit.size == self.session.size.get()
                    && hit.cells.contains(&(point.line * cols + point.column.0))
            });
            let (character, flags, zeros) = if composing && let Some(c) = preedit.next() {
                let mut flags = Flags::UNDERLINE;
                if c.width() == Some(2) {
                    flags.insert(Flags::WIDE_CHAR);
                    skip = point.column.0 + 1 < cols;
                }
                let mut zeros = Vec::new();
                while let Some(z) = preedit.next_if(|z| z.width() == Some(0)) {
                    zeros.push(z);
                }
                (c, flags, zeros)
            } else {
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER)
                    || (!highlighted
                        && cell.c == ' '
                        && bg == self.background
                        && !cell
                            .flags
                            .intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
                        && cell.zerowidth().is_none())
                {
                    continue;
                }
                (
                    cell.c,
                    if highlighted {
                        cell.flags | Flags::UNDERLINE
                    } else {
                        cell.flags
                    },
                    cell.zerowidth().unwrap_or_default().to_vec(),
                )
            };
            // Compose within a cell only; copied PTY text keeps the original code points.
            let mut character = character;
            let mut zeros = zeros;
            if let [mark] = zeros.as_slice()
                && let Some(composed) =
                    CanonicalCompositionBorrowed::new().compose(character, *mark)
            {
                character = composed;
                zeros.clear();
            }
            let hyperlink = cell.hyperlink();
            self.scratch.push(RenderableCell {
                point,
                character,
                flags,
                fg: rgb(fg),
                bg: rgb(bg),
                underline: rgb(fg),
                bg_alpha: if bg == self.background { 0. } else { 1. },
                extra: (!zeros.is_empty() || hyperlink.is_some()).then(|| {
                    Box::new(RenderableCellExtra {
                        zerowidth: (!zeros.is_empty()).then_some(zeros),
                        hyperlink,
                    })
                }),
            });
        }
        drop(term);
        if old_cursor != self.native_cursor
            || old_background != self.background
            || self.scratch != self.cells
        {
            self.previous = None;
            std::mem::swap(&mut self.cells, &mut self.scratch);
        }
        size
    }

    fn after_layout(&mut self, _: &mut AfterLayoutContext, _: &AppContext) {}

    fn paint(&mut self, origin: Vector2F, ctx: &mut PaintContext, app: &AppContext) {
        self.origin = Some(Point::from_vec2f(origin, ctx.scene.z_index()));
        let [width, height] = self.prefs.cell.map(f32::from);
        let cell = vec2f(width, height);
        if let Some(cursor) = &self.cursor {
            cursor.set(RectF::new(origin + self.cursor_offset, cell));
        }
        let size = self.size.unwrap();
        let scale = ctx.scene.scale_factor();
        let pixels = pixel_bounds(origin, size, scale);
        let dimensions = [pixels.width() as i32, pixels.height() as i32];
        if dimensions[0] <= 0 || dimensions[1] <= 0 {
            return;
        }
        if self
            .previous
            .as_ref()
            .is_none_or(|p| p.dimensions != dimensions || p.scale != scale)
        {
            let mut renderer = self.renderer.borrow_mut();
            let (image, text_center) = match renderer.draw(
                dimensions,
                scale,
                &self.prefs,
                rgb(self.background),
                self.cells.iter().cloned(),
                self.native_cursor,
            ) {
                Ok(image) => image,
                Err(error) => {
                    renderer.report_failure(error);
                    return;
                }
            };
            self.previous = Some(PaneImage {
                dimensions,
                scale,
                image,
                text_center,
            });
        }
        let pane = self.previous.as_ref().unwrap();
        let image_bounds = pixels * (1. / scale);
        // Match each GL texel to a device pixel, including fractional split positions.
        ctx.scene
            .draw_image(image_bounds, pane.image.clone(), 1., Default::default());
        let diameter = self.command_dot_diameter();
        let radius = diameter / 2.;
        for &(row, status) in &self.command_dots {
            let top_left = vec2f(
                origin.x() - self.command_gutter / 2. - radius,
                image_bounds.origin_y() + row as f32 * height + pane.text_center - radius,
            );
            if matches!(status, CommandStatus::Exited(code) if code != 0) {
                self.command_failure.paint(top_left, ctx, app);
            } else {
                let dot = ctx
                    .scene
                    .draw_rect_without_hit_recording(RectF::new(
                        top_left,
                        vec2f(diameter, diameter),
                    ))
                    .with_corner_radius(CornerRadius::with_all(Radius::Pixels(radius)));
                if status == CommandStatus::Exited(0) {
                    dot.with_background(ColorU::from_u32(self.theme.ansi[0][2]));
                } else {
                    let stroke = diameter / DEFAULT_COMMAND_DOT_DIAMETER;
                    dot.with_border(Border::all(stroke).with_border_color(self.theme.muted));
                }
            }
        }
    }
    fn size(&self) -> Option<Vector2F> {
        self.size
    }
    fn origin(&self) -> Option<Point> {
        self.origin
    }
    fn dispatch_event(
        &mut self,
        event: &DispatchedEvent,
        ctx: &mut EventContext,
        _: &AppContext,
    ) -> bool {
        if self.cursor.is_some()
            && dispatch_keyboard(
                event.raw_event(),
                ctx,
                self.terminal_input.then_some(self.session.as_ref()),
                false,
            )
        {
            return true;
        }
        self.dispatch_pointer(event, ctx)
    }
}

fn shortcut_key(
    key: &warpui::keymap::Keystroke,
    unmodified: Option<&str>,
) -> warpui::keymap::Keystroke {
    let mut key = key.clone();
    if cfg!(target_os = "linux") {
        key.key = unmodified.unwrap_or(&key.key).to_ascii_lowercase();
    }
    key
}

fn dispatch_keyboard(
    event: &Event,
    ctx: &mut EventContext,
    session: Option<&Session>,
    hinting: bool,
) -> bool {
    let action = match event {
        Event::KeyDown {
            keystroke,
            is_composing: false,
            chars,
            details,
        } => {
            let shortcut_key = shortcut_key(keystroke, details.key_without_modifiers.as_deref());
            let shortcut = is_app_shortcut(&shortcut_key);
            if hinting {
                ctx.dispatch_typed_action(Action::Key(
                    if shortcut {
                        shortcut_key
                    } else {
                        keystroke.clone()
                    },
                    None,
                ));
                // A handled KeyDown also suppresses the platform's TypedCharacters fallback.
                return true;
            }
            let mode = if let Some(session) = session
                && !shortcut
                && !keystroke.cmd
            {
                *session.grid.lock().mode()
            } else {
                alacritty_terminal::term::TermMode::empty()
            };
            let sequence = crate::terminal::encode(
                keystroke,
                mode,
                details.key_without_modifiers.as_deref(),
                chars,
            );
            if !shortcut && !keystroke.cmd && !keystroke.ctrl && sequence.is_none() {
                return false;
            }
            if shortcut {
                Action::Key(shortcut_key, None)
            } else {
                Action::Key(keystroke.clone(), sequence)
            }
        }
        Event::KeyDown { .. }
        | Event::TypedCharacters { .. }
        | Event::SetMarkedText { .. }
        | Event::ClearMarkedText
            if hinting =>
        {
            return true;
        }
        Event::TypedCharacters { chars } => Action::Text(chars.clone()),
        Event::SetMarkedText {
            marked_text,
            selected_range,
        } => {
            #[cfg(target_os = "macos")]
            let caret = selected_range.end;
            #[cfg(target_os = "linux")]
            let caret = ime_caret_units(marked_text, selected_range.end);
            Action::Marked(marked_text.clone(), caret)
        }
        Event::ClearMarkedText => Action::Marked(String::new(), 0),
        _ => return false,
    };
    ctx.dispatch_typed_action(action);
    true
}

impl Grid {
    fn dispatch_pointer(&mut self, event: &DispatchedEvent, ctx: &mut EventContext) -> bool {
        let action = match event.raw_event() {
            Event::DragAndDropFiles { paths, location } => {
                let Some(z) = self.z_index() else {
                    return false;
                };
                if !self.bounds().is_some_and(|b| b.contains_point(*location))
                    || ctx.is_covered(Point::from_vec2f(*location, z))
                {
                    return false;
                }
                Action::DropTerminalFiles(self.id, paths.clone())
            }
            Event::ScrollWheel {
                position,
                modifiers,
                delta,
                precise,
            } if (modifiers.ctrl || modifiers.cmd) && delta.y() != 0. => {
                if !self
                    .bounds()
                    .is_some_and(|bounds| bounds.contains_point(*position))
                {
                    return false;
                }
                Action::ZoomPane(self.id, delta.y(), *precise)
            }
            other => {
                let Some(bounds) = self.bounds() else {
                    return false;
                };
                if let Event::MouseMoved { position, .. } = other
                    && let Some(hover) = &self.command_hover
                {
                    let local = *position - bounds.origin();
                    let row = if (-self.command_gutter..0.).contains(&local.x())
                        && (0. ..bounds.height()).contains(&local.y())
                        && self
                            .z_index()
                            .is_some_and(|z| !ctx.is_covered(Point::from_vec2f(*position, z)))
                    {
                        let row = (local.y() / f32::from(self.prefs.cell[1])) as usize;
                        self.command_dots
                            .iter()
                            .any(|&(marked, _)| marked == row)
                            .then_some(row)
                    } else {
                        None
                    };
                    if hover.replace(row) != row {
                        ctx.notify();
                    }
                }
                if let Event::MouseMoved {
                    position,
                    is_synthetic,
                    ..
                } = other
                    && bounds.contains_point(*position)
                    && let Some(z) = self.z_index()
                    && !ctx.is_covered(Point::from_vec2f(*position, z))
                {
                    use warpui::platform::Cursor;
                    let position = *position - bounds.origin();
                    let hit = if *is_synthetic {
                        let size = self.session.size.get();
                        self.link
                            .clone()
                            .filter(|hit| hit.is_openable() || hit.contains(size, position))
                            .map(|mut hit| {
                                hit.valid &= hit.size == size;
                                hit
                            })
                    } else {
                        self.session.link_at(self.id, position)
                    };
                    ctx.set_cursor(
                        if hit.as_ref().is_some_and(|h| h.valid && h.is_openable()) {
                            Cursor::PointingHand
                        } else {
                            Cursor::IBeam
                        },
                        z,
                    );
                    // The view may already have a pending remote check that this frame does not show.
                    if (self.session.remote && !is_synthetic) || hit != self.link {
                        ctx.dispatch_typed_action(Action::HoverLink(self.id, hit));
                    }
                }
                let open = matches!(other, Event::LeftMouseDown { modifiers, .. }
                    if crate::links::open_modifier(modifiers.cmd, modifiers.ctrl, modifiers.shift));
                let (position, shift, event) = match other {
                    Event::MouseMoved {
                        position,
                        shift: false,
                        is_synthetic: false,
                        ..
                    } if self
                        .session
                        .grid
                        .lock()
                        .mode()
                        .contains(alacritty_terminal::term::TermMode::MOUSE_MOTION) =>
                    {
                        (position, false, Pointer::Motion)
                    }
                    Event::RightMouseDown {
                        position, shift, ..
                    } => (position, *shift, Pointer::Right(*position)),
                    Event::MiddleMouseDown {
                        position, shift, ..
                    } => (position, *shift, Pointer::Middle),
                    Event::LeftMouseDown {
                        position,
                        modifiers,
                        click_count,
                        ..
                    } => (position, modifiers.shift, Pointer::Press(*click_count)),
                    Event::LeftMouseDragged {
                        position,
                        modifiers,
                    } => (position, modifiers.shift, Pointer::Drag),
                    Event::LeftMouseUp {
                        position,
                        modifiers,
                    } => (position, modifiers.shift, Pointer::Release),
                    Event::ScrollWheel {
                        position,
                        modifiers,
                        delta,
                        precise,
                    } if delta.y() != 0. => {
                        let lines = if *precise {
                            delta.y() / f32::from(self.prefs.cell[1])
                        } else {
                            delta.y() * 3.
                        };
                        (
                            position,
                            modifiers.shift,
                            Pointer::Scroll(
                                lines.abs().ceil().min(100.) as i32 * lines.signum() as i32,
                            ),
                        )
                    }
                    _ => return false,
                };
                if !bounds.contains_point(*position) {
                    return false;
                }
                let local = *position - bounds.origin();
                Action::Mouse(self.id, local.x(), local.y(), event, shift, open)
            }
        };
        ctx.dispatch_typed_action(action);
        true
    }
}
