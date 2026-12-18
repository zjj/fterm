use crate::{Source, Workspace};
use uuid::Uuid;
use warpui::{AppContext, ViewContext};

const BODY: &str = "A background terminal rang.";

#[derive(Default)]
pub(super) struct Bell {
    pub unread: bool,
    notification: Option<Uuid>,
}

impl Bell {
    pub fn folded<'a>(collapsed: bool, mut children: impl Iterator<Item = &'a Bell>) -> bool {
        collapsed && children.any(|bell| bell.unread)
    }

    fn ring(&mut self, focused: bool, current: bool) -> bool {
        if focused && current || self.unread {
            return false;
        }
        self.unread = true;
        true
    }

    pub fn clear(&mut self) {
        self.unread = false;
    }
}

fn focused(ctx: &ViewContext<Workspace>) -> bool {
    ctx.windows().active_window() == Some(ctx.window_id()) && ctx.windows().app_is_active()
}

pub(super) fn activated(ctx: &mut AppContext) {
    if let Some(id) = ctx.windows().active_window()
        && let Some(view) = ctx.root_view::<Workspace>(id)
    {
        view.update(ctx, |workspace, ctx| workspace.read_current(ctx));
    }
}

impl Workspace {
    pub(super) fn read_current(&mut self, ctx: &mut ViewContext<Self>) {
        if let Some(i) = self.index(self.active)
            && self.tabs[i].bell.unread
            && focused(ctx)
        {
            self.tabs[i].bell.clear();
            ctx.notify();
        }
    }

    pub(super) fn ring(&mut self, source: Source, pane: u64, ctx: &mut ViewContext<Self>) {
        self.in_source(source, |view, foreground| {
            let Some(i) = view.owner(pane) else { return };
            let current = foreground && view.tabs[i].id == view.active;
            if !view.tabs[i].bell.ring(focused(ctx), current) {
                return;
            }
            ctx.notify();
            if view.prefs.notify_on_bell {
                let title = view.notification_title(source.workspace, &view.tabs[i]);
                let token = *view.tabs[i]
                    .bell
                    .notification
                    .get_or_insert_with(Uuid::new_v4);
                send(title, token, ctx);
            }
        });
    }

    fn notification_target(&self, token: Uuid) -> Option<(Source, u64)> {
        self.source
            .map(|source| (source, &self.tabs))
            .into_iter()
            .chain(
                self.parked
                    .iter()
                    .map(|(&source, view)| (source, &view.tabs)),
            )
            .find_map(|(source, tabs)| {
                tabs.iter()
                    .find(|tab| tab.bell.notification == Some(token))
                    .map(|tab| (source, tab.id))
            })
    }

    fn open_notification(&mut self, (source, tab): (Source, u64), ctx: &mut ViewContext<Self>) {
        if let Some(view) = self.parked.remove(&source) {
            self.switch_terminal(source, view);
        }
        self.choose_tab(tab);
        ctx.windows().show_window_and_focus_app(ctx.window_id());
        self.read_current(ctx);
        ctx.notify();
    }
}

#[cfg(target_os = "macos")]
pub(super) fn request_permission(ctx: &mut ViewContext<Workspace>) {
    static REQUEST: std::sync::Once = std::sync::Once::new();
    REQUEST.call_once(|| {
        ctx.request_desktop_notification_permissions(|_, outcome, _| {
            if let warpui::notification::RequestPermissionsOutcome::OtherError { error_message } =
                outcome
            {
                eprintln!("Cannot request notifications: {error_message}");
            }
        });
    });
}

#[cfg(target_os = "macos")]
fn send(title: String, token: Uuid, ctx: &mut ViewContext<Workspace>) {
    let content = warpui::notification::UserNotification::new_with_sound(
        title,
        BODY.into(),
        Some(token.to_string()),
        false,
    );
    ctx.send_desktop_notification(content, |_, error, _| {
        eprintln!("Cannot send notification: {error:?}")
    });
}

#[cfg(target_os = "macos")]
pub(super) fn clicked(response: warpui::notification::NotificationResponse, ctx: &mut AppContext) {
    let Some(token) = response.data().and_then(|s| s.parse().ok()) else {
        return;
    };
    let result = ctx.window_ids().find_map(|id| {
        let handle = ctx.root_view::<Workspace>(id)?;
        let target = handle.as_ref(ctx).notification_target(token)?;
        Some((handle, target))
    });
    if let Some((handle, target)) = result {
        handle.update(ctx, |view, ctx| view.open_notification(target, ctx));
    }
}

#[cfg(target_os = "linux")]
fn send(title: String, token: Uuid, ctx: &mut ViewContext<Workspace>) {
    ctx.spawn(
        notify(title, "org.freedesktop.Notifications"),
        move |view, result, ctx| match result {
            Ok(Response::Clicked(activation)) => {
                if let Some(target) = view.notification_target(token) {
                    view.open_notification(target, ctx);
                    if let Some(activation) = activation
                        && let Err(err) = activate(ctx, activation)
                    {
                        eprintln!("Cannot activate Wayland window: {err}");
                    }
                }
            }
            Ok(Response::Closed) => (),
            Err(err) => eprintln!("Cannot send notification: {err}"),
        },
    );
}

#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq)]
enum Response {
    Clicked(Option<String>),
    Closed,
}

#[cfg(target_os = "linux")]
async fn notify(title: String, destination: &str) -> anyhow::Result<Response> {
    use futures_lite::StreamExt;
    use std::collections::HashMap;
    use zbus::{Connection, Proxy, zvariant::Value};

    if let Ok(address) = std::env::var("DBUS_SESSION_BUS_ADDRESS") {
        anyhow::ensure!(
            address.split(';').all(|s| s.starts_with("unix:")),
            "Expected a local session bus"
        );
    }
    let bus = Connection::session().await?;
    let proxy = Proxy::new(
        &bus,
        destination,
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    )
    .await?;
    let mut events = proxy.receive_all_signals().await?;
    let hints = HashMap::from([("suppress-sound", Value::Bool(true))]);
    let id: u32 = proxy
        .call(
            "Notify",
            &(
                "fterm",
                0u32,
                "",
                title,
                BODY,
                vec!["default", "Open"],
                hints,
                -1i32,
            ),
        )
        .await?;
    let mut activation = None;
    while let Some(event) = events.next().await {
        match event.header().member().map(|s| s.as_str()) {
            Some("ActivationToken") => {
                let (target, token): (u32, String) = event.body().deserialize()?;
                if target == id {
                    activation = Some(token);
                }
            }
            Some("ActionInvoked") => {
                let (target, action): (u32, String) = event.body().deserialize()?;
                if target == id && action == "default" {
                    return Ok(Response::Clicked(activation));
                }
            }
            Some("NotificationClosed") => {
                let (target, _): (u32, u32) = event.body().deserialize()?;
                if target == id {
                    break;
                }
            }
            _ => (),
        }
    }
    Ok(Response::Closed)
}

#[cfg(target_os = "linux")]
fn activate(ctx: &ViewContext<Workspace>, token: String) -> anyhow::Result<()> {
    use anyhow::Context;
    use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    use wayland_client::{
        Connection, Dispatch, Proxy, QueueHandle,
        backend::{Backend, ObjectId},
        globals::{GlobalListContents, registry_queue_init},
        protocol::{wl_registry, wl_surface::WlSurface},
    };
    use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

    struct State;
    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    wayland_client::delegate_noop!(State: ignore XdgActivationV1);

    let window = ctx
        .windows()
        .platform_window(ctx.window_id())
        .context("Missing window")?;
    let native = warpui::windowing::winit::native_window(window.as_ref())
        .context("Missing native window")?;
    let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(surface)) = (
        native.display_handle()?.as_raw(),
        native.window_handle()?.as_raw(),
    ) else {
        anyhow::bail!("Expected Wayland");
    };
    // Winit owns both pointers. Keep the window alive until the activation is flushed.
    let connection = Connection::from_backend(unsafe {
        Backend::from_foreign_display(display.display.as_ptr().cast())
    });
    let id =
        unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast())? };
    let surface = WlSurface::from_id(&connection, id)?;
    let (globals, queue) = registry_queue_init::<State>(&connection)?;
    let activation: XdgActivationV1 = globals.bind(&queue.handle(), 1..=1, ())?;
    activation.activate(token, &surface);
    activation.destroy();
    connection.flush()?;
    Ok(())
}

#[test]
fn folded_row_only_replaces_hidden_unread_children() {
    let mut tabs = [Bell::default(), Bell::default()];
    tabs[1].ring(true, false);
    assert!(Bell::folded(true, tabs.iter()));
    assert!(!Bell::folded(false, tabs.iter()));
    assert!(tabs[1].unread);
    tabs[1].clear();
    assert!(!Bell::folded(true, tabs.iter()));
}

#[test]
fn background_bells_coalesce_until_read() {
    let mut bell = Bell::default();
    assert!(!bell.ring(true, true));
    assert!(bell.ring(false, true));
    assert!(!bell.ring(true, false));
    bell.clear();
    assert!(bell.ring(true, false));
    assert!(!bell.ring(false, false));
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a local D-Bus session"]
fn notification_click_uses_only_its_own_activation_token() {
    use futures_lite::future;
    use zbus::{connection::Builder, object_server::SignalEmitter, zvariant::OwnedValue};

    struct Service;
    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl Service {
        #[allow(clippy::too_many_arguments)]
        async fn notify(
            &self,
            _app: String,
            _replace: u32,
            _icon: String,
            title: String,
            body: String,
            actions: Vec<String>,
            _hints: std::collections::HashMap<String, OwnedValue>,
            _timeout: i32,
            #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        ) -> zbus::fdo::Result<u32> {
            assert_eq!(title, "Local — API");
            assert_eq!(body, BODY);
            assert_eq!(actions, ["default", "Open"]);
            let interface = "org.freedesktop.Notifications";
            emitter
                .emit(interface, "ActivationToken", &(42u32, "right"))
                .await?;
            emitter
                .emit(interface, "ActivationToken", &(43u32, "wrong"))
                .await?;
            emitter
                .emit(interface, "NotificationClosed", &(43u32, 1u32))
                .await?;
            emitter
                .emit(interface, "ActionInvoked", &(42u32, "default"))
                .await?;
            Ok(42)
        }
    }

    future::block_on(async {
        // Address only this fixture's unique bus name, never the desktop service.
        let server = Builder::session()
            .unwrap()
            .serve_at("/org/freedesktop/Notifications", Service)
            .unwrap()
            .build()
            .await
            .unwrap();
        let response = future::race(
            notify("Local — API".into(), server.unique_name().unwrap().as_str()),
            async {
                warpui::r#async::Timer::after(std::time::Duration::from_secs(5)).await;
                anyhow::bail!("No notification response")
            },
        )
        .await
        .unwrap();
        assert_eq!(response, Response::Clicked(Some("right".into())));
    });
}
