use alacritty_terminal::tty;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSMenu};
use objc2_foundation::NSString;
use pathfinder_geometry::vector::vec2f;
use std::time::Duration;
use warpui::{
    Event,
    r#async::Timer,
    keymap::Keystroke,
    platform::{Cursor, TerminationMode},
    presenter::CursorUpdate,
};

fn key(name: &str) -> Event {
    Event::KeyDown {
        keystroke: Keystroke::parse(name).unwrap(),
        chars: String::new(),
        is_composing: false,
        details: Default::default(),
    }
}

fn click(ctx: &mut warpui::AppContext, id: warpui::WindowId, x: f32, y: f32) {
    click_with_count(ctx, id, x, y, 1);
}

fn click_with_count(
    ctx: &mut warpui::AppContext,
    id: warpui::WindowId,
    x: f32,
    y: f32,
    click_count: u32,
) {
    let position = vec2f(x, y);
    for event in [
        Event::LeftMouseDown {
            position,
            modifiers: Default::default(),
            click_count,
            is_first_mouse: false,
        },
        Event::LeftMouseUp {
            position,
            modifiers: Default::default(),
        },
    ] {
        ctx.simulate_window_event(event, id, ctx.presenter(id).unwrap());
    }
}

fn choose(ctx: &mut warpui::AppContext, id: warpui::WindowId, name: &str) {
    let pos = ctx
        .element_position_by_id_at_last_frame(id, name)
        .unwrap_or_else(|| panic!("missing {name}"))
        .center();
    click(ctx, id, pos.x(), pos.y());
}

async fn wait_until(expected: &str, mut ready: impl FnMut() -> bool) {
    for _ in 0..100 {
        if ready() {
            return;
        }
        Timer::after(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {expected}");
}

fn picker_type(ctx: &mut warpui::AppContext, id: warpui::WindowId, text: &str) {
    for event in [Event::TypedCharacters { chars: text.into() }, key("enter")] {
        ctx.simulate_window_event(event, id, ctx.presenter(id).unwrap());
    }
}

fn drop_files(ctx: &mut warpui::AppContext, id: warpui::WindowId, pane: &str, paths: Vec<String>) {
    let location = ctx
        .element_position_by_id_at_last_frame(id, pane)
        .unwrap()
        .center();
    assert!(ctx.simulate_window_event(
        Event::DragAndDropFiles { paths, location },
        id,
        ctx.presenter(id).unwrap(),
    ));
}

fn right(ctx: &mut warpui::AppContext, id: warpui::WindowId, x: f32, y: f32, shift: bool) {
    assert!(ctx.simulate_window_event(
        Event::RightMouseDown {
            position: vec2f(x, y),
            shift,
            cmd: false,
            click_count: 1,
        },
        id,
        ctx.presenter(id).unwrap()
    ));
}

fn tab_menu(ctx: &mut warpui::AppContext, id: warpui::WindowId, tab: &str) {
    let pos = ctx
        .element_position_by_id_at_last_frame(id, tab)
        .unwrap()
        .center();
    right(ctx, id, pos.x(), pos.y(), false);
}

fn drag(
    ctx: &mut warpui::AppContext,
    id: warpui::WindowId,
    start: pathfinder_geometry::vector::Vector2F,
    end: pathfinder_geometry::vector::Vector2F,
) {
    drag_and_release(ctx, id, start, end, end);
}

fn drag_and_release(
    ctx: &mut warpui::AppContext,
    id: warpui::WindowId,
    start: pathfinder_geometry::vector::Vector2F,
    last_drag: pathfinder_geometry::vector::Vector2F,
    end: pathfinder_geometry::vector::Vector2F,
) {
    for event in [
        Event::LeftMouseDown {
            position: start,
            modifiers: Default::default(),
            click_count: 1,
            is_first_mouse: false,
        },
        Event::LeftMouseDragged {
            position: last_drag,
            modifiers: Default::default(),
        },
        Event::LeftMouseUp {
            position: end,
            modifiers: Default::default(),
        },
    ] {
        ctx.simulate_window_event(event, id, ctx.presenter(id).unwrap());
    }
}

fn disconnect_test_master() {
    // Only the dedicated master owned by this test process, never a user's SSH client.
    let master = std::process::Command::new("/usr/bin/pgrep")
        .args(["-P", &std::process::id().to_string(), "-f", "^/usr/bin/ssh -M -N -T -S /tmp/fterm-"])
        .output().unwrap();
    assert!(master.status.success());
    let pid = std::str::from_utf8(&master.stdout).unwrap().trim().parse::<u32>().unwrap();
    assert!(pid > 1);
    assert!(std::process::Command::new("/bin/kill").arg(pid.to_string()).status().unwrap().success());
}

fn ssh_reconnect() -> anyhow::Result<()> {
    let destination = std::env::var("FTERM_TEST_SSH_HOST")?;
    let (user, host) = destination.split_once('@').unwrap_or(("", &destination));
    let workspace = std::env::var("FTERM_TEST_SSH_WORKSPACE_ID")
        .map_or(Ok(42), |id| id.parse::<u64>())?;
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("workspace.json");
    std::fs::write(&file, serde_json::json!({
        "version":4,
        "workspaces":[{"id":workspace,"name":"Recovery","ssh":{"host":host,"user":user,"port":null}}],
        "windows":[{"workspace":workspace,"hidden":false,"tmux_session":"dev"}]
    }).to_string())?;
    fterm::app_builder().run(move |ctx| {
        fterm::install_settings(ctx, dir.path().join("settings.json"));
        fterm::reopen(ctx, false);
        let id = ctx.window_ids().next().unwrap();
        let weak = ctx.weak_app();
        ctx.foreground_executor().spawn(async move {
            let mut app = weak.upgrade().unwrap();
            let visible = |ctx: &warpui::AppContext, name: &str| {
                ctx.element_position_by_id_at_last_frame(id, name).is_some()
            };
            let panes = |ctx: &mut warpui::AppContext| {
                visible(ctx, "pane_0") && visible(ctx, "pane_1") && !visible(ctx, "popup")
            };
            let folder = format!("workspace_fterm-ws-{workspace:016x}");
            wait_until("SSH workspace", || app.update(|ctx| visible(ctx, &folder))).await;
            app.update(|ctx| choose(ctx, id, &folder));
            wait_until("initial SSH panes", || app.update(panes)).await;
            disconnect_test_master();
            wait_until("SSH disconnect retry", || app.update(|ctx| visible(ctx, "retry_terminal"))).await;
            app.update(|ctx| {
                assert!(!visible(ctx, "open_plain") && !visible(ctx, "pane_0"));
                fterm::save_workspace(ctx).unwrap();
                let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
                assert_eq!(saved["windows"][0]["tmux_session"], "dev");
                choose(ctx, id, "retry_terminal");
            });
            wait_until("restored SSH panes after retry", || app.update(panes)).await;
            println!("SSH retry restored both remote panes without another prompt");
            if let Ok(remote_dir) = std::env::var("FTERM_TEST_SSH_TRANSFER_DIR") {
                let name = format!("recovery-{}.bin", uuid::Uuid::new_v4());
                let local = dir.path().join(&name);
                for attempt in ["original", "conflict", "cancel", "interrupt"] {
                    let large = matches!(attempt, "cancel" | "interrupt");
                    let target = if large { format!("{attempt}-{name}") } else { name.clone() };
                    if large {
                        std::fs::File::create(&local).unwrap().set_len(64 * 1024 * 1024).unwrap();
                    } else {
                        std::fs::write(&local, attempt).unwrap();
                    }
                    app.update(|ctx| drop_files(ctx, id, "pane_0", vec![local.to_str().unwrap().into()]));
                    wait_until("drop destination", || app.update(|ctx| visible(ctx, "drop_upload_destination"))).await;
                    app.update(|ctx| {
                        choose(ctx, id, "drop_upload_destination");
                        for event in [key("cmd-a"), Event::TypedCharacters { chars: format!("{remote_dir}/{target}") }] {
                            ctx.simulate_window_event(event, id, ctx.presenter(id).unwrap());
                        }
                        choose(ctx, id, "picker_primary");
                    });
                    match attempt {
                        "original" => {
                            wait_until("first upload", || app.update(|ctx| visible(ctx, "picker_done"))).await;
                            app.update(|ctx| choose(ctx, id, "picker_done"));
                        }
                        "conflict" => {
                            wait_until("name conflict", || app.update(|ctx| visible(ctx, "drop_upload_error"))).await;
                            app.update(|ctx| {
                                ctx.simulate_window_event(key("cmd-c"), id, ctx.presenter(id).unwrap());
                                assert_eq!(ctx.clipboard().read().plain_text, name);
                                choose(ctx, id, "picker_cancel");
                            });
                        }
                        _ => {
                            wait_until("upload progress", || app.update(|ctx| visible(ctx, "transfer_in_progress"))).await;
                            if attempt == "cancel" {
                                app.update(|ctx| choose(ctx, id, "picker_cancel"));
                            } else {
                                disconnect_test_master();
                                let mut cleanup = false;
                                let mut retry = false;
                                wait_until("cleanup warning and reconnect", || app.update(|ctx| {
                                    if !cleanup && visible(ctx, "error_ok") {
                                        choose(ctx, id, "error_copy");
                                        let message = ctx.clipboard().read().plain_text;
                                        assert!(message.contains("Could not clean up") && message.contains(".part"), "{message}");
                                        choose(ctx, id, "error_ok");
                                        cleanup = true;
                                    } else if !retry && visible(ctx, "retry_terminal") {
                                        choose(ctx, id, "retry_terminal");
                                        retry = true;
                                    }
                                    cleanup && retry
                                })).await;
                            }
                        }
                    }
                    wait_until("dismissed upload", || app.update(panes)).await;
                }
                println!("Verify {remote_dir}/{name} and remove the reported interrupted .part file");
            }
            dir.close().unwrap();
            app.update(|ctx| ctx.terminate_app(TerminationMode::ForceTerminate, Some(Ok(()))));
        }).detach();
    })
}

fn update_menu_index(menu: &NSMenu) -> isize {
    let index_of = |title| menu.indexOfItemWithTitle(&NSString::from_str(title));
    let about = index_of("About fterm");
    let check = index_of("Check for Updates…");
    let quit = index_of("Quit fterm");
    assert!(
        about >= 0 && about < check && check < quit,
        "missing or misplaced update menu item"
    );
    check
}

fn check_update_menu() -> anyhow::Result<()> {
    fterm::app_builder().run(|ctx| {
        let dir = tempfile::tempdir().unwrap();
        fterm::install_settings(ctx, dir.path().join("settings.json"));
        let last_update = dir.path().join("last-update-check.json");
        let weak = ctx.weak_app();
        ctx.foreground_executor()
            .spawn(async move {
                let mut app = weak.upgrade().unwrap();
                let native_app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
                let menu = native_app.mainMenu().unwrap().itemAtIndex(0).unwrap().submenu().unwrap();
                let check = update_menu_index(&menu);
                app.update(|ctx| assert_eq!(ctx.window_ids().count(), 0));
                assert!(!last_update.exists());
                menu.performActionForItemAtIndex(check);
                wait_until("update check in About", || {
                    app.update(|ctx| {
                        ctx.window_ids().next().is_some_and(|window| {
                            ctx.element_position_by_id_at_last_frame(window, "about_title")
                                .is_some()
                        })
                    })
                }).await;
                wait_until("manual update check recorded", || last_update.is_file()).await;
                dir.close().unwrap();
                println!("Native update menu: order, reopen, and manual check passed");
                app.update(|ctx| ctx.terminate_app(TerminationMode::ForceTerminate, Some(Ok(()))));
            })
            .detach();
    })
}

pub fn run() -> anyhow::Result<()> {
    if std::env::args().nth(1).as_deref() == Some("--update-menu") {
        return check_update_menu();
    }
    if std::env::var("FTERM_TEST_SSH_RECONNECT").as_deref() == Ok("1") {
        tty::setup_env();
        return ssh_reconnect();
    }
    let askpass = std::process::Command::new("/usr/bin/osascript")
        .args([
            "-lJavaScript",
            "-e",
            include_str!("../../src/askpass.js"),
            "-e",
            include_str!("askpass.js"),
        ])
        .output()?;
    anyhow::ensure!(
        askpass.status.success(),
        "SSH askpass GUI check failed: {}",
        String::from_utf8_lossy(&askpass.stderr).trim()
    );
    tty::setup_env();
    fterm::app_builder().run(|ctx|{
        let settings_dir=tempfile::Builder::new().prefix("fterm-test-").tempdir().unwrap();
        let settings_path=settings_dir.path().join("settings.json");
        let last_update_path = settings_dir.path().join("last-update-check.json");
        let last_update_time = serde_json::to_vec(&std::time::SystemTime::now()).unwrap();
        std::fs::write(&last_update_path, &last_update_time).unwrap();
        fterm::install_settings(ctx,settings_path.clone());
        let dropped_file = settings_dir.path().join("drop file.txt");
        let dropped_folder = settings_dir.path().join("drop folder");
        let drop_input = settings_dir.path().join("drop-input.txt");
        std::fs::write(&dropped_file, b"").unwrap();
        std::fs::create_dir(&dropped_folder).unwrap();
        let shell=tty::Shell::new("/bin/sh".into(),vec![
            "-c".into(),
            "printf '\\033]2;Local shell\\007\\033[32m\\033]8;;https://example.org\\007Ready\\033]8;;\\007\\033[m\\r\\nREADY\\r\\n'; IFS= read -r line; printf '%s' \"$line\" > \"$1\"; printf '\\033]2;Session A\\007\\007'; read next".into(),
            "fterm-drop-test".into(),
            drop_input.to_str().unwrap().into(),
        ]);
        fterm::open(ctx,Some(shell),false);
        let id=ctx.window_ids().next().unwrap();
        let weak=ctx.weak_app();
        ctx.foreground_executor().spawn(async move {
            let mut app=weak.upgrade().unwrap();
            let (tx,rx)=async_channel::bounded(1);
            let wait=||Timer::after(Duration::from_millis(350));
            let (startup_tx,startup_rx)=async_channel::bounded(1);
            let backing=app.update(|ctx|{
                let window=ctx.windows().platform_window(id).unwrap();
                let native=window.as_ctx();
                native.request_frame_capture(Box::new(move|frame|startup_tx.try_send(frame).unwrap()));
                native.backing_scale_factor()
            });
            wait().await;
            let startup=startup_rx.try_recv().expect("initial Metal drawable");
            assert_eq!((startup.width as f32,startup.height as f32),(1040.*backing,660.*backing));
            let (ready_tx,ready_rx)=async_channel::bounded(1);
            app.update(|ctx|{
                ctx.windows().platform_window(id).unwrap().as_ctx().request_frame_capture(Box::new(move|frame|ready_tx.try_send(frame).unwrap()));
            });
            wait().await;
            let mut ready=ready_rx.try_recv().expect("startup text before user input");
            ready.ensure_rgba();
            wait_until("initial local link tooltip", || app.update(|ctx| {
                if ctx.element_position_by_id_at_last_frame(id, "terminal_link").is_some() {
                    return true;
                }
                let position = ctx.element_position_by_id_at_last_frame(id,"pane_1").unwrap().origin()+vec2f(4.,5.);
                ctx.simulate_window_event(Event::MouseMoved {position,cmd:false,shift:false,is_synthetic:false},id,ctx.presenter(id).unwrap());
                false
            })).await;
            app.update(|ctx|{
                let tab=ctx.element_position_by_id_at_last_frame(id,"tab_1").expect("first Warp tab");
                assert!(tab.width()>180. && tab.width()<=248. && tab.height()>30.,"{tab:?}");
                drop_files(ctx, id, "pane_1", vec![
                    dropped_file.to_str().unwrap().into(),
                    dropped_folder.to_str().unwrap().into(),
                ]);
            });
            wait().await;
            assert!(!drop_input.exists(), "a local drop must not submit the command line");
            app.update(|ctx|{
                for event in [key("enter"),key("cmd-t")] {
                    assert!(ctx.simulate_window_event(event,id,ctx.presenter(id).unwrap()));
                }
            });
            wait().await;
            assert_eq!(std::fs::read_to_string(&drop_input).unwrap(),
                format!("'{}' '{}'", dropped_file.display(), dropped_folder.display()));
            app.update(|ctx|{
                let tab=ctx.element_position_by_id_at_last_frame(id,"tab_2").expect("second Warp tab");
                assert!(ctx.element_position_by_id_at_last_frame(id,"unread_0_Tab(1)").is_some());
                assert!(tab.origin().y()>ctx.element_position_by_id_at_last_frame(id,"tab_1").unwrap().origin().y());
                assert!(ctx.simulate_window_event(key("cmd-1"),id,ctx.presenter(id).unwrap()));
                ctx.windows().platform_window(id).unwrap().as_ctx().request_frame_capture(Box::new(move|frame|tx.try_send(frame).unwrap()));
                ctx.invalidate_all_views();
            });
            wait().await;
            let mut frame=rx.try_recv().expect("WarpUI Metal frame");
            app.update(|ctx| {
                let foreground = ctx.windows().app_is_active() && ctx.windows().active_window() == Some(id);
                assert_eq!(ctx.element_position_by_id_at_last_frame(id,"unread_0_Tab(1)").is_none(), foreground,
                    "selecting a tab only clears unread state in the foreground");
            });
            frame.ensure_rgba();
            assert!(frame.width>=1000 && frame.height>=600);
            let stride = frame.width as usize * 4;
            let scale = frame.width as f32 / 1040.;
            let green = frame.data.chunks_exact(stride)
                .skip((40. * scale) as usize).take((18. * scale) as usize)
                .flat_map(|row| row.chunks_exact(4).skip((260. * scale) as usize).take((40. * scale) as usize))
                .filter(|p| p[1] > 110 && p[1].saturating_sub(p[0]) > 35)
                .count();
            assert!(green > 10, "missing green Ready text in the first Alacritty row");
            if let Some(path)=std::env::var_os("FTERM_TEST_FRAME"){
            image::save_buffer(path,&frame.data,frame.width,frame.height,image::ColorType::Rgba8).unwrap();
            }
            let sample=|bytes:&[u8]| bytes.chunks_exact(stride)
                .skip((40.*scale) as usize).take((18.*scale) as usize)
                .flat_map(|row|row[(260.*scale) as usize*4..(300.*scale) as usize*4].iter().copied())
                .collect::<Vec<_>>();
            let original=sample(&frame.data);
            assert!(sample(&ready.data)==original,"startup text changed after tab switch");
            app.update(|ctx|choose(ctx,id,"preferences"));
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"font_picker").is_none());
                let bounds = |name| ctx.element_position_by_id_at_last_frame(id, name).unwrap();
                let last = bounds("Gruvbox Light");
                let footer = bounds("restore_page_defaults");
                assert!(last.origin_y() + last.height() <= footer.origin_y(), "theme cards overlap the footer");
                assert!(footer.origin_x() + footer.width() < bounds("settings_done").origin_x());
                if let Some(path) = std::env::var_os("FTERM_THEME_FRAME") {
                    ctx.windows().platform_window(id).unwrap().as_ctx().request_frame_capture(Box::new(move |mut frame| {
                        frame.ensure_rgba();
                        image::save_buffer(path,&frame.data,frame.width,frame.height,image::ColorType::Rgba8).unwrap();
                    }));
                    ctx.invalidate_all_views();
                }
            });
            wait().await;
            app.update(|ctx|{
                choose(ctx,id,"nav_shortcuts");
            });
            wait().await;
            if let Some(path) = std::env::var_os("FTERM_SHORTCUTS_FRAME") {
                app.update(|ctx| {
                    ctx.windows().platform_window(id).unwrap().as_ctx().request_frame_capture(Box::new(move |mut frame| {
                        frame.ensure_rgba();
                        image::save_buffer(path,&frame.data,frame.width,frame.height,image::ColorType::Rgba8).unwrap();
                    }));
                    ctx.invalidate_all_views();
                });
                wait().await;
            }
            app.update(|ctx| choose(ctx, id, "hint_shortcut"));
            wait().await;
            let saved_hint = || {
                let prefs: serde_json::Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
                prefs["hint_shortcut"].clone()
            };
            app.update(|ctx| {
                for shortcut in ["cmd-t", "cmd-shift-K"] {
                    assert!(ctx.simulate_window_event(key(shortcut), id, ctx.presenter(id).unwrap()));
                }
            });
            wait().await;
            let custom = saved_hint();
            assert_eq!(custom["key"], "k");
            assert_eq!(custom["cmd"], true);
            assert_eq!(custom["shift"], true);
            app.update(|ctx| choose(ctx, id, "hint_shortcut"));
            wait().await;
            app.update(|ctx| {
                assert!(ctx.simulate_window_event(key("escape"), id, ctx.presenter(id).unwrap()));
            });
            wait().await;
            assert_eq!(saved_hint(), custom);
            app.update(|ctx| choose(ctx, id, "restore_page_defaults"));
            wait().await;
            assert_eq!(saved_hint()["key"], "j");
            let (nav, done) = app.update(|ctx| {
                let bounds = |name| ctx.element_position_by_id_at_last_frame(id, name).unwrap();
                let nav = bounds("nav_shortcuts");
                let done = bounds("settings_done");
                let shortcuts = bounds("shortcut_group_Customizable");
                let tabs = bounds("shortcut_group_Tabs & Panes");
                let mouse = bounds("shortcut_group_Mouse Shortcuts");
                assert!(shortcuts.origin_y() > nav.origin_y() + nav.height());
                assert!(tabs.origin_y() + tabs.height() < done.origin_y());
                assert!(mouse.origin_y() > done.origin_y());
                assert!(ctx.simulate_window_event(
                    Event::ScrollWheel {
                        position: shortcuts.center(),
                        delta: vec2f(0., -4000.),
                        precise: true,
                        modifiers: Default::default(),
                    },
                    id,
                    ctx.presenter(id).unwrap(),
                ));
                (nav, done)
            });
            wait().await;
            app.update(|ctx| {
                let bounds = |name| ctx.element_position_by_id_at_last_frame(id, name).unwrap();
                assert_eq!(bounds("nav_shortcuts"), nav);
                assert_eq!(bounds("settings_done"), done);
                let mouse = bounds("shortcut_group_Mouse Shortcuts");
                assert!(mouse.origin_y() >= nav.origin_y() + nav.height());
                assert!(mouse.origin_y() + mouse.height() < done.origin_y());
            });
            app.update(|ctx| choose(ctx, id, "nav_font"));
            wait().await;
            let mut saved = std::fs::read(&settings_path).unwrap();
            saved.extend_from_slice(b"\n\n");
            std::fs::write(&settings_path, &saved).unwrap();
            app.update(|ctx| choose(ctx, id, "character_spacing_narrower"));
            wait().await;
            assert_eq!(
                std::fs::read(&settings_path).unwrap(),
                saved,
                "the disabled decrement rewrote settings at zero character spacing",
            );
            app.update(|ctx|choose(ctx,id,"font_picker"));
            wait().await;
            app.update(|ctx|choose(ctx,id,"nav_theme"));
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"font_Monaco").is_none());
                assert!(ctx.element_position_by_id_at_last_frame(id,"Warp Light").is_some());
                choose(ctx,id,"nav_font");
            });
            wait().await;
            app.update(|ctx|choose(ctx,id,"font_picker"));
            wait().await;
            app.update(|ctx|choose(ctx,id,"font_Monaco"));
            wait().await;
            let (font_tx,font_rx)=async_channel::bounded(1);
            app.update(|ctx|{
                choose(ctx,id,"settings_done");
                ctx.windows().platform_window(id).unwrap().as_ctx().request_frame_capture(Box::new(move|frame|font_tx.try_send(frame).unwrap()));
                ctx.invalidate_all_views();
            });
            wait().await;
            let mut changed=font_rx.try_recv().unwrap();
            changed.ensure_rgba();
            assert_ne!(sample(&changed.data),original,"font switch kept the old glyphs");
            app.update(|ctx|choose(ctx,id,"preferences"));
            wait().await;
            app.update(|ctx|choose(ctx,id,"font_larger"));
            wait().await;
            let selected: serde_json::Value=serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
            assert_eq!(selected["font_family"],"Monaco");
            assert_eq!(selected["font_size"],14);
            app.update(|ctx|choose(ctx,id,"line_spacing_looser"));
            wait().await;
            let spaced: serde_json::Value=serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
            assert_eq!(spaced["line_spacing"]["adjustment"],1);
            assert_eq!(spaced["font_size"],14);
            app.update(|ctx|choose(ctx,id,"line_spacing_tighter"));
            wait().await;
            let tightened: serde_json::Value=serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
            assert_eq!(tightened["line_spacing"]["adjustment"],0);
            app.update(|ctx|choose(ctx,id,"line_spacing_tighter"));
            wait().await;
            app.update(|ctx|choose(ctx,id,"line_spacing_auto"));
            wait().await;
            let automatic: serde_json::Value=serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
            assert_eq!(automatic["line_spacing"]["adjustment"],0);
            app.update(|ctx|choose(ctx,id,"restore_page_defaults"));
            wait().await;
            app.update(|ctx|choose(ctx,id,"nav_shell"));
            wait().await;
            app.update(|ctx|choose(ctx,id,"session_persistence_disabled"));
            wait().await;
            app.update(|ctx|choose(ctx,id,"settings_done"));
            wait().await;
            let (reset_tx,reset_rx)=async_channel::bounded(1);
            app.update(|ctx|{
                ctx.windows().platform_window(id).unwrap().as_ctx().request_frame_capture(Box::new(move|frame|reset_tx.try_send(frame).unwrap()));
                ctx.invalidate_all_views();
            });
            wait().await;
            let mut reset=reset_rx.try_recv().unwrap();
            reset.ensure_rgba();
            assert!(sample(&reset.data)==original,"initial Menlo text differs from re-rasterized text");
            println!("Startup {}x{} at {backing}x, Menlo to Monaco glyph and font size changes passed",startup.width,startup.height);
            for opening in [false, true] {
                let (hint_tx, hint_rx) = async_channel::bounded(1);
                let (toggle, pane_width) = app.update(|ctx| {
                    let bounds = |name| ctx.element_position_by_id_at_last_frame(id, name).unwrap();
                    let toggle = bounds("sidebar_toggle");
                    if !opening {
                        let options = bounds("view_options");
                        assert!(toggle.origin_x() >= options.origin_x() + options.width());
                    }
                    let pane_width = bounds("pane_1").width();
                    assert!(ctx.simulate_window_event(key("cmd-shift-J"), id, ctx.presenter(id).unwrap()));
                    ctx.windows().platform_window(id).unwrap().as_ctx().request_frame_capture(
                        Box::new(move |frame| hint_tx.try_send(frame).unwrap()),
                    );
                    ctx.invalidate_all_views();
                    (toggle, pane_width)
                });
                wait().await;
                let mut frame = hint_rx.try_recv().expect("frame with sidebar hint");
                frame.ensure_rgba();
                let hint_pixels = frame.data.chunks_exact(frame.width as usize * 4)
                    .skip((toggle.origin_y() * backing) as usize)
                    .take((toggle.height() * backing) as usize)
                    .flat_map(|row| row.chunks_exact(4)
                        .skip((toggle.origin_x() * backing) as usize)
                        .take((toggle.width() * backing) as usize))
                    .filter(|p| p[0] > 245 && (205..=225).contains(&p[1]) && (95..=115).contains(&p[2]))
                    .count();
                assert!(hint_pixels > 25, "missing hint on sidebar toggle (opening={opening})");
                app.update(|ctx| {
                    assert!(ctx.simulate_window_event(key("a"), id, ctx.presenter(id).unwrap()));
                });
                wait().await;
                app.update(|ctx| {
                    assert_eq!(ctx.element_position_by_id_at_last_frame(id, "local_clock").is_some(), opening);
                    let width = ctx.element_position_by_id_at_last_frame(id, "pane_1").unwrap().width();
                    assert!(if opening { width < pane_width } else { width > pane_width });
                });
            }
            app.update(|ctx| choose(ctx, id, "tree_search"));
            wait_until("expanded workspace search", || app.update(|ctx| {
                ctx.element_position_by_id_at_last_frame(id, "workspace_search_input").is_some()
            })).await;
            app.update(|ctx| {
                let search = ctx.element_position_by_id_at_last_frame(id, "workspace_search_input").unwrap();
                let button = ctx.element_position_by_id_at_last_frame(id, "tree_search").unwrap();
                assert!(search.origin_y() >= button.origin_y() + button.height());
                assert!(search.width() > 5. * button.width(), "sidebar search should use its own full-width row");
                ctx.simulate_window_event(
                    Event::TypedCharacters { chars: "Session A".into() }, id, ctx.presenter(id).unwrap(),
                );
            });
            wait_until("a filtered workspace tree", || app.update(|ctx| {
                ctx.element_position_by_id_at_last_frame(id, "tab_1").is_some()
                    && ctx.element_position_by_id_at_last_frame(id, "tab_2").is_none()
            })).await;
            app.update(|ctx| ctx.simulate_window_event(key("escape"), id, ctx.presenter(id).unwrap()));
            wait_until("the unfiltered workspace tree", || app.update(|ctx| {
                ctx.element_position_by_id_at_last_frame(id, "workspace_search_input").is_none()
                    && ctx.element_position_by_id_at_last_frame(id, "tab_2").is_some()
            })).await;
            app.update(|ctx|{
                choose(ctx,id,"view_options");
                if let Some(path)=std::env::var_os("FTERM_VIEW_FRAME") {
                    ctx.windows().platform_window(id).unwrap().as_ctx().request_frame_capture(Box::new(move|mut frame|{
                        frame.ensure_rgba();
                        image::save_buffer(path,&frame.data,frame.width,frame.height,image::ColorType::Rgba8).unwrap();
                    }));
                    ctx.invalidate_all_views();
                }
            });
            wait().await;
            app.update(|ctx|{
                let popup=ctx.element_position_by_id_at_last_frame(id,"popup").expect("view options popup");
                let button=ctx.element_position_by_id_at_last_frame(id,"view_options").unwrap();
                assert!((popup.origin_x()-button.origin_x()).abs()<2.
                    && (popup.origin_y()-button.origin_y()-button.height()-4.).abs()<2., "{popup:?}");
                choose(ctx,id,"option_1_Expanded");
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"tab_1").unwrap().height()>52.);
                choose(ctx,id,"option_0_Compact");
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"tab_1").unwrap().height()<52.);
                ctx.simulate_window_event(key("escape"),id,ctx.presenter(id).unwrap());
            });
            wait().await;
            app.update(|ctx|{
                let tab=ctx.element_position_by_id_at_last_frame(id,"tab_1").unwrap().center();
                right(ctx,id,tab.x(),tab.y(),false);
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"popup").is_some());
                let first=ctx.element_position_by_id_at_last_frame(id,"tab_1").unwrap();
                let second=ctx.element_position_by_id_at_last_frame(id,"tab_2").unwrap();
                assert!(second.origin_y() >= first.origin_y()+first.height());
                click(ctx,id,700.,300.);
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"popup").is_none());
                right(ctx,id,1000.,630.,false);
            });
            wait().await;
            app.update(|ctx|{
                let menu=ctx.element_position_by_id_at_last_frame(id,"popup").unwrap();
                assert!(menu.origin().x()+menu.width()<=1040. && menu.origin().y()+menu.height()<=660.);
                assert!(ctx.element_position_by_id_at_last_frame(id, "option_1_Paste").is_some());
                assert!(ctx.element_position_by_id_at_last_frame(id, "option_2_Paste on right-click").is_none());
                choose(ctx,id,"option_0_Select all");
            });
            wait().await;
            app.update(|ctx|{
                right(ctx,id,268.,48.,true);
                if let Some(path) = std::env::var_os("FTERM_MENU_FRAME") {
                    ctx.windows().platform_window(id).unwrap().as_ctx().request_frame_capture(Box::new(move |mut frame| {
                        frame.ensure_rgba();
                        image::save_buffer(path,&frame.data,frame.width,frame.height,image::ColorType::Rgba8).unwrap();
                    }));
                    ctx.invalidate_all_views();
                }
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"option_0_Copy").is_some());
                ctx.simulate_window_event(key("escape"),id,ctx.presenter(id).unwrap());
            });
            wait().await;
            app.update(|ctx|tab_menu(ctx,id,"tab_1"));
            wait().await;
            app.update(|ctx|{
                choose(ctx,id,"tab_menu_New group");
                for event in [Event::TypedCharacters{chars:"Local".into()},key("enter")] {
                    assert!(ctx.simulate_window_event(event,id,ctx.presenter(id).unwrap()));
                }
            });
            wait().await;
            app.update(|ctx|{
                let member=ctx.element_position_by_id_at_last_frame(id,"tab_1").unwrap();
                assert!(member.origin().x()>=20.,"expected grouped tab: {member:?}");
                click(ctx,id,member.center().x(),member.origin().y()-18.);
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"tab_1").is_none());
                assert!(ctx.element_position_by_id_at_last_frame(id,"tab_2").is_some());
                assert!(ctx.simulate_window_event(key("cmd-1"),id,ctx.presenter(id).unwrap()));
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"tab_1").is_some());
                assert!(ctx.simulate_window_event(key("cmd-w"),id,ctx.presenter(id).unwrap()));
            });
            wait().await;
            app.update(|ctx|{
                choose(ctx,id,"close_cancel");
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"tab_1").is_some());
                for e in [key("cmd-f"),Event::SetMarkedText{marked_text:"中文".into(),selected_range:2..2},Event::ClearMarkedText,Event::TypedCharacters{chars:"ready".into()}] {
                    ctx.simulate_window_event(e,id,ctx.presenter(id).unwrap());
                }
            });
            wait().await;
            app.update(|ctx|{
                let bounds = |name| ctx.element_position_by_id_at_last_frame(id, name).unwrap();
                let bar = bounds("history_find");
                let previous = bounds("find_previous");
                let next = bounds("find_next");
                let close = bounds("find_close");
                assert!(bar.origin_x() < previous.origin_x());
                assert!(previous.max_x() < next.origin_x() && next.max_x() < close.origin_x());
                assert!(close.max_x() < bar.max_x());
                for (control, expected) in [(None, "READY"), (Some("find_previous"), "Ready"), (Some("find_next"), "READY")] {
                    if let Some(control) = control {
                        choose(ctx, id, control);
                    }
                    ctx.simulate_window_event(key("cmd-c"), id, ctx.presenter(id).unwrap());
                    assert_eq!(ctx.clipboard().read().plain_text, expected);
                }
                choose(ctx, id, "find_close");
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"history_find").is_none());
                ctx.clipboard().write(warpui::clipboard::ClipboardContent {
                    plain_text: "cleared for copy check".into(),
                    ..Default::default()
                });
                ctx.simulate_window_event(key("cmd-c"), id, ctx.presenter(id).unwrap());
                assert_eq!(ctx.clipboard().read().plain_text, "READY");
                ctx.simulate_window_event(key("cmd-w"),id,ctx.presenter(id).unwrap());
            });
            wait().await;
            app.update(|ctx|choose(ctx,id,"close_anyway"));
            wait().await;
            app.update(|ctx|{
                assert!(ctx.simulate_window_event(key("cmd-shift-B"),id,ctx.presenter(id).unwrap()));
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"tab_2").is_none());
                assert!(ctx.element_position_by_id_at_last_frame(id,"local_clock").is_none());
                assert!(ctx.simulate_window_event(key("cmd-shift-B"),id,ctx.presenter(id).unwrap()));
            });
            wait().await;
            app.update(|ctx|{
                let gear=ctx.element_position_by_id_at_last_frame(id,"preferences").unwrap();
                let clock=ctx.element_position_by_id_at_last_frame(id,"local_clock").unwrap();
                assert!(gear.origin_x()<20. && gear.origin_y()>=620.);
                assert!(clock.origin_x()>gear.origin_x()+gear.width()+16.);
                choose(ctx,id,"preferences");
            });
            wait().await;
            app.update(|ctx|{
                let panel=ctx.element_position_by_id_at_last_frame(id,"popup").unwrap();
                click(ctx,id,panel.center().x(),panel.origin().y()+10.);
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"settings_done").is_some(),"click inside settings dismissed it");
                choose(ctx,id,"preferences");
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"settings_done").is_none(),"second gear click did not dismiss settings");
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"tab_1").is_none());
                assert!(ctx.element_position_by_id_at_last_frame(id,"tab_2").is_some());
                assert!(ctx.simulate_window_event(key("cmd-n"),id,ctx.presenter(id).unwrap()));
                assert!(ctx.simulate_window_event(key("cmd-t"),id,ctx.presenter(id).unwrap()));
            });
            wait().await;
            let fresh = app.update(|ctx| ctx.window_ids().find(|w| *w != id).unwrap());
            app.update(|ctx| {
                assert!(ctx.element_position_by_id_at_last_frame(fresh, "pane_1").is_none());
                assert!(ctx.element_position_by_id_at_last_frame(fresh, "workspace_fterm").is_none());
            });
            if let Some(path) = std::env::var_os("FTERM_EMPTY_FRAME") {
                app.update(|ctx| {
                    ctx.windows().platform_window(fresh).unwrap().as_ctx().request_frame_capture(Box::new(move |mut frame| {
                        frame.ensure_rgba();
                        image::save_buffer(path,&frame.data,frame.width,frame.height,image::ColorType::Rgba8).unwrap();
                    }));
                    ctx.invalidate_all_views();
                });
                wait().await;
            }
            app.update(|ctx| choose(ctx, fresh, "empty_workspace_action"));
            wait().await;
            app.update(|ctx| {
                assert!(ctx.element_position_by_id_at_last_frame(fresh, "popup").is_some());
                assert!(ctx.element_position_by_id_at_last_frame(fresh, "pane_1").is_none());
                ctx.simulate_window_event(key("escape"), fresh, ctx.presenter(fresh).unwrap());
            });
            wait().await;
            assert!(!settings_path.with_file_name("workspace.json").exists());
            let remote_file = settings_path.with_file_name("workspace.json");
            let ssh_fixture = std::env::var("FTERM_TEST_SSH_HOST").ok();
            let ssh_workspace = std::env::var_os("FTERM_TEST_SSH_WORKSPACE_ID")
                .map(|id| id.to_str().unwrap().parse::<u64>().expect("invalid SSH fixture workspace ID"))
                .unwrap_or(42);
            let workspace = format!("workspace_fterm-ws-{ssh_workspace:016x}");
            let destination = ssh_fixture.as_deref().unwrap_or("example.invalid");
            let (user, host) = destination.split_once('@').unwrap_or(("", destination));
            std::fs::write(&remote_file, serde_json::json!({
                "version":4,
                "workspaces":[{"id":ssh_workspace,"name":"Server","ssh":{"host":host,"user":user,"port":null}}],
                "windows":[{"workspace":ssh_workspace,"hidden":true,"tmux_session":"dev"}]
            }).to_string()).unwrap();
            let deferred = app.update(|ctx| {
                let old = ctx.window_ids().collect::<Vec<_>>();
                fterm::reopen(ctx, false);
                ctx.window_ids().find(|w| !old.contains(w)).unwrap()
            });
            wait().await;
            app.update(|ctx| {
                assert!(ctx.element_position_by_id_at_last_frame(deferred, &workspace).is_some());
                assert!(ctx.element_position_by_id_at_last_frame(deferred, "pane_1").is_none());
                fterm::save_workspace(ctx).unwrap();
                let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&remote_file).unwrap()).unwrap();
                assert_eq!(saved["windows"][0]["tmux_session"], "dev");
            });
            if ssh_fixture.is_some() {
                app.update(|ctx| choose(ctx, deferred, &format!("toggle_fterm-ws-{ssh_workspace:016x}")));
                Timer::after(Duration::from_millis(50)).await;
                app.update(|ctx| choose(ctx, deferred, &workspace));
                for _ in 0..30 {
                    wait().await;
                    if app.update(|ctx| ctx.element_position_by_id_at_last_frame(deferred, "pane_0").is_some()) {
                        break;
                    }
                }
                app.update(|ctx| {
                    assert!(ctx.element_position_by_id_at_last_frame(deferred, "pane_0").is_some(),
                        "remote tmux was not restored after selecting the folder during SSH authentication");
                });
                let visible = |ctx: &mut warpui::AppContext, id| {
                    ctx.element_position_by_id_at_last_frame(deferred, id).is_some()
                };
                let path_item = "option_10_Download This File…";
                let copy_path_item = "option_11_Copy Remote Path";
                let split_item = "option_6_Split Pane Up";
                let menu_y = |ctx: &mut warpui::AppContext, item| {
                    ctx.element_position_by_id_at_last_frame(deferred, item)
                        .unwrap_or_else(|| panic!("missing {item}")).origin().y()
                };
                let assert_transfer_footer = |ctx: &mut warpui::AppContext| {
                    let split = menu_y(ctx, split_item);
                    assert!(menu_y(ctx, "upload_file") > split, "upload should follow the pane actions");
                    assert!(menu_y(ctx, "download_file") > split, "download should follow the pane actions");
                };
                if !app.update(|ctx| visible(ctx, workspace.as_str())) {
                    app.update(|ctx| choose(ctx, deferred, "sidebar_toggle"));
                    wait_until(&workspace, || app.update(|ctx| visible(ctx, workspace.as_str()))).await;
                }
                app.update(|ctx| tab_menu(ctx, deferred, &workspace));
                wait_until("connected SSH workspace menu", || app.update(|ctx| visible(ctx, "edit_workspace"))).await;
                app.update(|ctx| {
                    assert!(!visible(ctx, "upload_file") && !visible(ctx, "download_file"));
                    ctx.simulate_window_event(key("escape"), deferred, ctx.presenter(deferred).unwrap());
                });
                wait_until("workspace menu dismissal", || app.update(|ctx| !visible(ctx, "popup"))).await;
                app.update(|ctx| {
                    let center = ctx.element_position_by_id_at_last_frame(deferred, "pane_0").unwrap().center();
                    right(ctx, deferred, center.x(), center.y(), true);
                });
                wait_until("SSH terminal menu", || app.update(|ctx| visible(ctx, split_item))).await;
                app.update(|ctx| {
                    assert_transfer_footer(ctx);
                    ctx.simulate_window_event(key("escape"), deferred, ctx.presenter(deferred).unwrap());
                });
                wait_until("terminal menu dismissal", || app.update(|ctx| !visible(ctx, "popup"))).await;
                let transfer_dir = std::env::var("FTERM_TEST_SSH_TRANSFER_DIR").ok();
                let drop_dir = std::env::var("FTERM_TEST_SSH_DROP_DIR").ok();
                let unavailable_pane_dir = std::env::var("FTERM_TEST_SSH_PANE_CWD_UNAVAILABLE")
                    .is_ok_and(|value| value == "1");
                let hover_fixture = std::env::var("FTERM_TEST_SSH_HOVER").ok();
                if matches!(hover_fixture.as_deref(), Some("1" | "checks")) {
                    let hover = |ctx: &mut warpui::AppContext, over_path| {
                        let bounds = ctx.element_position_by_id_at_last_frame(deferred, "pane_0").unwrap();
                        let dx = if over_path { 4. } else { bounds.width() - 12. };
                        let position = bounds.origin() + vec2f(dx, 5.);
                        ctx.simulate_window_event(Event::MouseMoved {
                            position, cmd: false, shift: false, is_synthetic: false,
                        }, deferred, ctx.presenter(deferred).unwrap());
                    };
                    let has_tooltip = |ctx: &mut warpui::AppContext| {
                        ctx.element_position_by_id_at_last_frame(deferred, "terminal_link").is_some()
                    };
                    let confirm_hover = |ctx: &mut warpui::AppContext| {
                        if has_tooltip(ctx) {
                            return true;
                        }
                        hover(ctx, true);
                        false
                    };
                    app.update(|ctx| {
                        hover(ctx, true);
                        hover(ctx, false);
                    });
                    wait().await;
                    assert!(!app.update(has_tooltip), "moving off the path left a stale tooltip");
                    wait_until("remote file tooltip", || app.update(confirm_hover)).await;
                    app.update(|ctx| {
                        let position = ctx.element_position_by_id_at_last_frame(deferred, "pane_0")
                            .unwrap().origin() + vec2f(4., 5.);
                        right(ctx, deferred, position.x(), position.y(), true);
                    });
                    wait_until(copy_path_item, || app.update(|ctx| visible(ctx, copy_path_item))).await;
                    app.update(|ctx| {
                        assert!(menu_y(ctx, path_item) < menu_y(ctx, copy_path_item));
                        assert!(menu_y(ctx, copy_path_item) < menu_y(ctx, split_item));
                        ctx.clipboard().write(warpui::clipboard::ClipboardContent {
                            plain_text: "old clipboard".into(),
                            ..Default::default()
                        });
                        choose(ctx, deferred, copy_path_item);
                        let copied = ctx.clipboard().read().plain_text;
                        assert!(std::path::Path::new(&copied).is_absolute(), "{copied:?}");
                    });
                    wait_until("copy path menu dismissal", || app.update(|ctx| !visible(ctx, "popup"))).await;
                    app.update(|ctx| hover(ctx, false));
                    wait().await;
                    assert!(!app.update(has_tooltip), "the remote file tooltip did not clear");
                    if transfer_dir.is_some() {
                        for item in ["download_file", path_item] {
                            let confirmed = item == path_item;
                            if confirmed {
                                wait_until("remote file tooltip after dismissing the picker", || app.update(confirm_hover)).await;
                            }
                            app.update(|ctx| {
                                let position = ctx.element_position_by_id_at_last_frame(deferred, "pane_0")
                                    .unwrap().origin() + vec2f(4., 5.);
                                right(ctx, deferred, position.x(), position.y(), true);
                            });
                            wait_until(item, || app.update(|ctx| visible(ctx, item))).await;
                            app.update(|ctx| {
                                assert_transfer_footer(ctx);
                                assert_eq!(visible(ctx, path_item), confirmed);
                                assert_eq!(visible(ctx, copy_path_item), confirmed);
                                if confirmed {
                                    assert!(menu_y(ctx, path_item) < menu_y(ctx, split_item));
                                }
                                choose(ctx, deferred, item);
                            });
                            wait_until("the initial transfer step", || app.update(|ctx| visible(ctx, "picker_primary"))).await;
                            app.update(|ctx| {
                                assert_eq!(visible(ctx, "transfer_filename"), confirmed,
                                    "only the verified path should skip selecting a source");
                                if !confirmed {
                                    ctx.simulate_window_event(key("enter"), deferred, ctx.presenter(deferred).unwrap());
                                }
                            });
                            wait_until("the preselected file's destination", || app.update(|ctx| visible(ctx, "transfer_filename"))).await;
                            if confirmed {
                                app.update(|ctx| choose(ctx, deferred, "picker_change_source"));
                                wait_until("the restored source selection", || app.update(|ctx| {
                                    visible(ctx, "picker_primary") && !visible(ctx, "transfer_filename")
                                })).await;
                            }
                            app.update(|ctx| ctx.simulate_window_event(key("escape"), deferred, ctx.presenter(deferred).unwrap()));
                            wait_until("picker dismissal", || app.update(|ctx| !visible(ctx, "popup"))).await;
                        }
                    }
                    if hover_fixture.as_deref() == Some("checks") {
                        for y in [25., 43.] {
                            wait_until("unconfirmed remote path status", || app.update(|ctx| {
                                if visible(ctx, "terminal_link_status") {
                                    return true;
                                }
                                let position = ctx.element_position_by_id_at_last_frame(deferred, "pane_0")
                                    .unwrap().origin() + vec2f(4., y);
                                ctx.simulate_window_event(Event::MouseMoved {
                                    position, cmd: false, shift: false, is_synthetic: false,
                                }, deferred, ctx.presenter(deferred).unwrap());
                                false
                            })).await;
                            app.update(|ctx| {
                                assert!(!has_tooltip(ctx));
                                let position = ctx.element_position_by_id_at_last_frame(deferred, "pane_0")
                                    .unwrap().origin() + vec2f(4., y);
                                right(ctx, deferred, position.x(), position.y(), true);
                            });
                            wait_until("ordinary download for an unconfirmed file", || {
                                app.update(|ctx| visible(ctx, "download_file"))
                            }).await;
                            app.update(|ctx| {
                                assert!(!visible(ctx, copy_path_item) && !visible(ctx, path_item));
                                ctx.simulate_window_event(key("escape"), deferred, ctx.presenter(deferred).unwrap());
                            });
                            wait_until("remote path menu dismissal", || app.update(|ctx| !visible(ctx, "popup"))).await;
                            app.update(|ctx| hover(ctx, false));
                            wait_until("remote path status dismissal", || app.update(|ctx| !visible(ctx, "terminal_link_status"))).await;
                        }
                    }
                }
                if let Ok(marker) = std::env::var("FTERM_TEST_SSH_HISTORY") {
                    wait().await;
                    app.update(|ctx| {
                        for event in [key("cmd-f"), Event::TypedCharacters { chars: marker.clone() }, key("cmd-c")] {
                            ctx.simulate_window_event(event, deferred, ctx.presenter(deferred).unwrap());
                        }
                        assert_eq!(ctx.clipboard().read().plain_text, marker);
                    });
                }
                if let Some(remote_dir) = transfer_dir {
                    let source = settings_dir.path().join("upload");
                    let destination = settings_dir.path().join("download");
                    let finished = destination.join("finished");
                    std::fs::create_dir(&source).unwrap();
                    std::fs::create_dir_all(finished.join("archive")).unwrap();
                    let collision = finished.join("existing.bin");
                    std::fs::write(&collision, b"existing download").unwrap();
                    let name = format!("fterm-{} [copy].bin", uuid::Uuid::new_v4());
                    let payload: Vec<u8> = (0..130_000).map(|i| (i % 251) as u8).collect();
                    std::fs::write(source.join("source.bin"), &payload).unwrap();
                    let send_key = |ctx: &mut warpui::AppContext, stroke| {
                        assert!(ctx.simulate_window_event(key(stroke), deferred, ctx.presenter(deferred).unwrap()));
                    };
                    let pane_name = format!("pane-{name}");
                    let mut cases = vec![
                        ("upload_file", source.join("source.bin"), Some(remote_dir.as_str()), name.as_str()),
                        ("download_file", std::path::Path::new(&remote_dir).join(&name), Some(destination.to_str().unwrap()), "received.bin"),
                    ];
                    if drop_dir.is_some() || unavailable_pane_dir {
                        cases.push(("upload_file", source.join("source.bin"), None, pane_name.as_str()));
                    }
                    for (item, file, target, save_as) in cases {
                        let upload = item == "upload_file";
                        let pane_upload = upload && target.is_none();
                        let close_during_transfer = upload && target.is_some();
                        let expected_pane_target = pane_upload.then(|| {
                            let directory = if unavailable_pane_dir {
                                remote_dir.as_str()
                            } else {
                                drop_dir.as_deref().unwrap()
                            };
                            std::path::Path::new(directory).canonicalize().unwrap().join(save_as)
                        });
                        app.update(|ctx| {
                            let center = ctx.element_position_by_id_at_last_frame(deferred, "pane_0").unwrap().center();
                            right(ctx, deferred, center.x(), center.y(), true);
                        });
                        wait_until(item, || app.update(|ctx| visible(ctx, item))).await;
                        app.update(|ctx| {
                            if item == "download_file" {
                                assert_transfer_footer(ctx);
                                assert!(!visible(ctx, path_item));
                            }
                            choose(ctx, deferred, item);
                        });
                        wait_until("source browser", || app.update(|ctx| visible(ctx, "picker_go_to"))).await;
                        app.update(|ctx| send_key(ctx, "cmd-l"));
                        wait_until("source location input", || app.update(|ctx| visible(ctx, "picker_location_input"))).await;
                        app.update(|ctx| picker_type(ctx, deferred, file.to_str().unwrap()));
                        wait_until("Next after entering a file path", || app.update(|ctx| visible(ctx, "picker_primary"))).await;
                        if upload {
                            app.update(|ctx| send_key(ctx, "enter"));
                        } else {
                            let entry = format!("picker_entry_{}", file.file_name().unwrap().to_str().unwrap());
                            app.update(|ctx| {
                                let pos = ctx.element_position_by_id_at_last_frame(deferred, &entry).unwrap().center();
                                click_with_count(ctx, deferred, pos.x(), pos.y(), 2);
                            });
                        }
                        let choose_pane_destination = upload && unavailable_pane_dir;
                        if choose_pane_destination {
                            wait_until("the unavailable tmux directory warning", || {
                                app.update(|ctx| visible(ctx, "picker_destination_required"))
                            }).await;
                            app.update(|ctx| {
                                assert!(!visible(ctx, "picker_primary") && !visible(ctx, "transfer_filename"));
                                send_key(ctx, "enter");
                            });
                        } else {
                            wait_until("destination browser", || app.update(|ctx| visible(ctx, "transfer_filename"))).await;
                        }
                        if let Some(target) = target.or_else(|| choose_pane_destination.then_some(remote_dir.as_str())) {
                            app.update(|ctx| send_key(ctx, "cmd-l"));
                            wait_until("destination location input", || app.update(|ctx| visible(ctx, "picker_location_input"))).await;
                            app.update(|ctx| picker_type(ctx, deferred, target));
                        }
                        wait_until("destination filename", || app.update(|ctx| visible(ctx, "transfer_filename"))).await;
                        if !upload {
                            app.update(|ctx| {
                                assert!(visible(ctx, "picker_entry_finished"));
                                send_key(ctx, "down");
                                send_key(ctx, "enter");
                            });
                            wait_until("the selected destination subfolder", || app.update(|ctx| {
                                visible(ctx, "transfer_filename") && visible(ctx, "picker_entry_archive")
                            })).await;
                            app.update(|ctx| send_key(ctx, "tab"));
                        }
                        app.update(|ctx| {
                            send_key(ctx, "cmd-a");
                            ctx.simulate_window_event(Event::TypedCharacters { chars: save_as.into() }, deferred, ctx.presenter(deferred).unwrap());
                        });
                        if !upload && let Some(path) = std::env::var_os("FTERM_TRANSFER_FRAME") {
                            let (tx, rx) = async_channel::bounded(1);
                            app.update(|ctx| {
                                ctx.windows().platform_window(deferred).unwrap().as_ctx().request_frame_capture(
                                    Box::new(move |frame| tx.try_send(frame).unwrap())
                                );
                                ctx.invalidate_all_views();
                            });
                            wait().await;
                            let mut frame = rx.try_recv().expect("transfer picker frame");
                            frame.ensure_rgba();
                            image::save_buffer(path, &frame.data, frame.width, frame.height, image::ColorType::Rgba8).unwrap();
                        }
                        if !upload {
                            app.update(|ctx| {
                                send_key(ctx, "cmd-a");
                                ctx.simulate_window_event(Event::TypedCharacters { chars: "existing.bin".into() }, deferred, ctx.presenter(deferred).unwrap());
                                send_key(ctx, "enter");
                            });
                            wait_until("download name conflict in the destination picker", || {
                                app.update(|ctx| visible(ctx, "picker_feedback") && visible(ctx, "transfer_filename"))
                            }).await;
                            assert_eq!(std::fs::read(&collision).unwrap(), b"existing download");
                            app.update(|ctx| {
                                ctx.simulate_window_event(Event::TypedCharacters { chars: save_as.into() }, deferred, ctx.presenter(deferred).unwrap());
                            });
                            assert!(!finished.join(save_as).exists(), "editing a conflicting name must not start a download");
                        }
                        if let Some(target) = &expected_pane_target {
                            assert!(!target.exists(), "selecting a tmux pane directory must not upload");
                        }
                        app.update(|ctx| {
                            send_key(ctx, "enter");
                            if close_during_transfer {
                                ctx.windows().close_window(deferred, TerminationMode::Cancellable);
                            }
                        });
                        if close_during_transfer {
                            wait_until("close confirmation", || app.update(|ctx| visible(ctx, "close_cancel"))).await;
                            app.update(|ctx| ctx.simulate_window_event(key("enter"), deferred, ctx.presenter(deferred).unwrap()));
                        }
                        wait_until("transfer completion", || app.update(|ctx| visible(ctx, "picker_done"))).await;
                        app.update(|ctx| {
                            let bounds = |name| ctx.element_position_by_id_at_last_frame(deferred, name).unwrap();
                            let done = bounds("picker_done");
                            let path = bounds("picker_transfer_target");
                            assert!((bounds("popup").max_x() - done.max_x() - 19.).abs() < 1.);
                            assert!(path.height() < 22.);
                            assert_eq!(visible(ctx, "picker_show_in_finder"), !upload);
                            right(ctx, deferred, path.center().x(), path.center().y(), true);
                            let label = ctx.clipboard().read().plain_text;
                            choose(ctx, deferred, "picker_copy_path");
                            let copied = ctx.clipboard().read().plain_text;
                            if upload {
                                assert!(std::path::Path::new(&copied).is_absolute());
                                assert!(copied.ends_with(&format!("/{save_as}")));
                                assert!(label.strip_suffix(&copied).is_some_and(|host| host.ends_with(':')));
                            }
                            if let Some(target) = &expected_pane_target {
                                assert_eq!(copied, target.to_str().unwrap());
                                assert_eq!(std::fs::read(target).unwrap(), payload);
                            }
                            if !upload {
                                let saved = finished.canonicalize().unwrap().join(save_as);
                                assert_eq!(copied, saved.to_str().unwrap());
                                assert_eq!(copied, label);
                            }
                            choose(ctx, deferred, "picker_done");
                        });
                        wait_until("picker dismissal", || app.update(|ctx| !visible(ctx, "popup"))).await;
                    }
                    assert_eq!(std::fs::read(finished.join("received.bin")).unwrap(), payload);
                    println!("SSH file picker: keyboard navigation and renamed upload/download preserved the complete file");
                }
                if let Some(remote_drop_dir) = drop_dir {
                    let remote_dir = std::path::Path::new(&remote_drop_dir);
                    let name = format!("drop-{} [copy]", uuid::Uuid::new_v4());
                    let folder = settings_dir
                        .path()
                        .join("A local directory long enough to make the source path overflow the confirmation")
                        .join(&name);
                    let file = folder.with_extension("bin");
                    let default_folder = remote_dir.canonicalize().unwrap().join(&name);
                    let default_file = default_folder.with_extension("bin");
                    let browse_start = remote_dir.join(format!("{name} destination"));
                    let destination_dir = browse_start.join("chosen folder");
                    std::fs::create_dir_all(&destination_dir).unwrap();
                    let received_folder = destination_dir.join(&name);
                    let received_file = destination_dir.join("renamed file.bin");
                    let edited_file = received_file.to_str().unwrap();
                    let edited_folder = format!("{}/", destination_dir.display());
                    let before_browsing = browse_start.join("renamed file.bin");
                    let expected_selection = destination_dir.canonicalize().unwrap().join("renamed file.bin");
                    let payload: Vec<u8> = (0..130_000).map(|i| (i % 251) as u8).collect();
                    std::fs::create_dir_all(folder.join("nested/empty")).unwrap();
                    std::fs::write(folder.join("nested/data file.bin"), &payload).unwrap();
                    std::fs::write(&file, &payload).unwrap();
                    let drop = |ctx: &mut warpui::AppContext, path: &std::path::Path| {
                        drop_files(ctx, deferred, "pane_0", vec![path.to_str().unwrap().into()]);
                    };
                    let confirming = |ctx: &mut warpui::AppContext| {
                        visible(ctx, "drop_upload_destination") && visible(ctx, "picker_primary")
                    };
                    let edit_destination = |ctx: &mut warpui::AppContext, path: &str| {
                        choose(ctx, deferred, "drop_upload_destination");
                        ctx.simulate_window_event(key("cmd-a"), deferred, ctx.presenter(deferred).unwrap());
                        ctx.simulate_window_event(
                            Event::TypedCharacters { chars: path.into() }, deferred, ctx.presenter(deferred).unwrap(),
                        );
                    };
                    app.update(|ctx| drop(ctx, &file));
                    wait_until("dropped upload confirmation", || app.update(confirming)).await;
                    app.update(|ctx| {
                        let bounds = |id| ctx.element_position_by_id_at_last_frame(deferred, id).unwrap();
                        let source = bounds("drop_upload_source");
                        let destination = bounds("drop_upload_destination");
                        let browse = bounds("drop_upload_browse");
                        let upload = bounds("picker_primary");
                        assert!(source.height() < destination.height(), "the long source path should fit on one line");
                        assert!(source.origin().y() + source.height() < destination.origin().y());
                        assert!(destination.origin().x() + destination.width() < browse.origin().x());
                        assert!((destination.center().y() - browse.center().y()).abs() < 1.);
                        assert!((browse.width() - browse.height()).abs() < 1., "the browse icon should have a square hit area");
                        assert!((upload.origin().x() + upload.width() - browse.origin().x() - browse.width()).abs() < 1.);
                        right(ctx, deferred, source.center().x(), source.center().y(), true);
                        assert_eq!(ctx.clipboard().read().plain_text, file.to_str().unwrap());
                        ctx.simulate_window_event(key("cmd-a"), deferred, ctx.presenter(deferred).unwrap());
                        ctx.simulate_window_event(key("cmd-c"), deferred, ctx.presenter(deferred).unwrap());
                        assert_eq!(
                            ctx.clipboard().read().plain_text,
                            default_file.to_str().unwrap(),
                        );
                        edit_destination(ctx, "relative/path.bin");
                        choose(ctx, deferred, "picker_primary");
                    });
                    wait_until("invalid destination feedback", || app.update(|ctx| visible(ctx, "drop_upload_error"))).await;
                    app.update(|ctx| {
                        assert!(confirming(ctx));
                        edit_destination(ctx, edited_file);
                        ctx.simulate_window_event(key("enter"), deferred, ctx.presenter(deferred).unwrap());
                    });
                    wait().await;
                    assert!(!received_file.exists() && !default_file.exists(), "Return must not upload an edited drop");
                    app.update(|ctx| {
                        assert!(confirming(ctx));
                        ctx.simulate_window_event(key("escape"), deferred, ctx.presenter(deferred).unwrap());
                    });
                    wait_until("confirmation dismissal", || app.update(|ctx| !visible(ctx, "popup"))).await;
                    assert!(!received_file.exists() && !default_file.exists(), "dismissing confirmation must not upload");
                    for (path, target, destination) in [
                        (&file, &received_file, edited_file),
                        (&folder, &received_folder, edited_folder.as_str()),
                    ] {
                        app.update(|ctx| drop(ctx, path));
                        wait_until("dropped upload confirmation", || app.update(confirming)).await;
                        assert!(!target.exists(), "nothing should be uploaded before confirmation");
                        if path == &file {
                            app.update(|ctx| edit_destination(ctx, before_browsing.to_str().unwrap()));
                            for apply in [false, true] {
                                app.update(|ctx| choose(ctx, deferred, "drop_upload_browse"));
                                wait_until("folder picker starts at the edited path's parent", || {
                                    app.update(|ctx| visible(ctx, "picker_entry_chosen folder"))
                                }).await;
                                app.update(|ctx| choose(ctx, deferred, "picker_entry_chosen folder"));
                                wait_until("opened destination folder", || app.update(|ctx| {
                                    visible(ctx, "picker_go_to") && !visible(ctx, "picker_entry_chosen folder")
                                })).await;
                                app.update(|ctx| choose(ctx, deferred, if apply { "picker_primary" } else { "picker_cancel" }));
                                wait_until("returned to upload confirmation", || app.update(confirming)).await;
                                app.update(|ctx| {
                                    for event in [key("cmd-a"), key("cmd-c")] {
                                        ctx.simulate_window_event(event, deferred, ctx.presenter(deferred).unwrap());
                                    }
                                    let expected = if apply { &expected_selection } else { &before_browsing };
                                    assert_eq!(ctx.clipboard().read().plain_text, expected.to_str().unwrap());
                                });
                                assert!(!target.exists(), "choosing a folder must not upload the dropped file");
                            }
                        } else {
                            app.update(|ctx| edit_destination(ctx, destination));
                        }
                        app.update(|ctx| {
                            choose(ctx, deferred, "picker_primary");
                        });
                        wait_until("dropped upload result", || app.update(|ctx| {
                            visible(ctx, "picker_done") || visible(ctx, "error_ok")
                        })).await;
                        app.update(|ctx| {
                            assert!(!visible(ctx, "picker_show_in_finder"));
                            choose(ctx, deferred, "picker_copy_path");
                            let target = if path == &file { &expected_selection } else { target };
                            assert_eq!(ctx.clipboard().read().plain_text, target.to_str().unwrap());
                            choose(ctx, deferred, "picker_done");
                        });
                        wait_until("upload dismissal", || app.update(|ctx| !visible(ctx, "popup"))).await;
                    }
                    assert_eq!(std::fs::read(&received_file).unwrap(), payload);
                    assert_eq!(std::fs::read(received_folder.join("nested/data file.bin")).unwrap(), payload);
                    assert!(received_folder.join("nested/empty").is_dir());
                    assert!(!default_file.exists() && !default_folder.exists(), "an edited drop must not use the default path");
                    std::fs::write(&file, b"replacement").unwrap();
                    let retry_file = destination_dir.join("retried file.bin");
                    for (source, target) in [(&file, &received_file), (&folder, &received_folder)] {
                        app.update(|ctx| drop(ctx, source));
                        wait_until("conflicting upload confirmation", || app.update(confirming)).await;
                        app.update(|ctx| {
                            edit_destination(ctx, target.to_str().unwrap());
                            choose(ctx, deferred, "picker_primary");
                        });
                        wait_until("upload conflict in the drop confirmation", || {
                            app.update(|ctx| confirming(ctx) && visible(ctx, "drop_upload_error"))
                        }).await;
                        assert_eq!(std::fs::read(&received_file).unwrap(), payload);
                        assert_eq!(std::fs::read(received_folder.join("nested/data file.bin")).unwrap(), payload);
                        app.update(|ctx| {
                            ctx.simulate_window_event(key("cmd-c"), deferred, ctx.presenter(deferred).unwrap());
                            assert_eq!(ctx.clipboard().read().plain_text, target.file_name().unwrap().to_str().unwrap());
                            for event in [key("cmd-a"), key("cmd-c")] {
                                ctx.simulate_window_event(event, deferred, ctx.presenter(deferred).unwrap());
                            }
                            assert_eq!(ctx.clipboard().read().plain_text, target.to_str().unwrap());
                            if source == &file {
                                edit_destination(ctx, retry_file.to_str().unwrap());
                                ctx.simulate_window_event(key("enter"), deferred, ctx.presenter(deferred).unwrap());
                            } else {
                                choose(ctx, deferred, "picker_cancel");
                            }
                        });
                        if source == &file {
                            wait().await;
                            assert!(!retry_file.exists(), "Return must not restart a conflicting upload");
                            app.update(|ctx| choose(ctx, deferred, "picker_primary"));
                            wait_until("renamed retry completion", || app.update(|ctx| visible(ctx, "picker_done"))).await;
                            assert_eq!(std::fs::read(&retry_file).unwrap(), b"replacement");
                            app.update(|ctx| choose(ctx, deferred, "picker_done"));
                        }
                        wait_until("upload conflict dismissal", || app.update(|ctx| !visible(ctx, "popup"))).await;
                    }
                    let cancel_name = format!("{name} cancelled");
                    let cancelled = settings_dir.path().join(&cancel_name);
                    let remote_cancelled = remote_dir.join(&cancel_name);
                    std::fs::create_dir(&cancelled).unwrap();
                    std::fs::File::create(cancelled.join("large.bin")).unwrap().set_len(128 * 1024 * 1024).unwrap();
                    app.update(|ctx| drop(ctx, &cancelled));
                    wait_until("folder upload confirmation", || app.update(confirming)).await;
                    app.update(|ctx| choose(ctx, deferred, "picker_primary"));
                    wait_until("the in-progress folder upload", || {
                        remote_cancelled.is_dir() && app.update(|ctx| visible(ctx, "picker_progress"))
                    }).await;
                    app.update(|ctx| {
                        let bounds = |name| ctx.element_position_by_id_at_last_frame(deferred, name).unwrap();
                        let progress = bounds("picker_progress");
                        let cancel = bounds("picker_cancel");
                        assert!(progress.width() > 350. && progress.height() <= 6.);
                        assert!((cancel.max_x() - progress.max_x()).abs() < 1.);
                        choose(ctx, deferred, "picker_cancel");
                    });
                    wait_until("upload cancellation and cleanup", || {
                        !remote_cancelled.exists() && app.update(|ctx| !visible(ctx, "popup"))
                    }).await;
                    println!("SSH file drop: folder selection updated only the destination, and explicit confirmation uploaded to the edited paths");
                }
            }
            app.update(|ctx| {
                ctx.windows().close_window(deferred, TerminationMode::ForceTerminate);
            });
            std::fs::remove_file(&remote_file).unwrap();
            wait().await;
            app.update(|ctx| choose(ctx, fresh, "new_workspace"));
            wait().await;
            app.update(|ctx| choose(ctx, fresh, "remote_workspace"));
            wait().await;
            app.update(|ctx| {
                for event in [
                    Event::TypedCharacters { chars: "Server".into() }, key("tab"),
                    Event::TypedCharacters { chars: "example.invalid".into() }, key("tab"),
                    Event::TypedCharacters { chars: "tester".into() }, key("tab"),
                    Event::TypedCharacters { chars: "65536".into() }, key("enter"),
                ] {
                    ctx.simulate_window_event(event, fresh, ctx.presenter(fresh).unwrap());
                }
            });
            wait().await;
            assert!(!settings_path.with_file_name("workspace.json").exists());
            app.update(|ctx| {
                assert!(ctx.element_position_by_id_at_last_frame(fresh, "remote_workspace").is_some());
                ctx.simulate_window_event(key("escape"), fresh, ctx.presenter(fresh).unwrap());
            });
            wait().await;
            app.update(|ctx| choose(ctx, fresh, "new_workspace"));
            wait().await;
            let working_directory = settings_dir.path().canonicalize().unwrap().join("Local work");
            std::fs::create_dir(&working_directory).unwrap();
            app.update(|ctx| {
                let popup = ctx.element_position_by_id_at_last_frame(fresh, "popup").unwrap();
                let padding = popup.origin() + vec2f(10., 10.);
                click(ctx, fresh, padding.x(), padding.y());
                let directory = ctx.element_position_by_id_at_last_frame(fresh, "workspace_directory_input").unwrap();
                let browse = ctx.element_position_by_id_at_last_frame(fresh, "browse_directory").unwrap();
                assert!((browse.width() - 32.).abs() < 1. && (browse.height() - 32.).abs() < 1.);
                assert!((browse.center().y() - directory.center().y()).abs() < 1.);
                let position = directory.origin() + vec2f(4., 4.);
                let cursor = ctx.presenter(fresh).unwrap().borrow_mut().dispatch_event(
                    Event::MouseMoved { position, cmd: false, shift: false, is_synthetic: false },
                    ctx,
                ).cursor_update;
                assert!(matches!(cursor, Some(CursorUpdate::Set { cursor: Cursor::IBeam, .. })));
                for event in [
                    Event::TypedCharacters { chars: "Locaz".into() },
                    key("shift-left"),
                    key("cmd-c"),
                ] {
                    assert!(ctx.simulate_window_event(event, fresh, ctx.presenter(fresh).unwrap()));
                }
                assert_eq!(ctx.clipboard().read().plain_text, "z");
                for event in [
                    Event::TypedCharacters { chars: "l".into() },
                    key("tab"),
                    Event::TypedCharacters { chars: format!("{}/.", working_directory.display()) },
                ] {
                    assert!(ctx.simulate_window_event(event, fresh, ctx.presenter(fresh).unwrap()));
                }
                choose(ctx, fresh, "browse_directory");
            });
            for _ in 0..10 {
                wait().await;
                if app.update(|ctx| ctx.element_position_by_id_at_last_frame(fresh, "picker_current").is_some()) {
                    break;
                }
            }
            app.update(|ctx| {
                let bounds = |name| ctx.element_position_by_id_at_last_frame(fresh, name).unwrap();
                let hidden = bounds("picker_hidden");
                let cancel = bounds("picker_cancel");
                let select = bounds("picker_primary");
                let popup = bounds("popup");
                assert!(hidden.max_x() + 40. < cancel.origin_x());
                assert!(cancel.max_x() < select.origin_x());
                assert!((hidden.origin_x() - popup.origin_x() - 19.).abs() < 1.);
                assert!((popup.max_x() - select.max_x() - 19.).abs() < 1.);
                assert!(ctx.simulate_window_event(key("enter"), fresh, ctx.presenter(fresh).unwrap()));
            });
            wait().await;
            assert!(!settings_path.with_file_name("workspace.json").exists());
            app.update(|ctx| {
                assert!(ctx.element_position_by_id_at_last_frame(fresh, "workspace_directory_input").is_some());
                assert!(ctx.simulate_window_event(key("enter"), fresh, ctx.presenter(fresh).unwrap()));
            });
            wait().await;
            let catalog = || serde_json::from_slice::<serde_json::Value>(
                &std::fs::read(settings_path.with_file_name("workspace.json")).unwrap(),
            ).unwrap();
            let saved = catalog();
            let first_workspace = &saved["workspaces"][0];
            assert_eq!(first_workspace["name"], "Local");
            assert_eq!(first_workspace["working_directory"], serde_json::json!(working_directory));
            let first = first_workspace["id"].as_u64().unwrap();
            let first_socket = format!("fterm-ws-{first:016x}");
            let first_row = format!("workspace_{first_socket}");
            let first_add = format!("add_{first_socket}");
            app.update(|ctx| {
                assert!(ctx.element_position_by_id_at_last_frame(fresh, "pane_1").is_none());
                let header = ctx.element_position_by_id_at_last_frame(fresh, &first_row).unwrap().center();
                right(ctx, fresh, header.x(), header.y(), true);
                assert_eq!(ctx.clipboard().read().plain_text, format!("Local ({})", working_directory.display()));
                choose(ctx, fresh, &first_add);
            });
            wait().await;
            app.update(|ctx| choose(ctx, fresh, "new_terminal"));
            wait().await;
            let cwd_file = settings_dir.path().join("fterm-cwd");
            let output_path = cwd_file.to_str().unwrap().replace('\'', "'\\''");
            app.update(|ctx| {
                for event in [
                    Event::TypedCharacters { chars: format!("pwd -P > '{output_path}'") },
                    key("enter"),
                ] {
                    assert!(ctx.simulate_window_event(event, fresh, ctx.presenter(fresh).unwrap()));
                }
            });
            let expected = format!("{}\n", working_directory.display());
            for _ in 0..10 {
                if std::fs::read_to_string(&cwd_file).is_ok_and(|cwd| cwd == expected) {
                    break;
                }
                wait().await;
            }
            assert_eq!(std::fs::read_to_string(cwd_file).expect("workspace shell did not start in its configured directory"), expected);
            println!("Workspace input: dialog padding, I-beam, selection, title and shell directory passed");
            let bounds = |ctx: &mut warpui::AppContext, window, name| {
                ctx.element_position_by_id_at_last_frame(window, name).unwrap()
            };
            let (default_tab, default_peer, pane) = app.update(|ctx| {
                let sizes = (bounds(ctx, id, "tab_2"), bounds(ctx, fresh, "tab_1"), bounds(ctx, fresh, "pane_1"));
                choose(ctx, id, "view_options");
                sizes
            });
            wait().await;
            for (option, saved) in [("option_12_Large", "large"), ("option_10_Small", "small"), ("option_11_Default", "default")] {
                app.update(|ctx| choose(ctx, id, option));
                wait().await;
                let prefs: serde_json::Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
                assert_eq!(prefs["sidebar_size"], saved);
                app.update(|ctx| {
                    for (tab, baseline) in [(bounds(ctx, id, "tab_2"), default_tab), (bounds(ctx, fresh, "tab_1"), default_peer)] {
                        match saved {
                            "large" => assert!(tab.height() > baseline.height()),
                            "small" => assert!(tab.height() < baseline.height()),
                            _ => assert_eq!(tab, baseline),
                        }
                    }
                    assert_eq!(bounds(ctx, fresh, "pane_1"), pane);
                });
            }
            app.update(|ctx| {
                ctx.simulate_window_event(key("escape"), id, ctx.presenter(id).unwrap());
            });
            wait().await;
            app.update(|ctx|{
                assert_eq!(ctx.window_ids().count(),2);
                let other=ctx.window_ids().find(|w|*w!=id).unwrap();
                assert!(ctx.element_position_by_id_at_last_frame(other,"tab_1").is_some());
                assert!(ctx.element_position_by_id_at_last_frame(other,"tab_2").is_none());
                let start=ctx.element_position_by_id_at_last_frame(id,"tab_2").unwrap().center();
                let end=ctx.element_position_by_id_at_last_frame(id,"tab_3").unwrap().center();
                drag(ctx,id,start,end);
            });
            wait().await;
            app.update(|ctx|{
                let top=ctx.element_position_by_id_at_last_frame(id,"tab_3").unwrap();
                let bottom=ctx.element_position_by_id_at_last_frame(id,"tab_2").unwrap();
                assert!(top.origin().y()<bottom.origin().y(),"drag did not reorder tabs");
                assert!(ctx.simulate_window_event(key("cmd-2"),id,ctx.presenter(id).unwrap()));
                assert!(ctx.simulate_window_event(key("cmd-d"),id,ctx.presenter(id).unwrap()));
            });
            wait().await;
            app.update(|ctx|{
                let left=ctx.element_position_by_id_at_last_frame(id,"pane_2").expect("left pane");
                let right_pane=ctx.element_position_by_id_at_last_frame(id,"pane_4").expect("right pane");
                assert!(right_pane.origin().x()>left.center().x() && (left.width()-right_pane.width()).abs()<2., "{left:?} {right_pane:?}");
                let start=vec2f((left.center().x()+right_pane.center().x())/2.,left.center().y());
                let end=start+vec2f(-70.,0.);
                drag(ctx,id,start,end);
            });
            wait().await;
            app.update(|ctx|{
                let left=ctx.element_position_by_id_at_last_frame(id,"pane_2").unwrap();
                assert!(left.width()<330., "divider did not resize {left:?}");
                assert!(ctx.simulate_window_event(key("cmd-shift-D"),id,ctx.presenter(id).unwrap()));
            });
            wait().await;
            app.update(|ctx|{
                let top=ctx.element_position_by_id_at_last_frame(id,"pane_4").unwrap();
                let bottom=ctx.element_position_by_id_at_last_frame(id,"pane_5").unwrap();
                assert!(top.center().y()<bottom.origin().y() && top.width()==bottom.width());
                let pos=ctx.element_position_by_id_at_last_frame(id,"tab_2").unwrap().center();
                right(ctx,id,pos.x(),pos.y(),false);
            });
            wait().await;
            app.update(|ctx|choose(ctx,id,"tab_menu_Close Tab"));
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"close_anyway").is_some());
                ctx.simulate_window_event(key("escape"),id,ctx.presenter(id).unwrap());
            });
            wait().await;
            app.update(|ctx|{
                for n in [2,4,5] {assert!(ctx.element_position_by_id_at_last_frame(id,format!("pane_{n}")).is_some());}
                choose(ctx,id,"view_options");
            });
            wait().await;
            app.update(|ctx| choose(ctx,id,"option_8_Panes"));
            wait().await;
            app.update(|ctx|{
                ctx.simulate_window_event(key("escape"),id,ctx.presenter(id).unwrap());
            });
            wait().await;
            app.update(|ctx|{
                choose(ctx,id,"pane_item_4");
                if let Some(path)=std::env::var_os("FTERM_SPLIT_FRAME") {
                    ctx.windows().platform_window(id).unwrap().as_ctx().request_frame_capture(Box::new(move|mut frame|{
                        frame.ensure_rgba();
                        image::save_buffer(path,&frame.data,frame.width,frame.height,image::ColorType::Rgba8).unwrap();
                    }));
                    ctx.invalidate_all_views();
                }
            });
            wait().await;
            app.update(|ctx|{
                for name in ["cmd-1","cmd-2","cmd-w"] {
                    ctx.simulate_window_event(key(name),id,ctx.presenter(id).unwrap());
                }
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"pane_4").is_none());
                assert!(ctx.element_position_by_id_at_last_frame(id,"pane_5").unwrap().height()>550.);
                right(ctx,id,320.,150.,true);
            });
            wait().await;
            app.update(|ctx|choose(ctx,id,"option_6_Split Pane Up"));
            wait().await;
            app.update(|ctx|{
                let upper=ctx.element_position_by_id_at_last_frame(id,"pane_6").unwrap();
                let lower=ctx.element_position_by_id_at_last_frame(id,"pane_2").unwrap();
                assert!(upper.center().y()<lower.origin().y());
                click(ctx,id,lower.center().x(),lower.center().y());
                ctx.simulate_window_event(key("cmd-w"),id,ctx.presenter(id).unwrap());
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"pane_2").is_none());
                assert!(ctx.element_position_by_id_at_last_frame(id,"pane_6").is_some());
                for event in [Event::TypedCharacters{chars:"exit".into()},key("enter")] {
                    assert!(ctx.simulate_window_event(event,id,ctx.presenter(id).unwrap()));
                }
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(id,"pane_5").unwrap().width()>750.);
                assert!(ctx.element_position_by_id_at_last_frame(id,"tab_2").is_some());
                println!("Split panes: resize, nested layout, sidebar focus, context menu, collapse and tab restore passed");
            });
            let output=settings_dir.path().join("pane-size");
            let size_window=app.update(|ctx|{
                let previous=ctx.window_ids().collect::<Vec<_>>();
                let shell=tty::Shell::new("/bin/sh".into(),vec!["-c".into(),
                    "for step in baseline right left; do read line; stty size >> \"$1\"; done; IFS= read -r line; { stty size; printf '%s' \"$line\"; } >> \"$1\"; read line".into(),"sh".into(),output.to_str().unwrap().into()]);
                fterm::open(ctx,Some(shell),false);
                ctx.window_ids().find(|w|!previous.contains(w)).unwrap()
            });
            wait().await;
            app.update(|ctx|{
                ctx.simulate_window_event(key("cmd-d"),size_window,ctx.presenter(size_window).unwrap());
            });
            wait().await;
            app.update(|ctx|drag(ctx,size_window,vec2f(644.,300.),vec2f(574.,300.)));
            wait().await;
            app.update(|ctx|{
                click(ctx,size_window,320.,200.);
            });
            wait().await;
            let zoom=|ctx:&mut warpui::AppContext,x,cmd,dy,precise|{
                let event=Event::ScrollWheel{
                    position:vec2f(x,200.),delta:vec2f(0.,dy),precise,
                    modifiers:warpui::event::ModifiersState{cmd,ctrl:!cmd,..Default::default()},
                };
                assert!(ctx.simulate_window_event(event,size_window,ctx.presenter(size_window).unwrap()));
            };
            let before_zoom=std::fs::read(&settings_path).unwrap();
            app.update(|ctx|ctx.simulate_window_event(key("enter"),size_window,ctx.presenter(size_window).unwrap()));
            wait().await;
            let baseline=std::fs::read_to_string(&output).expect("left pane did not receive Enter");
            let parse_size=|line:&str| {
                let (rows,cols)=line.trim().split_once(' ').expect("stty rows and columns");
                (rows.parse::<usize>().unwrap(),cols.trim().parse::<usize>().unwrap())
            };
            let (rows,cols)=parse_size(&baseline);
            app.update(|ctx|zoom(ctx,800.,true,1.,false));
            wait().await;
            app.update(|ctx|ctx.simulate_window_event(key("enter"),size_window,ctx.presenter(size_window).unwrap()));
            wait().await;
            assert_eq!(std::fs::read_to_string(&output).unwrap(),baseline.repeat(2),"zooming the right pane changed left geometry or keyboard focus");
            app.update(|ctx|zoom(ctx,320.,false,1.,false));
            wait().await;
            app.update(|ctx|ctx.simulate_window_event(key("enter"),size_window,ctx.presenter(size_window).unwrap()));
            wait().await;
            let sizes=std::fs::read_to_string(&output).unwrap();
            let (zoom_rows,zoom_cols)=parse_size(sizes.lines().nth(2).expect("left pane size after zoom"));
            assert!(zoom_rows<rows && zoom_cols<cols,"Ctrl-scroll did not enlarge left pane text: {sizes}");
            app.update(|ctx|{
                zoom(ctx,320.,true,-20.,true);
                zoom(ctx,320.,true,-20.,true);
            });
            wait().await;
            assert_eq!(std::fs::read(&settings_path).unwrap(),before_zoom);
            app.update(|ctx|{
                ctx.simulate_window_event(Event::SetMarkedText{marked_text:"zhong".into(),selected_range:5..5},size_window,ctx.presenter(size_window).unwrap());
            });
            wait().await;
            app.update(|ctx|{
                for e in [Event::ClearMarkedText,Event::TypedCharacters{chars:"中文e\u{301}👩‍💻".into()}] {
                    ctx.simulate_window_event(e,size_window,ctx.presenter(size_window).unwrap());
                }
                ctx.simulate_window_event(key("enter"),size_window,ctx.presenter(size_window).unwrap());
            });
            wait().await;
            let dimensions=std::fs::read_to_string(&output).expect("focused pane did not receive Enter");
            std::fs::remove_file(&output).unwrap();
            assert_eq!(dimensions,format!("{sizes}{baseline}中文e\u{301}👩‍💻"));
            println!("Resized split PTY: {}",dimensions.trim());
            app.update(|ctx|{
                assert!(ctx.simulate_window_event(key("cmd-,"),size_window,ctx.presenter(size_window).unwrap()));
            });
            wait().await;
            app.update(|ctx|choose(ctx,size_window,"nav_about"));
            wait().await;
            let (tx,rx)=async_channel::bounded(1);
            let (icon,scale)=app.update(|ctx|{
                let title=ctx.element_position_by_id_at_last_frame(size_window,"about_title").unwrap();
                let icon=ctx.element_position_by_id_at_last_frame(size_window,"about_icon").unwrap();
                assert!(icon.origin_x()+icon.width()<title.origin_x());
                assert!(ctx.element_position_by_id_at_last_frame(size_window,"restore_page_defaults").is_none());
                for link in ["about_github", "about_issue"] {
                    assert!(ctx.element_position_by_id_at_last_frame(size_window,link).is_some());
                }
                assert!(ctx.element_position_by_id_at_last_frame(size_window,"check_for_updates").is_some());
                let platform=ctx.windows().platform_window(size_window).unwrap();
                let native=platform.as_ctx();
                native.request_frame_capture(Box::new(move |frame|tx.try_send(frame).unwrap()));
                (icon,native.backing_scale_factor())
            });
            wait().await;
            let mut frame=rx.try_recv().expect("About drawable");
            frame.ensure_rgba();
            let left=((icon.origin_x()+12.)*scale) as usize*4;
            let right_edge=((icon.origin_x()+icon.width()-12.)*scale) as usize*4;
            let colors=frame.data.chunks_exact(frame.width as usize*4)
                .skip(((icon.origin_y()+12.)*scale) as usize)
                .take(((icon.height()-24.)*scale) as usize)
                .flat_map(|row|row[left..right_edge].chunks_exact(4).map(|p|[p[0],p[1],p[2]]))
                .collect::<std::collections::HashSet<_>>();
            assert!(colors.len()>32,"About icon did not render");
            for enabled in [true, false] {
                app.update(|ctx| choose(ctx, size_window, "auto_check_updates"));
                wait().await;
                let prefs: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
                assert_eq!(prefs["auto_check_updates"], enabled);
            }
            assert_eq!(std::fs::read(&last_update_path).unwrap(), last_update_time);
            app.update(|ctx|choose(ctx,size_window,"nav_theme"));
            assert_eq!(std::fs::read(&settings_path).unwrap(),before_zoom);
            wait().await;
            app.update(|ctx|choose(ctx,size_window,"Warp Light"));
            wait().await;
            app.update(|ctx|choose(ctx,size_window,"nav_shell"));
            wait().await;
            app.update(|ctx|choose(ctx,size_window,"bash"));
            wait().await;
            let saved: serde_json::Value=serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
            assert_eq!(saved["theme"],"light");
            assert_eq!(saved["shell"],"/bin/bash");
            let (tx,rx)=async_channel::bounded(1);
            app.update(|ctx|{
                let bounds = |name| ctx.element_position_by_id_at_last_frame(size_window, name).unwrap();
                let disabled = bounds("session_persistence_disabled");
                assert!(disabled.origin_y() + disabled.height() <= bounds("restore_page_defaults").origin_y(), "shell options overlap the footer");
                ctx.windows().platform_window(id).unwrap().as_ctx().request_frame_capture(Box::new(move|frame|tx.try_send(frame).unwrap()));
                if let Some(path)=std::env::var_os("FTERM_SETTINGS_FRAME") {
                    ctx.windows().platform_window(size_window).unwrap().as_ctx().request_frame_capture(Box::new(move|mut frame|{
                        frame.ensure_rgba();
                        image::save_buffer(path,&frame.data,frame.width,frame.height,image::ColorType::Rgba8).unwrap();
                    }));
                }
                ctx.invalidate_all_views();
            });
            wait().await;
            let mut light=rx.try_recv().expect("second window theme");
            light.ensure_rgba();
            let offset=(light.width as usize*450+850)*4;
            assert_eq!(&light.data[offset..offset+3], &[255,255,255]);
            app.update(|ctx|{
                choose(ctx,size_window,"settings_done");
                ctx.simulate_window_event(key("cmd-t"),size_window,ctx.presenter(size_window).unwrap());
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(size_window,"pane_3").is_some());
                for event in [Event::TypedCharacters{chars:"[ -n \"$BASH_VERSION\" ] && shopt -q login_shell && exit".into()},key("enter")] {
                    assert!(ctx.simulate_window_event(event,size_window,ctx.presenter(size_window).unwrap()));
                }
            });
            for _ in 0..16 {
                wait().await;
                if app.update(|ctx|ctx.element_position_by_id_at_last_frame(size_window,"pane_3").is_none()) {
                    break;
                }
            }
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(size_window,"pane_3").is_none(),"new tab did not run Bash");
                assert!(ctx.element_position_by_id_at_last_frame(size_window,"pane_1").is_some());
                assert!(ctx.element_position_by_id_at_last_frame(size_window,"pane_2").is_some());
                choose(ctx,size_window,"preferences");
            });
            wait().await;
            app.update(|ctx|choose(ctx,size_window,"shell_custom"));
            wait().await;
            app.update(|ctx|{
                for event in [Event::TypedCharacters{chars:"/missing/fterm-shell".into()},key("enter")] {
                    ctx.simulate_window_event(event,size_window,ctx.presenter(size_window).unwrap());
                }
            });
            wait().await;
            let unchanged: serde_json::Value=serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
            assert_eq!(saved,unchanged);
            app.update(|ctx|choose(ctx,size_window,"zsh"));
            wait().await;
            app.update(|ctx|choose(ctx,size_window,"login_shell"));
            wait().await;
            app.update(|ctx|{
                choose(ctx,size_window,"settings_done");
                ctx.simulate_window_event(key("cmd-d"),size_window,ctx.presenter(size_window).unwrap());
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(size_window,"pane_4").is_some());
                for event in [Event::TypedCharacters{chars:"[[ -n $ZSH_VERSION && ! -o login ]] && exit".into()},key("enter")] {
                    assert!(ctx.simulate_window_event(event,size_window,ctx.presenter(size_window).unwrap()));
                }
            });
            for _ in 0..16 {
                wait().await;
                if app.update(|ctx|ctx.element_position_by_id_at_last_frame(size_window,"pane_4").is_none()) {
                    break;
                }
            }
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(size_window,"pane_4").is_none(),"new split did not run non-login zsh");
                choose(ctx,size_window,"preferences");
            });
            wait().await;
            app.update(|ctx|choose(ctx,size_window,"restore_page_defaults"));
            wait().await;
            let reset: serde_json::Value=serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
            assert_eq!(reset["theme"],"light");
            assert_eq!(reset["session_persistence"],"auto");
            assert_eq!(reset["login_shell"],true);
            assert!(reset["shell"].is_null());
            app.update(|ctx|choose(ctx,size_window,"session_persistence_disabled"));
            wait().await;
            app.update(|ctx|choose(ctx,size_window,"nav_theme"));
            wait().await;
            app.update(|ctx|choose(ctx,size_window,"restore_page_defaults"));
            wait().await;
            let reset: serde_json::Value=serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
            assert_eq!(reset["theme"],"classic");
            assert_eq!(reset["session_persistence"],"disabled");
            let normal=app.update(|ctx|ctx.window_ids().find(|w|*w!=id && *w!=size_window).unwrap());
            app.update(|ctx|{
                for e in [Event::TypedCharacters{chars:"cd /private/tmp".into()},key("enter")] {
                    ctx.simulate_window_event(e,normal,ctx.presenter(normal).unwrap());
                }
            });
            wait().await;
            app.update(|ctx|{
                ctx.simulate_window_event(key("cmd-d"),normal,ctx.presenter(normal).unwrap());
            });
            wait().await;
            app.update(|ctx|{
                ctx.simulate_window_event(key("cmd-shift-D"),normal,ctx.presenter(normal).unwrap());
            });
            wait().await;
            app.update(|ctx|drag(ctx,normal,vec2f(644.,300.),vec2f(574.,300.)));
            wait().await;
            app.update(|ctx|tab_menu(ctx,normal,"tab_1"));
            wait().await;
            app.update(|ctx|{
                choose(ctx,normal,"tab_menu_New group");
                for e in [Event::TypedCharacters{chars:"Saved group".into()},key("enter")] {
                    ctx.simulate_window_event(e,normal,ctx.presenter(normal).unwrap());
                }
            });
            wait().await;
            let restored=app.update(|ctx|{
                fterm::save_workspace(ctx).unwrap();
                assert_eq!(catalog()["workspaces"].as_array().unwrap().len(), 1);
                let old=ctx.window_ids().collect::<Vec<_>>();
                fterm::reopen(ctx,false);
                ctx.window_ids().find(|w|!old.contains(w)).unwrap()
            });
            wait().await;
            app.update(|ctx| {
                assert!(ctx.element_position_by_id_at_last_frame(restored, "empty_workspace_action").is_some());
                assert!(ctx.element_position_by_id_at_last_frame(restored, "pane_1").is_none());
                choose(ctx, restored, "empty_workspace_action");
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.element_position_by_id_at_last_frame(restored,"pane_1").is_some());
                assert!(ctx.element_position_by_id_at_last_frame(restored,"pane_2").is_none());
                let tab=ctx.element_position_by_id_at_last_frame(restored,"tab_1").unwrap();
                let folder=ctx.element_position_by_id_at_last_frame(restored,&first_row).unwrap();
                assert!(tab.origin_y() >= folder.origin_y()+folder.height() && tab.origin_y() < folder.origin_y()+folder.height()+10.);
                fterm::save_workspace(ctx).unwrap();
                let file=settings_path.with_file_name("workspace.json");
                let good=std::fs::read(&file).unwrap();
                for invalid in ["{broken", r#"{"version":3,"windows":[]}"#] {
                    std::fs::write(&file, invalid).unwrap();
                    assert!(fterm::save_workspace(ctx).is_err());
                    assert_eq!(std::fs::read_to_string(&file).unwrap(), invalid);
                }
                std::fs::write(&file,good).unwrap();
                println!("Guarded close, IME search and fresh local startup passed");
            });
            app.update(|ctx|choose(ctx,size_window,"nav_window"));
            wait().await;
            app.update(|ctx|choose(ctx,size_window,"notify_on_bell"));
            wait().await;
            let prefs: serde_json::Value=serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
            assert_eq!(prefs["notify_on_bell"],true);
            app.update(|ctx|choose(ctx,size_window,"window_size"));
            wait().await;
            app.update(|ctx|{
                for event in [Event::TypedCharacters{chars:"640x400".into()},key("enter")] {
                    ctx.simulate_window_event(event,size_window,ctx.presenter(size_window).unwrap());
                }
            });
            wait().await;
            let resized=app.update(|ctx|{
                let old=ctx.window_ids().collect::<Vec<_>>();
                let shell=tty::Shell::new("/bin/sh".into(),vec!["-c".into(),"read line".into()]);
                fterm::open(ctx,Some(shell),false);
                ctx.window_ids().find(|w|!old.contains(w)).unwrap()
            });
            wait().await;
            let (tx,rx)=async_channel::bounded(2);
            app.update(|ctx|{
                for (window,expected) in [(size_window,(1040,660)),(resized,(640,400))] {
                    let tx=tx.clone();
                    ctx.windows().platform_window(window).unwrap().as_ctx().request_frame_capture(Box::new(move|frame|{
                        tx.try_send((expected,frame.width,frame.height)).unwrap();
                    }));
                }
                ctx.invalidate_all_views();
            });
            wait().await;
            for _ in 0..2 {
                let ((w,h),width,height)=rx.try_recv().unwrap();
                assert_eq!((width as f32,height as f32),(w as f32*scale,h as f32*scale));
            }
            app.update(|ctx| {
                assert!(ctx.simulate_window_event(
                    key("cmd-,"),
                    resized,
                    ctx.presenter(resized).unwrap(),
                ));
            });
            wait().await;
            for theme in ["fterm", "Warp Light"] {
                app.update(|ctx| choose(ctx, resized, "nav_theme"));
                wait().await;
                app.update(|ctx| choose(ctx, resized, theme));
                wait().await;
                app.update(|ctx| choose(ctx, resized, "nav_window"));
                wait().await;
                app.update(|ctx| choose(ctx, resized, "window_size"));
                wait().await;
                let saved = std::fs::read(&settings_path).unwrap();
                app.update(|ctx| {
                    for e in [Event::TypedCharacters { chars: "639x399".into() }, key("enter")] {
                        assert!(ctx.simulate_window_event(
                            e, resized, ctx.presenter(resized).unwrap(),
                        ));
                    }
                });
                wait().await;
                assert_eq!(std::fs::read(&settings_path).unwrap(), saved);
                app.update(|ctx| {
                    let bounds = |name| {
                        ctx.element_position_by_id_at_last_frame(resized, name).unwrap()
                    };
                    let input = bounds("settings_input");
                    let error = bounds("settings_validation");
                    let done = bounds("settings_done");
                    let reset = bounds("restore_page_defaults");
                    assert!(input.max_y() <= error.origin_y() && error.origin_y() - input.max_y() < 8.);
                    assert!(error.max_y() < done.origin_y(), "{theme}: error overlaps footer");
                    assert!(reset.max_x() < done.origin_x());
                    assert!(done.max_x() <= 640. && done.max_y() <= 400.);
                    assert!(ctx.simulate_window_event(
                        key("escape"),
                        resized,
                        ctx.presenter(resized).unwrap(),
                    ));
                });
                wait().await;
                app.update(|ctx| {
                    assert!(ctx.element_position_by_id_at_last_frame(resized, "settings_validation").is_none());
                });
            }
            app.update(|ctx| choose(ctx, resized, "nav_theme"));
            wait().await;
            app.update(|ctx| choose(ctx, resized, "fterm"));
            wait().await;
            app.update(|ctx| choose(ctx, resized, "settings_done"));
            wait().await;
            app.update(|ctx|choose(ctx,size_window,"restore_page_defaults"));
            wait().await;
            let defaults: serde_json::Value=serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
            assert_eq!(defaults["window_size"],serde_json::json!([1040,660]));
            assert_eq!(defaults["notify_on_bell"],false);
            assert_eq!(defaults["session_persistence"],"disabled");
            let active=app.update(|ctx|{
                let active=ctx.windows().active_window();
                ctx.terminate_app(TerminationMode::Cancellable,None);
                active
            });
            wait().await;
            app.update(|ctx|{
                let owners=ctx.window_ids().filter(|&window|{
                    ctx.element_position_by_id_at_last_frame(window,"close_cancel").is_some()
                }).collect::<Vec<_>>();
                assert_eq!(owners.len(),1,"only one workspace should show quit confirmation");
                if let Some(active)=active {
                    assert_eq!(owners[0],active);
                }
                choose(ctx,owners[0],"close_cancel");
            });
            wait().await;
            app.update(|ctx|{
                assert!(ctx.window_ids().any(|window|window==resized));
                assert!(ctx.window_ids().all(|window|{
                    ctx.element_position_by_id_at_last_frame(window,"close_cancel").is_none()
                }));
                ctx.windows().close_window(resized,TerminationMode::Cancellable);
            });
            wait().await;
            app.update(|ctx|{
                let owners=ctx.window_ids().filter(|&window|{
                    ctx.element_position_by_id_at_last_frame(window,"close_anyway").is_some()
                }).collect::<Vec<_>>();
                assert_eq!(owners,[resized]);
                choose(ctx,resized,"close_anyway");
            });
            wait().await;
            app.update(|ctx|{
                assert!(!ctx.window_ids().any(|w|w==resized),"closed window still registered");
                assert!(ctx.windows().platform_window(resized).is_none());
                ctx.invalidate_all_views();
            });
            wait().await;
            app.update(|ctx|assert!(ctx.element_position_by_id_at_last_frame(id,"pane_5").is_some()));
            println!("Native close: window removed and surviving windows redrawn");
            app.update(|ctx|{
                for window in ctx.window_ids().collect::<Vec<_>>() {
                    ctx.windows().close_window(window,TerminationMode::ForceTerminate);
                }
            });
            wait().await;
            app.update(|ctx|{
                assert_eq!(ctx.window_ids().count(),0);
                fterm::open(ctx,None,false);
            });
            wait().await;
            app.update(|ctx|{
                let window=ctx.window_ids().next().unwrap();
                assert!(ctx.element_position_by_id_at_last_frame(window,"pane_1").is_some());
                println!("Last native window closed and a new terminal rendered");
            });
            #[cfg(target_os = "macos")]
            {
                let native_app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
                let menu = native_app.mainMenu().unwrap()
                    .itemAtIndex(0).unwrap()
                    .submenu().unwrap();
                assert_eq!(menu.title().to_string(), "fterm");
                update_menu_index(&menu);
                if let Some(test_dir) = std::env::var_os("FTERM_TEST_TMUX_DIR") {
                    assert_eq!(std::env::var_os("TMUX_TMPDIR"), Some(test_dir.clone()));
                    assert!(std::path::Path::new(&test_dir).is_dir());
                    let first_toggle = format!("toggle_{first_socket}");
                    let session_a = format!("{first_socket}_session_0");
                    let session_b = format!("{first_socket}_session_1");
                    let tmux = |args: &[&str]| {
                        std::process::Command::new("tmux").args(["-L", &first_socket]).args(args).output().unwrap()
                    };
                    assert!(!tmux(&["list-sessions"]).status.success(), "tmux GUI test requires an empty test directory");
                    struct StopTestTmux(String);
                    impl Drop for StopTestTmux {
                        fn drop(&mut self) {
                            let _ = std::process::Command::new("tmux").args(["-L", &self.0, "kill-server"]).output();
                        }
                    }
                    let _cleanup = StopTestTmux(first_socket.clone());
                    let tmux_text = |args: &[&str]| {
                        let output = tmux(args);
                        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
                        String::from_utf8(output.stdout).unwrap()
                    };
                    assert!(menu.indexOfItemWithTitle(&NSString::from_str("Open tmux Workspace")) < 0);
                    tmux_text(&["-f", "/dev/null", "new-session", "-d", "-s", "fterm"]);
                    let window = app.update(|ctx| {
                        let window = ctx.window_ids().next().unwrap();
                        choose(ctx, window, &first_add);
                        window
                    });
                    wait().await;
                    app.update(|ctx| choose(ctx, window, "new_tab_with_name"));
                    wait().await;
                    app.update(|ctx| {
                        assert!(ctx.simulate_window_event(key("escape"), window, ctx.presenter(window).unwrap()));
                    });
                    wait().await;
                    app.update(|ctx| {
                        assert!(ctx.element_position_by_id_at_last_frame(window, "popup").is_none());
                        assert!(ctx.element_position_by_id_at_last_frame(window, "tab_2").is_none());
                        choose(ctx, window, &first_add);
                    });
                    wait().await;
                    app.update(|ctx| choose(ctx, window, "new_tab_with_name"));
                    wait().await;
                    app.update(|ctx| {
                        for event in [Event::TypedCharacters{chars:"本地标签".into()}, key("enter")] {
                            assert!(ctx.simulate_window_event(event, window, ctx.presenter(window).unwrap()));
                        }
                    });
                    wait().await;
                    app.update(|ctx| {
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_2").is_some());
                        fterm::save_workspace(ctx).unwrap();
                        assert!(catalog()["windows"].as_array().unwrap().is_empty());
                        for event in [Event::TypedCharacters { chars: "printf '\\a'".into() }, key("enter")] {
                            ctx.simulate_window_event(event, window, ctx.presenter(window).unwrap());
                        }
                        assert!(ctx.simulate_window_event(key("cmd-1"), window, ctx.presenter(window).unwrap()));
                        choose(ctx, window, &first_toggle);
                    });
                    wait().await;
                    app.update(|ctx| {
                        assert!(ctx.element_position_by_id_at_last_frame(window, "tab_1").is_none());
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_1").is_some());
                        assert!(ctx.element_position_by_id_at_last_frame(window, format!("unread_{first_row}")).is_some());
                        assert!(ctx.element_position_by_id_at_last_frame(window, "unread_0_Tab(2)").is_none());
                        choose(ctx, window, &first_toggle);
                    });
                    wait().await;
                    app.update(|ctx| {
                        let folder = ctx.element_position_by_id_at_last_frame(window, &first_row).unwrap();
                        assert!(ctx.element_position_by_id_at_last_frame(window, format!("unread_{first_row}")).is_none());
                        assert!(ctx.element_position_by_id_at_last_frame(window, "unread_0_Tab(2)").is_some());
                        let local = ctx.element_position_by_id_at_last_frame(window, "tab_1").unwrap();
                        let tmux = ctx.element_position_by_id_at_last_frame(window, &session_a).unwrap();
                        assert!(folder.origin_y() < local.origin_y() && local.origin_y() < tmux.origin_y());
                        assert_eq!(local.origin_x(), tmux.origin_x());
                        choose(ctx, window, &session_a);
                    });
                    wait().await;
                    let pid = tmux_text(&["display-message", "-p", "-t", "%0", "#{pane_pid}"]);
                    app.update(|ctx| {
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_0").is_some());
                        for event in [
                            Event::TypedCharacters{chars:"printf '\\033[32mGUI-TMUX-%s\\033[0m\\n' persistent".into()},
                            key("enter"),
                        ] {
                            assert!(ctx.simulate_window_event(event, window, ctx.presenter(window).unwrap()));
                        }
                        choose(ctx, window, "sidebar_add");
                    });
                    wait().await;
                    app.update(|ctx| choose(ctx, window, "new_tab_with_name"));
                    wait().await;
                    let tab_name = "项目 \"A\" $HOME #{pid};";
                    app.update(|ctx| {
                        for event in [Event::TypedCharacters{chars:tab_name.into()}, key("enter")] {
                            assert!(ctx.simulate_window_event(event, window, ctx.presenter(window).unwrap()));
                        }
                    });
                    wait().await;
                    assert_eq!(tmux_text(&["-u", "display-message", "-p", "-t", "@1", "#{window_name}"]).trim(), tab_name);
                    let toggle_a = format!("toggle_{session_a}");
                    app.update(|ctx| {
                        let x = |name: &str| ctx.element_position_by_id_at_last_frame(window, name).unwrap().origin_x();
                        let indent = x(&toggle_a) - x(&first_toggle);
                        assert!(indent > 0.);
                        assert_eq!(x(&session_a) - x(&first_row), indent);
                        assert_eq!(x("tab_1") - x(&session_a), indent);
                        choose(ctx, window, &toggle_a);
                    });
                    wait().await;
                    app.update(|ctx| {
                        assert!(ctx.element_position_by_id_at_last_frame(window, "tab_1").is_none());
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_1").is_some());
                        choose(ctx, window, &toggle_a);
                    });
                    wait().await;
                    let mut rendered_tabs = Vec::new();
                    for field in [None, Some("option_3_Working Directory")] {
                        if let Some(field) = field {
                            app.update(|ctx| choose(ctx, window, "view_options"));
                            wait().await;
                            app.update(|ctx| choose(ctx, window, field));
                            wait().await;
                            app.update(|ctx| assert!(ctx.simulate_window_event(key("escape"), window, ctx.presenter(window).unwrap())));
                            wait().await;
                        }
                        let (tx, rx) = async_channel::bounded(1);
                        let (tab, scale) = app.update(|ctx| {
                            let platform = ctx.windows().platform_window(window).unwrap();
                            let native = platform.as_ctx();
                            native.request_frame_capture(Box::new(move |frame| tx.try_send(frame).unwrap()));
                            (ctx.element_position_by_id_at_last_frame(window, "tab_1").unwrap(), native.backing_scale_factor())
                        });
                        wait().await;
                        let mut frame = rx.try_recv().expect("named tmux tab drawable");
                        frame.ensure_rgba();
                        let left = ((tab.origin_x() + 30.) * scale) as usize * 4;
                        let right = ((tab.origin_x() + tab.width() - 12.) * scale) as usize * 4;
                        rendered_tabs.push(frame.data.chunks_exact(frame.width as usize * 4)
                            .skip(((tab.origin_y() + 8.) * scale) as usize)
                            .take((14. * scale) as usize)
                            .flat_map(|row| row[left..right].iter().copied())
                            .collect::<Vec<_>>());
                    }
                    assert!(rendered_tabs[0].chunks_exact(4).filter(|pixel| pixel[0] > 120).count() > 30,
                        "tmux title row contains no visible text");
                    assert!(rendered_tabs[0] == rendered_tabs[1], "Working Directory hid the explicit tmux tab name");
                    app.update(|ctx| tab_menu(ctx, window, "tab_1"));
                    wait().await;
                    app.update(|ctx| choose(ctx, window, "tab_menu_New group"));
                    wait().await;
                    app.update(|ctx| {
                        for event in [Event::TypedCharacters{chars:"支付".into()}, key("enter")] {
                            assert!(ctx.simulate_window_event(event, window, ctx.presenter(window).unwrap()));
                        }
                    });
                    wait().await;
                    assert_eq!(tmux_text(&["-u", "display-message", "-p", "-t", "@1", "#{window_name}"]).trim(), format!("支付 :: {tab_name}"));
                    let original = format!("支付 :: {tab_name}");
                    let visible = |ctx: &warpui::AppContext, name| {
                        ctx.element_position_by_id_at_last_frame(window, name).is_some()
                    };
                    for (draft, button, expected) in [
                        ("Discard this draft", "rename_cancel", original.as_str()),
                        ("API :: 日志", "rename_save", "支付 :: API :: 日志"),
                    ] {
                        app.update(|ctx| tab_menu(ctx, window, "tab_1"));
                        wait_until("tab rename menu", || app.update(|ctx| visible(ctx, "tab_menu_Rename"))).await;
                        app.update(|ctx| choose(ctx, window, "tab_menu_Rename"));
                        wait_until("inline rename controls", || app.update(|ctx| visible(ctx, "rename_save"))).await;
                        app.update(|ctx| {
                            let bounds = |name| ctx.element_position_by_id_at_last_frame(window, name).unwrap();
                            let tab = bounds("tab_1");
                            let input = bounds("rename_input");
                            let cancel = bounds("rename_cancel");
                            let save = bounds("rename_save");
                            assert!(tab.origin_x() >= 20., "tmux tab should be grouped");
                            assert!(input.max_x() < cancel.origin_x() && cancel.max_x() < save.origin_x());
                            assert!(save.max_x() <= tab.max_x());
                            assert!((input.center().y() - cancel.center().y()).abs() < 1.);
                            assert!((cancel.center().y() - save.center().y()).abs() < 1.);
                            assert!(ctx.simulate_window_event(
                                Event::TypedCharacters { chars: draft.into() },
                                window,
                                ctx.presenter(window).unwrap(),
                            ));
                            choose(ctx, window, button);
                        });
                        wait_until("closed rename editor", || app.update(|ctx| !visible(ctx, "rename_save"))).await;
                        wait_until("tmux tab name after inline rename", || {
                            tmux_text(&["-u", "display-message", "-p", "-t", "@1", "#{window_name}"]).trim() == expected
                        }).await;
                    }
                    tmux_text(&["-u", "rename-window", "-t", "@0", "后端 :: 服务"]);
                    wait().await;
                    app.update(|ctx| {
                        let source = ctx.element_position_by_id_at_last_frame(window, "tab_0").unwrap();
                        let member = ctx.element_position_by_id_at_last_frame(window, "tab_1").unwrap();
                        let start = source.center();
                        drag_and_release(ctx, window, start, start + vec2f(30., 0.), vec2f(start.x(), member.origin().y() - 18.));
                    });
                    wait().await;
                    assert_eq!(tmux_text(&["-u", "display-message", "-p", "-t", "@0", "#{window_name}"]).trim(), "支付 :: 服务");
                    assert_eq!(tmux_text(&["display-message", "-p", "-t", "%0", "#{pane_pid}"]), pid);
                    tmux_text(&["-u", "rename-window", "-t", "@0", "支付 :: 服务"]);
                    tmux_text(&["-u", "rename-window", "-t", "@1", "支付 :: 日志"]);
                    wait().await;
                    let header_y = app.update(|ctx| {
                        let first = ["tab_0", "tab_1"].map(|tab| ctx.element_position_by_id_at_last_frame(window, tab).unwrap().origin().y());
                        let y = first[0].min(first[1]) - 18.;
                        click(ctx, window, 100., y);
                        y
                    });
                    wait().await;
                    app.update(|ctx| {
                        for tab in ["tab_0", "tab_1"] {
                            assert!(ctx.element_position_by_id_at_last_frame(window, tab).is_none());
                        }
                        right(ctx, window, 100., header_y, false);
                    });
                    wait().await;
                    app.update(|ctx| choose(ctx, window, "tab_menu_Ungroup"));
                    wait().await;
                    for (target, name) in [("@0", "服务"), ("@1", "日志")] {
                        assert_eq!(tmux_text(&["-u", "display-message", "-p", "-t", target, "#{window_name}"]).trim(), name);
                    }
                    let single_tab_height = app.update(|ctx| {
                        let tab = ctx.element_position_by_id_at_last_frame(window, "tab_1").unwrap();
                        assert!(ctx.element_position_by_id_at_last_frame(window, "tab_1_panes_1").is_none());
                        choose(ctx, window, "tab_1");
                        assert!(ctx.simulate_window_event(key("ctrl-b"), window, ctx.presenter(window).unwrap()));
                        assert!(ctx.simulate_window_event(Event::TypedCharacters { chars: "%".into() }, window, ctx.presenter(window).unwrap()));
                        tab.height()
                    });
                    wait().await;
                    let before = tmux_text(&["display-message", "-p", "-t", "%1", "#{pane_width}"]);
                    app.update(|ctx| {
                        let tab = ctx.element_position_by_id_at_last_frame(window, "tab_1").unwrap();
                        let count = ctx.element_position_by_id_at_last_frame(window, "tab_1_panes_2").unwrap();
                        assert!(ctx.element_position_by_id_at_last_frame(window, format!("toggle_panes_{first_socket}_1_1")).is_none());
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_item_2").is_none());
                        assert_eq!(tab.height(), single_tab_height, "compact rows should stay one line after a split");
                        assert!(count.origin_x() > tab.origin_x() + 30.);
                        assert!(count.origin_x() + count.width() <= tab.origin_x() + tab.width());
                        let left = ctx.element_position_by_id_at_last_frame(window, "pane_1").unwrap();
                        let right = ctx.element_position_by_id_at_last_frame(window, "pane_2").unwrap();
                        let x = (left.origin_x() + left.width() + right.origin_x()) / 2.;
                        let y = left.center().y();
                        drag(ctx, window, vec2f(x, y), vec2f(x + 70., y));
                    });
                    wait().await;
                    let after = tmux_text(&["display-message", "-p", "-t", "%1", "#{pane_width}"]);
                    assert!(after.trim().parse::<usize>().unwrap() > before.trim().parse::<usize>().unwrap());
                    app.update(|ctx| {
                        for name in ["ctrl-b", "left", "ctrl-b"] {
                            assert!(ctx.simulate_window_event(key(name), window, ctx.presenter(window).unwrap()));
                        }
                        assert!(ctx.simulate_window_event(Event::TypedCharacters { chars: "\"".into() }, window, ctx.presenter(window).unwrap()));
                    });
                    wait().await;
                    assert_eq!(tmux_text(&["display-message", "-p", "-t", "@1", "#{pane_id}"]).trim(), "%3");
                    app.update(|ctx| {
                        let above = ctx.element_position_by_id_at_last_frame(window, "pane_1").unwrap();
                        let below = ctx.element_position_by_id_at_last_frame(window, "pane_3").unwrap();
                        assert_eq!(above.origin_x(), below.origin_x());
                        assert!(above.center().y() < below.origin_y());
                    });
                    tmux_text(&["select-pane", "-t", "%1"]);
                    wait().await;
                    for (keys, expected) in [
                        (&["ctrl-b", "escape", "right"][..], "%1"),
                        (&["ctrl-b", "right"][..], "%2"),
                        (&["ctrl-b", "left", "ctrl-b", "down"][..], "%3"),
                        (&["ctrl-b", "up"][..], "%1"),
                    ] {
                        app.update(|ctx| {
                            for name in keys {
                                assert!(ctx.simulate_window_event(key(name), window, ctx.presenter(window).unwrap()));
                            }
                        });
                        wait().await;
                        assert_eq!(tmux_text(&["display-message", "-p", "-t", "@1", "#{pane_id}"]).trim(), expected);
                    }
                    tmux_text(&["send-keys", "-t", "%1", "-l",
                        "stty -icanon -echo; byte=$(od -An -N1 -tu1); stty sane; echo FT-CTRL-B:$((byte))"]);
                    tmux_text(&["send-keys", "-t", "%1", "Enter"]);
                    wait().await;
                    app.update(|ctx| {
                        for _ in 0..2 {
                            assert!(ctx.simulate_window_event(key("ctrl-b"), window, ctx.presenter(window).unwrap()));
                        }
                    });
                    wait().await;
                    assert!(tmux_text(&["capture-pane", "-p", "-t", "%1"]).contains("FT-CTRL-B:2"));
                    let layout = tmux_text(&["display-message", "-p", "-t", "@1", "#{window_layout}"]);
                    app.update(|ctx| {
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_3").is_some());
                        assert!(ctx.element_position_by_id_at_last_frame(window, "tab_1_panes_2").is_none());
                        assert!(ctx.element_position_by_id_at_last_frame(window, "tab_1_panes_3").is_some());
                        choose(ctx, window, "local_tab_1");
                    });
                    wait().await;
                    assert!(tmux_text(&["capture-pane", "-p", "-t", "%0"]).contains("GUI-TMUX-persistent"));
                    app.update(|ctx| {
                        assert_eq!(ctx.window_ids().count(), 1);
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_1").is_some());
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_3").is_none());
                        choose(ctx, window, &session_a);
                    });
                    wait().await;
                    assert_eq!(tmux_text(&["display-message", "-p", "-t", "%0", "#{pane_pid}"]), pid);
                    assert_eq!(tmux_text(&["display-message", "-p", "-t", "@1", "#{window_layout}"]), layout);
                    app.update(|ctx| {
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_3").is_some());
                        choose(ctx, window, "tab_0");
                    });
                    wait().await;
                    let (tx, rx) = async_channel::bounded(1);
                    let (pane, scale) = app.update(|ctx| {
                        let platform = ctx.windows().platform_window(window).unwrap();
                        let native = platform.as_ctx();
                        native.request_frame_capture(Box::new(move |frame| tx.try_send(frame).unwrap()));
                        (
                            ctx.element_position_by_id_at_last_frame(window, "pane_0").unwrap(),
                            native.backing_scale_factor(),
                        )
                    });
                    wait().await;
                    let mut frame = rx.try_recv().expect("reconnected tmux drawable");
                    frame.ensure_rgba();
                    let green = frame.data.chunks_exact(frame.width as usize * 4)
                        .skip((pane.origin_y() * scale) as usize)
                        .take(((pane.height() - 1.) * scale) as usize)
                        .flat_map(|row| row.chunks_exact(4).skip((pane.origin_x() * scale) as usize))
                        .filter(|pixel| pixel[1] > 110 && pixel[1].saturating_sub(pixel[0]) > 35)
                        .count();
                    assert!(green > 10, "switching back lost the rendered tmux text");
                    app.update(|ctx| choose(ctx, window, &first_add));
                    wait().await;
                    app.update(|ctx| choose(ctx, window, "advanced_terminal"));
                    wait().await;
                    app.update(|ctx| choose(ctx, window, "new_tmux"));
                    wait().await;
                    app.update(|ctx| {
                        for event in [Event::TypedCharacters{chars:"project B".into()}, key("enter")] {
                            assert!(ctx.simulate_window_event(event, window, ctx.presenter(window).unwrap()));
                        }
                    });
                    wait().await;
                    app.update(|ctx| {
                        assert_eq!(ctx.window_ids().count(), 1);
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_4").is_some());
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_0").is_none());
                        assert!(ctx.element_position_by_id_at_last_frame(window, &session_b).is_some());
                    });
                    let other_pid = tmux_text(&["display-message", "-p", "-t", "%4", "#{pane_pid}"]);
                    assert_eq!(tmux_text(&["display-message", "-p", "-t", "%4", "#{session_name}"]).trim(), "project B");
                    let other_session = tmux_text(&["display-message", "-p", "-t", "%4", "#{session_id}"]);
                    tmux_text(&["set-option", "-t", other_session.trim(), "@fterm-order", "0"]);
                    let panes = ["list-panes", "-a", "-F", "#{session_id} #{window_id} #{pane_pid}"];
                    let before_launch = tmux_text(&panes);
                    assert!(catalog()["windows"].as_array().unwrap().is_empty());
                    let launched = app.update(|ctx| {
                        fterm::reopen(ctx, false);
                        ctx.window_ids().find(|&id| id != window).unwrap()
                    });
                    wait_until("startup attached to the first tmux session", || app.update(|ctx| {
                        ctx.element_position_by_id_at_last_frame(launched, "pane_4").is_some()
                    })).await;
                    assert_eq!(tmux_text(&panes), before_launch, "launch created a tmux pane");
                    app.update(|ctx| ctx.windows().close_window(launched, TerminationMode::ForceTerminate));
                    tmux_text(&["set-option", "-u", "-t", other_session.trim(), "@fterm-order"]);
                    wait().await;
                    app.update(|ctx| choose(ctx, window, &session_a));
                    wait().await;
                    tmux_text(&["split-window", "-d", "-t", "%4"]);
                    wait().await;
                    app.update(|ctx| {
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_0").is_some());
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_5").is_none());
                        fterm::save_workspace(ctx).unwrap();
                        let saved: serde_json::Value = serde_json::from_slice(
                            &std::fs::read(settings_path.with_file_name("workspace.json")).unwrap(),
                        ).unwrap();
                        assert_eq!(saved["windows"][0]["tmux_session"], "fterm");
                        assert_eq!(saved["windows"][0]["workspace"], first);
                        assert!(saved["windows"][0].get("tabs").is_none());
                        assert!(saved["windows"][0].get("groups").is_none());
                        choose(ctx, window, &session_b);
                    });
                    wait().await;
                    assert_eq!(tmux_text(&["display-message", "-p", "-t", "%4", "#{pane_pid}"]), other_pid);
                    app.update(|ctx| {
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_4").is_some());
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_5").is_some());
                    });
                    tmux_text(&["kill-session", "-t", "=project B"]);
                    wait().await;
                    app.update(|ctx| {
                        assert_eq!(ctx.window_ids().count(), 1);
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_1").is_some());
                        assert!(ctx.element_position_by_id_at_last_frame(window, &session_b).is_none());
                        choose(ctx, window, &session_a);
                    });
                    wait().await;
                    app.update(|ctx| {
                        let tab = ctx.element_position_by_id_at_last_frame(window, "tab_1").unwrap().center();
                        right(ctx, window, tab.x(), tab.y(), false);
                    });
                    wait().await;
                    app.update(|ctx| choose(ctx, window, "tab_menu_Close Tab"));
                    wait().await;
                    app.update(|ctx| {
                        let cancel = ctx.element_position_by_id_at_last_frame(window, "close_cancel").unwrap();
                        let confirm = ctx.element_position_by_id_at_last_frame(window, "close_anyway").unwrap();
                        assert_eq!(cancel.center().y(), confirm.center().y());
                        assert!(cancel.origin_x() + cancel.width() < confirm.origin_x());
                        choose(ctx, window, "close_cancel");
                    });
                    wait().await;
                    app.update(|ctx| {
                        assert!(ctx.element_position_by_id_at_last_frame(window, "popup").is_none());
                        let tab = ctx.element_position_by_id_at_last_frame(window, "tab_1").unwrap().center();
                        right(ctx, window, tab.x(), tab.y(), false);
                    });
                    wait().await;
                    app.update(|ctx| assert!(ctx.element_position_by_id_at_last_frame(window, "tab_menu_Close Tab").is_some()));
                    tmux_text(&["kill-window", "-t", "@1"]);
                    wait().await;
                    app.update(|ctx| {
                        assert!(ctx.element_position_by_id_at_last_frame(window, "popup").is_none());
                        choose(ctx, window, "local_tab_1");
                    });
                    wait().await;
                    app.update(|ctx| {
                        assert_eq!(ctx.window_ids().count(), 1);
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_1").is_some());
                        fterm::save_workspace(ctx).unwrap();
                        assert!(catalog()["windows"].as_array().unwrap().is_empty(), "inactive tmux session was saved as active");
                        choose(ctx, window, &session_a);
                    });
                    println!("Workspace tree: local terminal, native tmux tabs and splits, and two named sessions in one window passed");
                    wait().await;
                    tmux_text(&["rename-session", "-t", "=fterm", "restored project"]);
                    tmux_text(&["rename-window", "-t", "@0", "支付 :: API"]);
                    tmux_text(&["split-window", "-d", "-h", "-t", "%0"]);
                    wait().await;
                    app.update(|ctx| {
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_6").is_some());
                        fterm::save_workspace(ctx).unwrap();
                        ctx.windows().close_window(window, TerminationMode::ForceTerminate);
                    });
                    wait().await;
                    assert!(tmux_text(&["list-clients"]).is_empty());
                    tmux_text(&["send-keys", "-t", "%0", "-l", "printf 'FT-HISTORY-%s\\n' marker; seq 1 200"]);
                    tmux_text(&["send-keys", "-t", "%0", "Enter"]);
                    wait().await;
                    assert!(!tmux_text(&["capture-pane", "-p", "-t", "%0"]).contains("FT-HISTORY-marker"));
                    assert!(tmux_text(&["capture-pane", "-p", "-S", "-500", "-t", "%0"]).contains("FT-HISTORY-marker"));
                    let restored = app.update(|ctx| {
                        assert_eq!(ctx.window_ids().count(), 0);
                        fterm::reopen(ctx, false);
                        ctx.window_ids().next().unwrap()
                    });
                    wait().await;
                    app.update(|ctx| {
                        assert_eq!(ctx.window_ids().count(), 1);
                        assert!(ctx.element_position_by_id_at_last_frame(restored, "pane_0").is_some());
                        assert!(ctx.element_position_by_id_at_last_frame(restored, "pane_6").is_some());
                        assert!(ctx.element_position_by_id_at_last_frame(restored, "tab_0").unwrap().origin_x() >= 20.,
                            "tmux group was not restored from the window name");
                        for event in [key("cmd-f"), Event::TypedCharacters { chars: "FT-HISTORY-marker".into() }, key("cmd-c")] {
                            ctx.simulate_window_event(event, restored, ctx.presenter(restored).unwrap());
                        }
                        assert_eq!(ctx.clipboard().read().plain_text, "FT-HISTORY-marker");
                        ctx.windows().close_window(restored, TerminationMode::ForceTerminate);
                    });
                    assert_eq!(tmux_text(&["display-message", "-p", "-t", "%0", "#{pane_pid}"]), pid);
                    tmux_text(&["new-session", "-d", "-s", "restored project backup"]);
                    tmux_text(&["kill-session", "-t", "=restored project"]);
                    wait().await;
                    let fallback = app.update(|ctx| {
                        fterm::reopen(ctx, false);
                        ctx.window_ids().next().unwrap()
                    });
                    wait().await;
                    app.update(|ctx| {
                        assert_eq!(ctx.window_ids().count(), 1);
                        assert!(ctx.element_position_by_id_at_last_frame(fallback, "pane_1").is_none());
                        assert!(ctx.element_position_by_id_at_last_frame(fallback, "pane_7").is_none());
                        let bounds = |name| ctx.element_position_by_id_at_last_frame(fallback, name).unwrap();
                        let icon = bounds("error_icon");
                        let message = bounds("error_message");
                        assert!((icon.origin_x() - message.origin_x()).abs() < 1., "{icon:?} above {message:?}");
                        assert!(icon.max_y() < message.origin_y());
                        let copy = bounds("error_copy");
                        assert!(message.max_y() < copy.origin_y());
                        let cancel = bounds("cancel_retry");
                        let retry = bounds("retry_terminal");
                        assert!(copy.max_x() < cancel.origin_x() && cancel.max_x() < retry.origin_x());
                        assert!((copy.center().y() - retry.center().y()).abs() < 1.);
                        assert!(ctx.element_position_by_id_at_last_frame(fallback, "error_ok").is_none());
                        choose(ctx, fallback, "cancel_retry");
                    });
                    wait().await;
                    app.update(|ctx| {
                        ctx.simulate_window_event(key("cmd-t"), fallback, ctx.presenter(fallback).unwrap());
                    });
                    wait().await;
                    assert_eq!(tmux_text(&["list-sessions", "-F", "#{session_name}"]).trim(), "restored project backup");
                    println!("Window restore: exact tmux session reattached with the same PID and layout; missing session returned to local");
                }
                let window = app.update(|ctx| ctx.window_ids().next().unwrap());
                app.update(|ctx| choose(ctx, window, "new_workspace"));
                wait().await;
                app.update(|ctx| {
                    assert!(ctx.element_position_by_id_at_last_frame(window, "new_tab_with_name").is_none());
                    for event in [Event::TypedCharacters { chars: "项目 A".into() }, key("enter")] {
                        ctx.simulate_window_event(event, window, ctx.presenter(window).unwrap());
                    }
                });
                wait().await;
                let second = catalog()["workspaces"][1]["id"].as_u64().unwrap();
                let socket = format!("fterm-ws-{second:016x}");
                let second_add = format!("add_{socket}");
                app.update(|ctx| {
                    assert!(ctx.element_position_by_id_at_last_frame(window, "pane_1").is_none());
                    ctx.simulate_window_event(key("cmd-t"), window, ctx.presenter(window).unwrap());
                });
                wait().await;
                app.update(|ctx| {
                    assert!(ctx.element_position_by_id_at_last_frame(window, "pane_2").is_some());
                    let a = ctx.element_position_by_id_at_last_frame(window, &first_row).unwrap();
                    let b = ctx.element_position_by_id_at_last_frame(window, format!("workspace_{socket}")).unwrap();
                    assert_eq!(a.origin_x(), b.origin_x());
                    assert!(a.origin_y() < b.origin_y());
                    choose(ctx, window, &second_add);
                });
                wait().await;
                app.update(|ctx| {
                    let create = ctx.element_position_by_id_at_last_frame(window, "new_workspace").unwrap();
                    let folder = ctx.element_position_by_id_at_last_frame(window, &first_row).unwrap();
                    assert!(create.origin_y() < folder.origin_y());
                    assert!(ctx.element_position_by_id_at_last_frame(window, "new_terminal").is_some());
                    ctx.simulate_window_event(key("escape"), window, ctx.presenter(window).unwrap());
                });
                wait().await;
                app.update(|ctx| choose(ctx, window, "local_tab_1"));
                wait().await;
                app.update(|ctx| {
                    assert!(ctx.element_position_by_id_at_last_frame(window, "pane_1").is_some());
                    assert!(ctx.element_position_by_id_at_last_frame(window, "tab_2").is_none());
                    choose(ctx, window, "local_tab_2");
                });
                wait().await;
                app.update(|ctx| {
                    assert!(ctx.element_position_by_id_at_last_frame(window, "pane_2").is_some());
                    fterm::save_workspace(ctx).unwrap();
                });
                let saved = catalog();
                assert_eq!(saved["workspaces"][1]["name"], "项目 A");
                assert_eq!(saved["windows"].as_array().unwrap().len(), 0);
                println!("Flat workspaces: creation, isolated terminals, switching and persistence passed");
                if std::env::var_os("FTERM_TEST_TMUX_DIR").is_some() {
                    for item in [second_add.as_str(), "advanced_terminal", "new_tmux"] {
                        app.update(|ctx| choose(ctx, window, item));
                        wait().await;
                    }
                    app.update(|ctx| {
                        for event in [Event::TypedCharacters { chars: "child".into() }, key("enter")] {
                            ctx.simulate_window_event(event, window, ctx.presenter(window).unwrap());
                        }
                    });
                    wait().await;
                    app.update(|ctx| {
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_0").is_some());
                        fterm::save_workspace(ctx).unwrap();
                    });
                    assert_eq!(catalog()["windows"][0]["workspace"], second);
                    app.update(|ctx| choose(ctx, window, "local_tab_1"));
                    wait().await;
                    assert!(std::process::Command::new("tmux")
                        .args(["-L", &socket, "kill-session", "-t", "=child"]).status().unwrap().success());
                    wait().await;
                    app.update(|ctx| {
                        assert!(ctx.element_position_by_id_at_last_frame(window, "pane_1").is_some());
                        assert!(ctx.element_position_by_id_at_last_frame(window, format!("{socket}_session_0")).is_none());
                        choose(ctx, window, "local_tab_2");
                    });
                    wait().await;
                    app.update(|ctx| assert!(ctx.element_position_by_id_at_last_frame(window, "pane_2").is_some()));
                    println!("The second workspace has its own tmux socket and background exit is isolated");
                    for item in ["preferences", "nav_shell", "bash", "session_persistence_auto", "settings_done", second_add.as_str(), "new_tab_with_name"] {
                        app.update(|ctx| choose(ctx, window, item));
                        wait().await;
                    }
                    app.update(|ctx| {
                        for event in [Event::TypedCharacters { chars: "Managed".into() }, key("enter")] {
                            ctx.simulate_window_event(event, window, ctx.presenter(window).unwrap());
                        }
                    });
                    wait().await;
                    let windows = |format: &str| {
                        let output = std::process::Command::new("tmux")
                            .args(["-L", &socket, "list-windows", "-F", format]).output().unwrap();
                        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
                        String::from_utf8(output.stdout).unwrap()
                    };
                    assert_eq!(windows("#{window_name} #{pane_current_command}").trim(), "Managed bash");
                    let previous_directory = windows("#{pane_current_path}");
                    let new_directory = working_directory.join("Updated workspace");
                    std::fs::create_dir(&new_directory).unwrap();
                    app.update(|ctx| {
                        assert!(ctx.element_position_by_id_at_last_frame(window, "tab_0").is_some());
                        assert!(ctx.element_position_by_id_at_last_frame(window, format!("{socket}_session_0")).is_none());
                        tab_menu(ctx, window, &format!("workspace_{socket}"));
                    });
                    let visible = |ctx: &mut warpui::AppContext, item| {
                        ctx.element_position_by_id_at_last_frame(window, item).is_some()
                    };
                    wait_until("managed workspace menu", || app.update(|ctx| visible(ctx, "edit_workspace"))).await;
                    app.update(|ctx| choose(ctx, window, "edit_workspace"));
                    wait_until("workspace directory editor", || app.update(|ctx| visible(ctx, "workspace_edit_submit"))).await;
                    app.update(|ctx| {
                        for event in [
                            key("tab"), key("cmd-a"),
                            Event::TypedCharacters { chars: new_directory.to_str().unwrap().into() },
                            key("enter"),
                        ] {
                            assert!(ctx.simulate_window_event(event, window, ctx.presenter(window).unwrap()));
                        }
                    });
                    wait_until("saved workspace edit", || app.update(|ctx| !visible(ctx, "popup"))).await;
                    assert_eq!(catalog()["workspaces"][1]["working_directory"], serde_json::json!(new_directory));
                    assert_eq!(windows("#{pane_current_path}"), previous_directory);
                    app.update(|ctx| choose(ctx, window, &second_add));
                    wait().await;
                    app.update(|ctx| choose(ctx, window, "new_terminal"));
                    wait_until("new managed terminal", || app.update(|ctx| visible(ctx, "tab_1"))).await;
                    let expected = format!("{previous_directory}{}\n", new_directory.display());
                    assert_eq!(windows("#{pane_current_path}"), expected);
                    app.update(|ctx| choose(ctx, window, "tab_0"));
                    wait_until("original managed terminal", || app.update(|ctx| visible(ctx, "pane_0"))).await;
                    app.update(|ctx| {
                        assert!(ctx.simulate_window_event(key("cmd-t"), window, ctx.presenter(window).unwrap()));
                    });
                    wait_until("managed keyboard tab", || app.update(|ctx| visible(ctx, "tab_2"))).await;
                    assert_eq!(windows("#{pane_current_path}"), format!("{expected}{}\n", new_directory.display()));
                    let identity = "#{window_id} #{pane_pid} #{pane_current_command}";
                    let tabs = windows(identity);
                    assert_eq!(tabs.lines().count(), 3);
                    assert!(tabs.lines().all(|line| line.ends_with(" bash")));
                    app.update(|ctx| {
                        fterm::save_workspace(ctx).unwrap();
                        ctx.windows().close_window(window, TerminationMode::ForceTerminate);
                    });
                    wait().await;
                    app.update(|ctx| fterm::reopen(ctx, false));
                    wait().await;
                    assert_eq!(windows(identity), tabs);
                    app.update(|ctx| {
                        let restored = ctx.window_ids().next().unwrap();
                        assert!(ctx.element_position_by_id_at_last_frame(restored, "tab_1").is_some());
                        ctx.windows().close_window(restored, TerminationMode::ForceTerminate);
                    });
                    let stop_server = || {
                        assert!(std::process::Command::new("tmux")
                            .args(["-L", &socket, "kill-server"]).status().unwrap().success());
                    };
                    stop_server();
                    wait().await;
                    let recovery = app.update(|ctx| {
                        assert_eq!(ctx.window_ids().count(), 0);
                        fterm::reopen(ctx, false);
                        ctx.window_ids().next().unwrap()
                    });
                    wait_until("local recovery after tmux server loss", || app.update(|ctx| {
                        ctx.element_position_by_id_at_last_frame(recovery, "empty_workspace_action").is_some()
                    })).await;
                    app.update(|ctx| {
                        assert!(ctx.element_position_by_id_at_last_frame(recovery, "error_copy").is_none());
                        let detail = ctx.element_position_by_id_at_last_frame(recovery, "empty_workspace_detail").unwrap().center();
                        right(ctx, recovery, detail.x(), detail.y(), true);
                        assert_eq!(ctx.clipboard().read().plain_text, "The previous tmux session is no longer running.");
                        fterm::save_workspace(ctx).unwrap();
                        choose(ctx, recovery, "empty_workspace_action");
                    });
                    assert!(catalog()["windows"].as_array().unwrap().is_empty());
                    wait_until("new terminal in the recovered workspace", || app.update(|ctx| {
                        ctx.element_position_by_id_at_last_frame(recovery, "pane_0").is_some()
                    })).await;
                    assert_eq!(windows("#{pane_current_path}"), format!("{}\n", new_directory.display()));
                    stop_server();
                    wait().await;
                    println!("Automatic persistence: edited directory, Bash, live restore, and empty recovery after tmux server loss passed");
                }
                let index = menu.indexOfItemWithTitle(&NSString::from_str("About fterm"));
                let visible_before = native_app.windows().iter()
                    .filter(|window| window.isVisible()).count();
                menu.performActionForItemAtIndex(index);
                wait().await;
                let visible_after = native_app.windows().iter()
                    .filter(|window| window.isVisible()).count();
                assert_eq!(visible_after, visible_before + 1, "native About panel did not appear");
            }
            settings_dir.close().unwrap();
            println!("Settings: live cross-window theme, login Bash tab, non-login Zsh split, validation and reset passed");
            app.update(|ctx|{
                assert!(warpui::telemetry::flush_events().is_empty());
                println!("WarpUI: two windows, input, selection, Metal frame, group, collapse, close, hide, reveal and drag passed");
                ctx.terminate_app(TerminationMode::ForceTerminate,Some(Ok(())));
            });
        }).detach();
    })
}
