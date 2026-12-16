//! One private, software-rendered Wayland display per embedded command.
use std::{
    cell::{Cell, RefCell},
    os::fd::{AsFd, OwnedFd},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use alacritty_terminal::tty;
use anyhow::{Context, Result};
use pathfinder_geometry::{rect::RectF, vector::Vector2F};
use smithay::{
    backend::{
        allocator::Fourcc,
        input::{Axis, ButtonState, KeyState},
        renderer::{
            Bind, Color32F, Frame, Offscreen, Renderer,
            element::{AsRenderElements, surface::WaylandSurfaceRenderElement},
            pixman::PixmanRenderer,
            utils::{draw_render_elements, on_commit_buffer_handler},
        },
    },
    delegate_compositor, delegate_data_device, delegate_output, delegate_seat, delegate_shm,
    delegate_xdg_shell,
    desktop::{PopupManager, Window, WindowSurfaceType},
    input::{
        Seat, SeatHandler, SeatState,
        keyboard::{FilterResult, KeyboardHandle},
        pointer::{AxisFrame, ButtonEvent, MotionEvent, PointerHandle},
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::{
        calloop::{self, EventLoop, Interest, PostAction, channel, generic::Generic},
        pixman,
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            Client, Display, DisplayHandle, Resource,
            backend::ClientData,
            protocol::{wl_buffer::WlBuffer, wl_seat::WlSeat, wl_surface::WlSurface},
        },
    },
    utils::{Logical, Rectangle, SERIAL_COUNTER, Serial, Size, Transform},
    wayland::{
        buffer::BufferHandler,
        compositor::{CompositorClientState, CompositorHandler, CompositorState},
        output::OutputHandler,
        selection::{
            SelectionHandler,
            data_device::{
                ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
                set_data_device_focus,
            },
        },
        shell::xdg::{
            PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
        },
        shm::{ShmHandler, ShmState},
        socket::ListeningSocketSource,
    },
};
use warpui::{
    ViewContext, elements::*, event::DispatchedEvent, image_cache::StaticImage, keymap::Keystroke,
};

use crate::{Action, Workspace};

enum Input {
    Resize(i32, i32),
    Pointer(f64, f64, Mouse),
    Key(Keystroke),
}

enum Mouse {
    Move,
    Button(u32, bool),
    Scroll(f64, f64),
}

type Picture = Option<Arc<StaticImage>>;

pub(super) struct Gui {
    input: channel::Sender<Input>,
    picture: RefCell<Picture>,
    size: Cell<(i32, i32)>,
    dragging: Cell<bool>,
}

impl Gui {
    pub fn start(options: &mut tty::Options, ctx: &mut ViewContext<Workspace>) -> Result<Rc<Self>> {
        let name = format!("fterm-{}", uuid::Uuid::new_v4());
        let listener = ListeningSocketSource::with_name(&name)?;
        let (input, events) = channel::channel();
        let (frames, updates) = async_channel::bounded(1);
        let (ready, startup) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("fterm-wayland".into())
            .spawn(move || {
                if let Err(error) = serve(listener, events, &frames, &ready) {
                    let message = format!("{error:#}");
                    if ready.send(Err(message.clone())).is_err() {
                        let _ = frames.force_send(Err(message));
                    }
                }
            })?;
        startup.recv()?.map_err(anyhow::Error::msg)?;
        drop(startup);
        for (key, value) in [
            ("WAYLAND_DISPLAY", name.as_str()),
            ("DISPLAY", ""),
            ("GDK_BACKEND", "wayland"),
            ("QT_QPA_PLATFORM", "wayland"),
            ("GDK_DISABLE", "gl,vulkan"),
            ("GSK_RENDERER", "cairo"),
            ("MOZ_ENABLE_WAYLAND", "1"),
        ] {
            options.env.insert(key.into(), value.into());
        }
        let gui = Rc::new(Self {
            input,
            picture: RefCell::new(None),
            size: Cell::new((0, 0)),
            dragging: Cell::new(false),
        });
        let weak = Rc::downgrade(&gui);
        ctx.spawn_stream_local(
            updates,
            move |view: &mut Workspace, result, ctx| {
                let Some(gui) = weak.upgrade() else { return };
                let was_mapped = gui.mapped();
                match result {
                    Ok(image) => {
                        *gui.picture.borrow_mut() = image;
                        if was_mapped == gui.mapped() {
                            if was_mapped
                                && view.current().is_some_and(|tab| {
                                    tab.panes.iter().any(|pane| {
                                        pane.gui
                                            .as_ref()
                                            .is_some_and(|current| Rc::ptr_eq(current, &gui))
                                    })
                                })
                                && let Some(window) = ctx.windows().platform_window(ctx.window_id())
                            {
                                window.as_ctx().request_redraw();
                            }
                            return;
                        }
                    }
                    Err(message) => {
                        gui.picture.replace(None);
                        view.panel
                            .report_error(format!("Embedded Wayland display failed: {message}"));
                    }
                }
                ctx.notify();
            },
            |_, _| {},
        );
        Ok(gui)
    }

    pub fn mapped(&self) -> bool {
        self.picture.borrow().is_some()
    }

    pub fn view(
        self: &Rc<Self>,
        terminal: Box<dyn Element>,
        id: u64,
        focused: bool,
        input: bool,
    ) -> Box<dyn Element> {
        if !self.mapped() {
            return terminal;
        }
        SavePosition::new(
            Surface {
                gui: self.clone(),
                id,
                focused,
                input,
                origin: None,
                size: None,
            }
            .finish(),
            &format!("embedded_{id}"),
        )
        .for_single_frame()
        .finish()
    }

    fn send(&self, input: Input) {
        // The worker reports failures over the frame channel.
        let _ = self.input.send(input);
    }
}

struct Surface {
    gui: Rc<Gui>,
    id: u64,
    focused: bool,
    input: bool,
    origin: Option<Point>,
    size: Option<Vector2F>,
}

impl Element for Surface {
    fn layout(
        &mut self,
        constraint: SizeConstraint,
        _: &mut LayoutContext,
        _: &AppContext,
    ) -> Vector2F {
        let size = constraint.max;
        let dimensions = (
            (size.x() as i32).clamp(1, 8192),
            (size.y() as i32).clamp(1, 8192),
        );
        if self.gui.size.replace(dimensions) != dimensions {
            self.gui.send(Input::Resize(dimensions.0, dimensions.1));
        }
        self.size = Some(size);
        size
    }

    fn after_layout(&mut self, _: &mut AfterLayoutContext, _: &AppContext) {}
    fn size(&self) -> Option<Vector2F> {
        self.size
    }
    fn origin(&self) -> Option<Point> {
        self.origin
    }

    fn paint(&mut self, origin: Vector2F, ctx: &mut PaintContext, _: &AppContext) {
        self.origin = Some(Point::from_vec2f(origin, ctx.scene.z_index()));
        if let Some(image) = self.gui.picture.borrow().clone() {
            ctx.scene.draw_image(
                RectF::new(origin, self.size.unwrap()),
                image,
                1.,
                Default::default(),
            );
        }
    }

    fn dispatch_event(
        &mut self,
        event: &DispatchedEvent,
        ctx: &mut EventContext,
        _: &AppContext,
    ) -> bool {
        let raw = event.raw_event();
        if self.focused {
            if !self.input {
                return crate::grid::dispatch_keyboard(raw, ctx, None, false);
            }
            match raw {
                Event::KeyDown {
                    keystroke, details, ..
                } => {
                    let mut key = keystroke.clone();
                    if let Some(base) = &details.key_without_modifiers {
                        key.key = base.to_ascii_lowercase();
                    }
                    if crate::is_app_shortcut(&key)
                        && !matches!(key.key.as_str(), "f" | "g" | "c" | "v")
                    {
                        ctx.dispatch_typed_action(Action::Key(key, None));
                    } else {
                        self.gui.send(Input::Key(key));
                    }
                    return true;
                }
                Event::TypedCharacters { .. }
                | Event::SetMarkedText { .. }
                | Event::ClearMarkedText => return true,
                _ => {}
            }
        }
        let Some(bounds) = self.bounds() else {
            return false;
        };
        let (pos, mouse) = match raw {
            Event::LeftMouseDown { position, .. } => (position, Mouse::Button(0x110, true)),
            Event::LeftMouseUp { position, .. } if self.gui.dragging.get() => {
                (position, Mouse::Button(0x110, false))
            }
            Event::MouseMoved { position, .. } | Event::LeftMouseDragged { position, .. } => {
                (position, Mouse::Move)
            }
            Event::RightMouseDown { position, .. } => (position, Mouse::Button(0x111, true)),
            Event::MiddleMouseDown { position, .. } => (position, Mouse::Button(0x112, true)),
            Event::ScrollWheel {
                position,
                delta,
                precise,
                ..
            } => {
                let factor = if *precise { -1. } else { -15. };
                (
                    position,
                    Mouse::Scroll(delta.x() as f64 * factor, delta.y() as f64 * factor),
                )
            }
            _ => return false,
        };
        if !bounds.contains_point(*pos) && !self.gui.dragging.get() {
            return false;
        }
        if let Mouse::Button(code, down) = mouse {
            if down && !self.focused {
                ctx.dispatch_typed_action(Action::Focus(self.id));
            }
            if code == 0x110 {
                self.gui.dragging.set(down);
            }
        }
        let local = *pos - bounds.origin();
        self.gui
            .send(Input::Pointer(local.x().into(), local.y().into(), mouse));
        true
    }
}

struct Desktop {
    handle: DisplayHandle,
    compositor: CompositorState,
    shell: XdgShellState,
    shm: ShmState,
    data: DataDeviceState,
    seats: SeatState<Self>,
    keyboard: KeyboardHandle<Self>,
    pointer: PointerHandle<Self>,
    output: Output,
    size: Size<i32, Logical>,
    windows: Vec<Window>,
    popups: PopupManager,
    start: Instant,
    dirty: bool,
    stopped: bool,
}

impl Desktop {
    fn new(handle: DisplayHandle) -> Result<Self> {
        let mut seats = SeatState::new();
        let mut seat = seats.new_wl_seat(&handle, "fterm");
        let keyboard = seat
            .add_keyboard(Default::default(), 300, 25)
            .map_err(|error| anyhow::anyhow!("Keyboard setup: {error:?}"))?;
        let output = Output::new(
            "fterm".into(),
            PhysicalProperties {
                size: (270, 180).into(),
                subpixel: Subpixel::Unknown,
                make: "fterm".into(),
                model: "Embedded".into(),
            },
        );
        output.create_global::<Self>(&handle);
        let mut desktop = Self {
            compositor: CompositorState::new::<Self>(&handle),
            shell: XdgShellState::new::<Self>(&handle),
            shm: ShmState::new::<Self>(&handle, vec![]),
            data: DataDeviceState::new::<Self>(&handle),
            seats,
            keyboard,
            pointer: seat.add_pointer(),
            handle,
            output,
            size: (0, 0).into(),
            windows: Vec::new(),
            popups: PopupManager::default(),
            start: Instant::now(),
            dirty: false,
            stopped: false,
        };
        desktop.resize(800, 600);
        Ok(desktop)
    }

    fn resize(&mut self, width: i32, height: i32) {
        self.size = (width, height).into();
        let mode = Mode {
            size: (width, height).into(),
            refresh: 60_000,
        };
        self.output
            .change_current_state(Some(mode), None, None, None);
        self.output.set_preferred(mode);
        for surface in self.shell.toplevel_surfaces() {
            surface.with_pending_state(|state| state.size = Some(self.size));
            surface.send_pending_configure();
        }
        self.dirty = true;
    }

    fn input(&mut self, event: Input) {
        let time = self.start.elapsed().as_millis() as u32;
        match event {
            Input::Resize(w, h) => self.resize(w, h),
            Input::Key(key) => {
                let Some(code) = keycode(&key.key) else {
                    return;
                };
                let keyboard = self.keyboard.clone();
                let codes = [
                    (key.ctrl, 29),
                    (key.shift, 42),
                    (key.alt, 56),
                    (key.meta, 125),
                    (true, code),
                ];
                let mut send = |code: u32, state| {
                    keyboard.input::<(), _>(
                        self,
                        (code + 8).into(),
                        state,
                        SERIAL_COUNTER.next_serial(),
                        time,
                        |_, _, _| FilterResult::Forward,
                    )
                };
                for (pressed, code) in codes {
                    if pressed {
                        send(code, KeyState::Pressed);
                    }
                }
                for (pressed, code) in codes.into_iter().rev() {
                    if pressed {
                        send(code, KeyState::Released);
                    }
                }
            }
            Input::Pointer(x, y, mouse) => {
                let pointer = self.pointer.clone();
                let focus = self
                    .windows
                    .iter()
                    .rev()
                    .find_map(|window| window.surface_under((x, y), WindowSurfaceType::ALL))
                    .map(|(surface, point)| (surface, point.to_f64()));
                pointer.motion(
                    self,
                    focus,
                    &MotionEvent {
                        location: (x, y).into(),
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                    },
                );
                match mouse {
                    Mouse::Move => {}
                    Mouse::Button(button, down) => {
                        let mut button_event = ButtonEvent {
                            button,
                            serial: SERIAL_COUNTER.next_serial(),
                            time,
                            state: if down {
                                ButtonState::Pressed
                            } else {
                                ButtonState::Released
                            },
                        };
                        pointer.button(self, &button_event);
                        if button != 0x110 {
                            button_event.state = ButtonState::Released;
                            button_event.serial = SERIAL_COUNTER.next_serial();
                            pointer.button(self, &button_event);
                        }
                    }
                    Mouse::Scroll(x, y) => {
                        pointer.axis(
                            self,
                            AxisFrame::new(time)
                                .value(Axis::Horizontal, x)
                                .value(Axis::Vertical, y),
                        );
                    }
                }
                pointer.frame(self);
            }
        }
    }

    fn draw(&mut self, renderer: &mut PixmanRenderer) -> Result<Picture> {
        self.popups.cleanup();
        let mut elements: Vec<WaylandSurfaceRenderElement<PixmanRenderer>> = Vec::new();
        for window in self.windows.iter().rev() {
            window.on_commit();
            elements.extend(window.render_elements::<WaylandSurfaceRenderElement<_>>(
                renderer,
                (0, 0).into(),
                1.0.into(),
                1.0,
            ));
        }
        let picture = if elements.is_empty() {
            None
        } else {
            let (w, h) = (self.size.w, self.size.h);
            let mut image: pixman::Image<'static, 'static> =
                renderer.create_buffer(Fourcc::Abgr8888, (w, h).into())?;
            {
                let mut target = renderer.bind(&mut image)?;
                let mut frame = renderer.render(&mut target, (w, h).into(), Transform::Normal)?;
                let damage = [Rectangle::from_size((w, h).into())];
                frame.clear(Color32F::new(0., 0., 0., 1.), &damage)?;
                draw_render_elements(&mut frame, 1.0, &elements, &damage)?;
                let _ = frame.finish()?;
            }
            // Pixman owns this 32-bit RGBA buffer until the copy completes.
            anyhow::ensure!(
                image.stride() == w as usize * 4,
                "Unexpected Pixman RGBA stride"
            );
            let rgba = unsafe {
                std::slice::from_raw_parts(image.data().cast::<u8>(), image.stride() * h as usize)
                    .to_vec()
            };
            Some(Arc::new(StaticImage::from_rgba(w as u32, h as u32, rgba)))
        };
        for window in &self.windows {
            window.send_frame(&self.output, self.start.elapsed(), None, |_, _| {
                Some(self.output.clone())
            });
        }
        Ok(picture)
    }
}

fn serve(
    listener: ListeningSocketSource,
    events: channel::Channel<Input>,
    frames: &async_channel::Sender<Result<Picture, String>>,
    ready: &std::sync::mpsc::Sender<Result<(), String>>,
) -> Result<()> {
    let mut display = Display::<Desktop>::new()?;
    let mut desktop = Desktop::new(display.handle())?;
    let mut renderer = PixmanRenderer::new()?;
    let mut event_loop = EventLoop::<Desktop>::try_new()?;
    let handle = event_loop.handle();
    handle
        .insert_source(listener, |stream, _, state| {
            if let Err(error) = state
                .handle
                .insert_client(stream, Arc::new(ClientState::default()))
            {
                eprintln!("Cannot accept embedded Wayland client: {error}");
            }
        })
        .map_err(|err| err.error)?;
    handle
        .insert_source(events, |event, _, state| match event {
            channel::Event::Msg(input) => state.input(input),
            channel::Event::Closed => state.stopped = true,
        })
        .map_err(|err| err.error)?;
    let socket = display.as_fd().try_clone_to_owned()?;
    handle
        .insert_source(
            Generic::new(socket, Interest::READ, calloop::Mode::Level),
            |_, _, _| Ok(PostAction::Continue),
        )
        .map_err(|err| err.error)?;
    ready.send(Ok(())).context("Command cancelled")?;
    let mut next_frame = Instant::now();
    while !desktop.stopped {
        let timeout = desktop
            .dirty
            .then(|| next_frame.saturating_duration_since(Instant::now()));
        event_loop.dispatch(timeout, &mut desktop)?;
        display.dispatch_clients(&mut desktop)?;
        if desktop.dirty && Instant::now() >= next_frame {
            desktop.dirty = false;
            let picture = desktop.draw(&mut renderer)?;
            if frames.force_send(Ok(picture)).is_err() {
                break;
            }
            next_frame = Instant::now() + Duration::from_millis(16);
        }
        display.flush_clients()?;
    }
    Ok(())
}

#[derive(Default)]
struct ClientState(CompositorClientState);
impl ClientData for ClientState {}

impl CompositorHandler for Desktop {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }
    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().expect("embedded client").0
    }
    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        self.popups.commit(surface);
        self.output.enter(surface);
        self.dirty = true;
    }
}

impl XdgShellHandler for Desktop {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.shell
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        surface.with_pending_state(|state| {
            state.states.set(xdg_toplevel::State::Activated);
            state.states.set(xdg_toplevel::State::Maximized);
            state.size = Some(self.size);
        });
        surface.send_configure();
        self.keyboard.clone().set_focus(
            self,
            Some(surface.wl_surface().clone()),
            SERIAL_COUNTER.next_serial(),
        );
        self.windows.push(Window::new_wayland_window(surface));
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.windows
            .retain(|window| window.toplevel() != Some(&surface));
        let focus = self
            .windows
            .last()
            .and_then(Window::toplevel)
            .map(|surface| surface.wl_surface().clone());
        self.keyboard
            .clone()
            .set_focus(self, focus, SERIAL_COUNTER.next_serial());
        self.dirty = true;
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_unconstrained_geometry(Rectangle::from_size(self.size))
        });
        if self.popups.track_popup(surface.clone().into()).is_err()
            || surface.send_configure().is_err()
        {
            surface.send_popup_done();
        }
    }
    fn popup_destroyed(&mut self, _: PopupSurface) {
        self.dirty = true;
    }
    fn grab(&mut self, _: PopupSurface, _: WlSeat, _: Serial) {}
    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_unconstrained_geometry(Rectangle::from_size(self.size))
        });
        surface.send_repositioned(token);
    }
}

impl SeatHandler for Desktop {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;
    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seats
    }
    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        set_data_device_focus::<Self>(&self.handle, seat, focused.and_then(Resource::client));
    }
}
impl OutputHandler for Desktop {}
impl BufferHandler for Desktop {
    fn buffer_destroyed(&mut self, _: &WlBuffer) {}
}
impl ShmHandler for Desktop {
    fn shm_state(&self) -> &ShmState {
        &self.shm
    }
}
impl SelectionHandler for Desktop {
    type SelectionUserData = ();
}
impl DataDeviceHandler for Desktop {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data
    }
}
impl ClientDndGrabHandler for Desktop {}
impl ServerDndGrabHandler for Desktop {
    fn send(&mut self, _: String, _: OwnedFd, _: Seat<Self>) {}
}
delegate_output!(Desktop);
delegate_xdg_shell!(Desktop);
delegate_compositor!(Desktop);
delegate_shm!(Desktop);
delegate_seat!(Desktop);
delegate_data_device!(Desktop);

// WarpUI exposes logical keystrokes, not hardware press/release events.
fn keycode(key: &str) -> Option<u32> {
    for (start, row) in [
        (2, "1234567890-="),
        (16, "qwertyuiop[]"),
        (30, "asdfghjkl;'`"),
        (43, "\\zxcvbnm,./"),
    ] {
        if key.len() == 1
            && let Some(index) = row.find(key)
        {
            return Some(start + index as u32);
        }
    }
    Some(match key {
        "escape" => 1,
        "backspace" => 14,
        "tab" => 15,
        "enter" | "numpadenter" => 28,
        "space" | " " => 57,
        "home" => 102,
        "up" => 103,
        "pageup" => 104,
        "left" => 105,
        "right" => 106,
        "end" => 107,
        "down" => 108,
        "pagedown" => 109,
        "insert" => 110,
        "delete" => 111,
        "f11" => 87,
        "f12" => 88,
        _ => {
            58 + key
                .strip_prefix('f')?
                .parse::<u32>()
                .ok()
                .filter(|v| (1..=10).contains(v))?
        }
    })
}
