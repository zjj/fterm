use alacritty_terminal::tty;
use pathfinder_geometry::vector::vec2f;
use std::time::Duration;
use warpui::{
    Event, WindowId,
    r#async::Timer,
    keymap::Keystroke,
    platform::{CapturedFrame, TerminationMode},
    windowing::System,
};

fn key(binding: &str, base: Option<&str>) -> Event {
    Event::KeyDown {
        keystroke: Keystroke::parse(binding).unwrap(),
        chars: String::new(),
        is_composing: false,
        details: warpui::event::KeyEventDetails {
            key_without_modifiers: base.map(str::to_owned),
            ..Default::default()
        },
    }
}

fn click(ctx: &mut warpui::AppContext, id: WindowId, name: &str) {
    let position = ctx
        .element_position_by_id_at_last_frame(id, name)
        .unwrap()
        .center();
    for event in [
        Event::LeftMouseDown {
            position,
            modifiers: Default::default(),
            click_count: 1,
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

fn visible(ctx: &warpui::AppContext, id: WindowId, name: &str) -> bool {
    ctx.element_position_by_id_at_last_frame(id, name).is_some()
}

fn right_click(ctx: &mut warpui::AppContext, id: WindowId, name: &str, gutter: bool) {
    let bounds = ctx.element_position_by_id_at_last_frame(id, name).unwrap();
    let position = if gutter {
        vec2f(bounds.origin().x() + 2., bounds.center().y())
    } else {
        bounds.center()
    };
    assert!(ctx.simulate_window_event(
        Event::RightMouseDown {
            position,
            shift: false,
            cmd: false,
            click_count: 1,
        },
        id,
        ctx.presenter(id).unwrap(),
    ));
}

#[track_caller]
fn wait_for(mut assertion: impl FnMut() -> bool) -> impl Future<Output = ()> {
    let caller = std::panic::Location::caller();
    async move {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !assertion() {
            assert!(
                std::time::Instant::now() < deadline,
                "Wayland GUI test timed out at {caller}"
            );
            Timer::after(Duration::from_millis(50)).await;
        }
    }
}

fn assert_glyphs_match(frame: &CapturedFrame, scale: f32) {
    let width = frame.width as usize;
    let pixels = frame.data.chunks_exact(4);
    let is_marker = |pixel: &[u8]| pixel[0] > 210 && pixel[1] < 45 && pixel[2] > 150;
    let (mut left, mut top, mut right, mut bottom) = (width, usize::MAX, 0, 0);
    for (index, _) in pixels.enumerate().filter(|(_, pixel)| is_marker(pixel)) {
        let (x, y) = (index % width, index / width);
        left = left.min(x);
        top = top.min(y);
        right = right.max(x);
        bottom = bottom.max(y);
    }
    let pixel = |x, y| frame.data[(y * width + x) * 4];
    let mid = frame.height as usize / 2;
    let background = pixel(width - 1, mid);
    assert!(
        (width - (6. * scale).ceil() as usize..width - 1)
            .any(|x| pixel(x, mid).abs_diff(background) > 10),
        "missing terminal frame in the right gutter"
    );
    // The marker is eight cells wide and four rows high. Sample the H away from cell edges.
    let cell_width = (right + 1 - left) / 8;
    let height = bottom + 1 - top;
    // The vertical strokes in the fourth column must meet even with extra line spacing.
    for y in top..=bottom {
        assert!(
            (left + 3 * cell_width..left + 4 * cell_width).any(|x| pixel(x, y) < 180),
            "gap in box drawing at pixel row {y}"
        );
    }
    for x in left + 4 * cell_width + 1..left + 7 * cell_width - 1 {
        assert!(
            (top..top + height / 4).any(|y| pixel(x, y) < 180),
            "gap in box drawing at pixel column {x}"
        );
    }
    let glyphs: Vec<Vec<u8>> = (0..4)
        .map(|line| {
            let start = top + line * height / 4;
            let end = top + (line + 1) * height / 4;
            let rows: Vec<Vec<u8>> = (start + 1..end - 1)
                .map(|y| {
                    let background = pixel(right - cell_width / 2, y);
                    (left + cell_width + 1..left + 2 * cell_width - 1)
                        .map(|x| background.saturating_sub(pixel(x, y)))
                        .collect()
                })
                .collect();
            let has_ink = |row: &Vec<u8>| row.iter().any(|&value| value > 8);
            let first = rows.iter().position(has_ink).expect("missing glyph");
            let last = rows.iter().rposition(has_ink).unwrap();
            rows[first..=last].iter().flatten().copied().collect()
        })
        .collect();
    for glyph in &glyphs[1..] {
        let difference = glyph
            .iter()
            .zip(&glyphs[0])
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or_default();
        assert!(
            glyph.len() == glyphs[0].len() && difference <= 2,
            "identical glyphs vary with their device-pixel position: {} vs {} samples, max difference {difference}",
            glyph.len(),
            glyphs[0].len()
        );
    }
}

struct TestServer(String);

impl TestServer {
    fn run(&self, args: &[&str]) {
        let output = std::process::Command::new("tmux")
            .args(["-L", &self.0, "-f", "/dev/null"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = std::process::Command::new("tmux")
            .args(["-L", &self.0, "kill-server"])
            .output();
    }
}

pub fn run() -> anyhow::Result<()> {
    tty::setup_env();
    fterm::app_builder().run(|ctx| {
        assert!(matches!(
            ctx.windows().windowing_system(),
            Some(System::Wayland)
        ));
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings.json");
        std::fs::write(
            &settings,
            br#"{"font_size":24,"line_spacing":6,"character_spacing":2}"#,
        )
        .unwrap();
        fterm::install_settings(ctx, settings);
        // Use a solid terminal color unavailable in the normal UI to prove EGL actually drew.
        let shell = tty::Shell::new(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                "until [ \"$(stty size | cut -d' ' -f2)\" -ge 8 ]; do sleep 0.05; done; \
                 printf '\\033[38;2;0;0;0;48;2;250;0;199m H │─── %s\\033[0m\\r\\n' '' '' '' ''; \
                 IFS= read -r line && printf '%s' \"$line\" > \"$1\"; read next"
                    .into(),
                "fterm-gui".into(),
                dir.path().join("input").to_str().unwrap().into(),
            ],
        );
        fterm::open(ctx, Some(shell), false);
        let window_id = ctx.window_ids().next().unwrap();
        let weak = ctx.weak_app();
        ctx.foreground_executor()
            .spawn(async move {
                let mut app = weak.upgrade().unwrap();
                let (tx, rx) = async_channel::bounded::<CapturedFrame>(1);
                let capture = |ctx: &warpui::AppContext, id: WindowId| {
                    let tx = tx.clone();
                    ctx.windows()
                        .platform_window(id)
                        .unwrap()
                        .as_ctx()
                        .request_frame_capture(Box::new(move |frame| {
                            let _ = tx.try_send(frame);
                        }));
                };
                let mut pending = false;
                wait_for(|| {
                    if pending {
                        let Ok(mut frame) = rx.try_recv() else {
                            return false;
                        };
                        pending = false;
                        frame.ensure_rgba();
                        if frame
                            .data
                            .chunks_exact(4)
                            .any(|p| p[0] > 210 && p[1] < 45 && p[2] > 150)
                        {
                            let scale = app.update(|ctx| {
                                let scale = ctx.windows().platform_window(window_id).unwrap().as_ctx().backing_scale_factor();
                                let bounds = |key| ctx.element_position_by_id_at_last_frame(window_id, key).unwrap();
                                let gear = bounds("preferences");
                                let clock = bounds("local_clock");
                                assert!(gear.origin().x() < 20. && frame.height as f32 / scale - gear.center().y() < 20.);
                                assert!((gear.center().y() - clock.center().y()).abs() <= 1.);
                                let left = gear.origin().x() + gear.width();
                                assert!(clock.origin().x() - left >= 18.);
                                assert!(clock.width() > 90. && clock.origin().x() + clock.width() < 248.);
                                let y = (gear.center().y() * scale) as usize;
                                let red = |x: usize| frame.data[(y * frame.width as usize + x) * 4];
                                let start = ((left + 2.) * scale) as usize;
                                let end = ((clock.origin().x() - 2.) * scale) as usize;
                                assert!((start..end).all(|x| red(x).abs_diff(red(start)) <= 2), "unexpected clock divider");
                                scale
                            });
                            assert_glyphs_match(&frame, scale);
                            return true;
                        }
                    }
                    app.update(|ctx| {
                        if ctx
                            .element_position_by_id_at_last_frame(window_id, "tab_1")
                            .is_some()
                        {
                            capture(ctx, window_id);
                            ctx.invalidate_all_views();
                            pending = true;
                        }
                    });
                    false
                })
                .await;
                app.update(|ctx| click(ctx, window_id, "preferences"));
                wait_for(|| app.update(|ctx| visible(ctx, window_id, "settings_done"))).await;
                app.update(|ctx| click(ctx, window_id, "nav_about"));
                wait_for(|| {
                    app.update(|ctx| {
                        visible(ctx, window_id, "about_github")
                            && visible(ctx, window_id, "about_issue")
                    })
                })
                .await;
                app.update(|ctx| click(ctx, window_id, "nav_shortcuts"));
                wait_for(|| app.update(|ctx| visible(ctx, window_id, "hint_shortcut"))).await;
                app.update(|ctx| click(ctx, window_id, "hint_shortcut"));
                app.update(|ctx| {
                    assert!(ctx.simulate_window_event(
                        key("ctrl-shift-K", Some("k")), window_id, ctx.presenter(window_id).unwrap(),
                    ));
                });
                wait_for(|| {
                    let prefs: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.path().join("settings.json")).unwrap()).unwrap();
                    prefs["hint_shortcut"]["key"] == "k"
                }).await;
                app.update(|ctx| click(ctx, window_id, "settings_done"));
                wait_for(|| app.update(|ctx| !visible(ctx, window_id, "popup"))).await;
                for shown in [false, true] {
                    app.update(|ctx| {
                        ctx.simulate_window_event(key("ctrl-shift-B", Some("b")), window_id, ctx.presenter(window_id).unwrap());
                    });
                    wait_for(|| app.update(|ctx| visible(ctx, window_id, "local_clock") == shown && visible(ctx, window_id, "preferences") == shown)).await;
                }
                app.update(|ctx| {
                    assert!(ctx.simulate_window_event(
                        key("ctrl-shift-T", Some("t")),
                        window_id,
                        ctx.presenter(window_id).unwrap(),
                    ));
                });
                wait_for(|| app.update(|ctx| visible(ctx, window_id, "tab_2"))).await;
                let capture_hints = |ctx: &mut warpui::AppContext| {
                    capture(ctx, window_id);
                    ctx.invalidate_all_views();
                };
                app.update(|ctx| {
                    assert!(ctx.simulate_window_event(
                        key("ctrl-shift-K", Some("k")),
                        window_id,
                        ctx.presenter(window_id).unwrap(),
                    ));
                    capture_hints(ctx);
                });
                let has_badges = |mut frame: CapturedFrame| {
                    frame.ensure_rgba();
                    frame.data.chunks_exact(4).any(|p| {
                        p[0] > 245 && (205..=225).contains(&p[1]) && (95..=115).contains(&p[2])
                    })
                };
                wait_for(|| rx.try_recv().is_ok_and(has_badges)).await;
                app.update(|ctx| {
                    for event in [
                        Event::TypedCharacters { chars: "discarded".into() },
                        key("b", Some("b")),
                    ] {
                        assert!(ctx.simulate_window_event(event, window_id, ctx.presenter(window_id).unwrap()));
                    }
                    capture_hints(ctx);
                });
                wait_for(|| rx.try_recv().is_ok_and(|frame| !has_badges(frame))).await;
                app.update(|ctx| click(ctx, window_id, "preferences"));
                wait_for(|| app.update(|ctx| visible(ctx, window_id, "default_hint_shortcut"))).await;
                app.update(|ctx| click(ctx, window_id, "default_hint_shortcut"));
                app.update(|ctx| click(ctx, window_id, "settings_done"));
                wait_for(|| app.update(|ctx| !visible(ctx, window_id, "popup"))).await;
                app.update(|ctx| {
                    for event in [
                        Event::TypedCharacters {
                            chars: "wayland-input".into(),
                        },
                        key("enter", None),
                    ] {
                        assert!(ctx.simulate_window_event(
                            event,
                            window_id,
                            ctx.presenter(window_id).unwrap()
                        ));
                    }
                });
                let input = dir.path().join("input");
                wait_for(|| {
                    input.exists()
                        && app.update(|ctx| {
                            ctx.element_position_by_id_at_last_frame(window_id, "tab_2")
                                .is_some()
                        })
                })
                .await;
                assert_eq!(std::fs::read_to_string(input).unwrap(), "wayland-input");
                app.update(|ctx| click(ctx, window_id, "tab_2"));
                app.update(|ctx| right_click(ctx, window_id, "tab_2", false));
                let move_up = "tab_menu_Move Terminal Up";
                wait_for(|| app.update(|ctx| visible(ctx, window_id, move_up))).await;
                app.update(|ctx| click(ctx, window_id, move_up));
                wait_for(|| app.update(|ctx| {
                    let y = |name| ctx.element_position_by_id_at_last_frame(window_id, name)
                        .unwrap().origin().y();
                    y("tab_2") < y("tab_1")
                })).await;
                let catalog = dir.path().join("workspace.json");
                std::fs::write(&catalog, "{").unwrap();
                let broken = app.update(|ctx| {
                    fterm::open(ctx, None, false);
                    ctx.window_ids().find(|&id| id != window_id).unwrap()
                });
                wait_for(|| app.update(|ctx| visible(ctx, broken, "error_copy"))).await;
                app.update(|ctx| {
                    let dialog = ctx.element_position_by_id_at_last_frame(broken, "popup").unwrap();
                    let text = ctx.element_position_by_id_at_last_frame(broken, "error_message").unwrap();
                    let start = text.origin() + vec2f(1., 8.);
                    let end = start + vec2f(48., 0.);
                    let padding = dialog.origin() + vec2f(10., 10.);
                    let down = |position| Event::LeftMouseDown {
                        position, modifiers: Default::default(), click_count: 1, is_first_mouse: false,
                    };
                    let up = |position| Event::LeftMouseUp { position, modifiers: Default::default() };
                    for event in [down(padding), up(padding), Event::MouseMoved {
                        position: start, cmd: false, shift: false, is_synthetic: false,
                    }] {
                        ctx.simulate_window_event(event, broken, ctx.presenter(broken).unwrap());
                    }
                    for event in [
                        down(start), Event::LeftMouseDragged { position: end, modifiers: Default::default() },
                        up(end), key("ctrl-shift-C", Some("c")),
                    ] {
                        ctx.simulate_window_event(event, broken, ctx.presenter(broken).unwrap());
                    }
                    let selected = ctx.clipboard().read().plain_text;
                    assert!(selected.starts_with("Can") && "Cannot load".starts_with(&selected), "{selected:?}");
                });
                app.update(|ctx| click(ctx, broken, "error_copy"));
                let message = app.update(|ctx| ctx.clipboard().read().plain_text);
                assert!(message.starts_with("Cannot load workspaces: "), "{message:?}");
                app.update(|ctx| {
                    assert!(visible(ctx, broken, "error_ok"));
                    ctx.simulate_window_event(key("escape", None), broken, ctx.presenter(broken).unwrap());
                });
                wait_for(|| app.update(|ctx| !visible(ctx, broken, "popup"))).await;
                app.update(|ctx| {
                    let position = ctx.element_position_by_id_at_last_frame(broken, "local_clock").unwrap().center();
                    assert!(ctx.simulate_window_event(
                        Event::RightMouseDown { position, shift: true, cmd: false, click_count: 1 },
                        broken, ctx.presenter(broken).unwrap(),
                    ));
                    let copied = ctx.clipboard().read().plain_text;
                    assert!(chrono::NaiveDateTime::parse_from_str(&copied, "%Y-%m-%d %H:%M").is_ok(), "{copied:?}");
                    ctx.windows().close_window(broken, TerminationMode::ForceTerminate);
                });
                wait_for(|| app.update(|ctx| !ctx.window_ids().any(|id| id == broken))).await;
                let mut snapshot = serde_json::json!({
                    "version": 4,
                    "windows": [],
                    "workspaces": [
                        {"id": 42, "name": "Server", "ssh": {
                            "host": "unavailable.invalid", "user": "", "port": null
                        }},
                        {"id": 43, "name": "Busy"},
                        {"id": 44, "name": "Empty"}
                    ]
                });
                std::fs::write(&catalog, snapshot.to_string()).unwrap();
                let remote = app.update(|ctx| {
                    fterm::open(ctx, None, false);
                    ctx.window_ids().find(|&id| id != window_id).unwrap()
                });
                let region = "workspace_region_fterm-ws-000000000000002a";
                wait_for(|| app.update(|ctx| visible(ctx, remote, region))).await;
                app.update(|ctx| {
                    assert!(!visible(ctx, remote, "pane_1"));
                    assert!(ctx.simulate_window_event(
                        key("ctrl-shift-J", Some("j")), remote, ctx.presenter(remote).unwrap(),
                    ));
                    capture(ctx, remote);
                    ctx.invalidate_all_views();
                });
                wait_for(|| rx.try_recv().is_ok_and(has_badges)).await;
                app.update(|ctx| {
                    assert!(ctx.simulate_window_event(
                        key("a", Some("a")), remote, ctx.presenter(remote).unwrap(),
                    ));
                });
                wait_for(|| app.update(|ctx| visible(ctx, remote, "error_ok"))).await;
                app.update(|ctx| {
                    ctx.simulate_window_event(key("ctrl-shift-C", Some("c")), remote, ctx.presenter(remote).unwrap());
                    let copied = ctx.clipboard().read().plain_text;
                    assert!(copied.starts_with("Server\nSSH disconnected:"), "{copied:?}");
                    click(ctx, remote, "error_ok");
                });
                wait_for(|| app.update(|ctx| !visible(ctx, remote, "popup"))).await;
                app.update(|ctx| right_click(ctx, remote, region, true));
                wait_for(|| app.update(|ctx| visible(ctx, remote, "rename_workspace"))).await;
                app.update(|ctx| assert!(!visible(ctx, remote, "new_terminal") && !visible(ctx, remote, "new_tmux")));
                app.update(|ctx| click(ctx, remote, "rename_workspace"));
                wait_for(|| app.update(|ctx| visible(ctx, remote, "workspace_rename_submit"))).await;
                let input_start = app.update(|ctx| {
                    let bounds = |name| ctx.element_position_by_id_at_last_frame(remote, name).unwrap();
                    let dialog = bounds("popup");
                    let cursor = bounds("active_name_input");
                    assert!(cursor.center().x() < dialog.origin().x() + dialog.width() / 4.);
                    let cancel = bounds("named_tab_cancel");
                    let submit = bounds("workspace_rename_submit");
                    assert_eq!(cancel.center().y(), submit.center().y());
                    assert!(cancel.origin().x() + cancel.width() < submit.origin().x());
                    for event in [
                        Event::TypedCharacters {
                            chars: "项目 Z".into(),
                        },
                        key("shift-left", None),
                        key("ctrl-c", Some("c")),
                    ] {
                        assert!(ctx.simulate_window_event(
                            event,
                            remote,
                            ctx.presenter(remote).unwrap(),
                        ));
                    }
                    assert_eq!(ctx.clipboard().read().plain_text, "Z");
                    assert!(ctx.simulate_window_event(
                        Event::TypedCharacters { chars: "A".into() },
                        remote, ctx.presenter(remote).unwrap(),
                    ));
                    cursor.center()
                });
                wait_for(|| app.update(|ctx| {
                    ctx.element_position_by_id_at_last_frame(remote, "active_name_input")
                        .is_some_and(|caret| caret.center().x() > input_start.x() + 10.)
                })).await;
                let end = app.update(|ctx| {
                    let end = ctx.element_position_by_id_at_last_frame(remote, "active_name_input").unwrap().center();
                    for event in [key("home", None), key("right", None)] {
                        assert!(ctx.simulate_window_event(event, remote, ctx.presenter(remote).unwrap()));
                    }
                    end
                });
                wait_for(|| app.update(|ctx| {
                    ctx.element_position_by_id_at_last_frame(remote, "active_name_input")
                        .is_some_and(|caret| {
                            let x = caret.center().x();
                            x > input_start.x() && x < end.x()
                        })
                })).await;
                app.update(|ctx| {
                    let first = ctx.element_position_by_id_at_last_frame(remote, "active_name_input").unwrap().center();
                    for event in [
                        Event::LeftMouseDown {
                            position: end, modifiers: Default::default(), click_count: 1, is_first_mouse: false,
                        },
                        Event::LeftMouseDragged { position: first, modifiers: Default::default() },
                        Event::LeftMouseUp { position: first, modifiers: Default::default() },
                        key("ctrl-shift-C", Some("c")),
                        key("enter", None),
                    ] {
                        assert!(ctx.simulate_window_event(event, remote, ctx.presenter(remote).unwrap()));
                    }
                });
                assert_eq!(app.update(|ctx| ctx.clipboard().read().plain_text), "目 A");
                snapshot["workspaces"][0]["name"] = serde_json::json!("项目 A");
                let saved: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(&catalog).unwrap()).unwrap();
                assert_eq!(saved, snapshot);
                wait_for(|| app.update(|ctx| !visible(ctx, remote, "popup"))).await;
                app.update(|ctx| click(ctx, remote, "new_workspace"));
                wait_for(|| app.update(|ctx| visible(ctx, remote, "named_tab_create"))).await;
                app.update(|ctx| {
                    for event in [
                        Event::TypedCharacters { chars: "Draft workspace".into() },
                        key("ctrl-a", Some("a")),
                        Event::TypedCharacters { chars: "New workspace".into() },
                        key("ctrl-c", Some("c")),
                        key("escape", None),
                    ] {
                        assert!(ctx.simulate_window_event(event, remote, ctx.presenter(remote).unwrap()));
                    }
                    assert_eq!(ctx.clipboard().read().plain_text, "New workspace");
                });
                wait_for(|| app.update(|ctx| !visible(ctx, remote, "popup"))).await;
                if std::process::Command::new("tmux")
                    .arg("-V")
                    .output()
                    .is_ok_and(|output| output.status.success())
                {
                    let peer = app.update(|ctx| {
                        fterm::open(ctx, None, false);
                        ctx.window_ids().find(|&id| id != window_id && id != remote).unwrap()
                    });
                    let busy = "add_fterm-ws-000000000000002b";
                    wait_for(|| app.update(|ctx| visible(ctx, peer, busy))).await;
                    app.update(|ctx| click(ctx, peer, busy));
                    wait_for(|| app.update(|ctx| visible(ctx, peer, "new_terminal"))).await;
                    app.update(|ctx| assert!(!visible(ctx, peer, "rename_workspace")));
                    app.update(|ctx| click(ctx, peer, "new_tab_with_name"));
                    wait_for(|| app.update(|ctx| visible(ctx, peer, "named_tab_create"))).await;
                    app.update(|ctx| {
                        for event in [
                            Event::TypedCharacters { chars: "bulid".into() },
                            key("home", None),
                            key("right", None),
                            key("right", None),
                            key("delete", None),
                            key("right", None),
                            Event::TypedCharacters { chars: "l".into() },
                            key("ctrl-c", Some("c")),
                            key("enter", None),
                        ] {
                            assert!(ctx.simulate_window_event(event, peer, ctx.presenter(peer).unwrap()));
                        }
                        assert_eq!(ctx.clipboard().read().plain_text, "build");
                    });
                    wait_for(|| app.update(|ctx| visible(ctx, peer, "pane_1"))).await;
                    let toggle = "toggle_fterm-ws-000000000000002b";
                    app.update(|ctx| click(ctx, peer, toggle));
                    wait_for(|| app.update(|ctx| !visible(ctx, peer, "tab_1") && visible(ctx, peer, "pane_1"))).await;
                    app.update(|ctx| click(ctx, peer, toggle));
                    wait_for(|| app.update(|ctx| visible(ctx, peer, "tab_1"))).await;
                    app.update(|ctx| {
                        ctx.simulate_window_event(key("ctrl-shift-D", Some("d")), peer, ctx.presenter(peer).unwrap());
                    });
                    let panes = "toggle_panes_fterm-ws-000000000000002b_0_1";
                    wait_for(|| app.update(|ctx| visible(ctx, peer, panes))).await;
                    app.update(|ctx| {
                        let x = |name: &str| ctx.element_position_by_id_at_last_frame(peer, name).unwrap().origin().x();
                        let indent = x(panes) - x(toggle);
                        assert!(indent > 0.);
                        assert_eq!(x("tab_1") - x("workspace_fterm-ws-000000000000002b"), indent);
                        click(ctx, peer, panes);
                    });
                    wait_for(|| app.update(|ctx| visible(ctx, peer, "pane_item_2"))).await;
                    app.update(|ctx| click(ctx, peer, panes));
                    wait_for(|| app.update(|ctx| !visible(ctx, peer, "pane_item_2") && visible(ctx, peer, "pane_2"))).await;
                    app.update(|ctx| right_click(ctx, peer, "tab_1", false));
                    wait_for(|| app.update(|ctx| visible(ctx, peer, "tab_menu_Close Tab"))).await;
                    let busy_header = "workspace_fterm-ws-000000000000002b";
                    app.update(|ctx| right_click(ctx, remote, busy_header, false));
                    wait_for(|| app.update(|ctx| visible(ctx, remote, "delete_workspace"))).await;
                    app.update(|ctx| click(ctx, remote, "delete_workspace"));
                    wait_for(|| app.update(|ctx| visible(ctx, remote, "workspace_menu_error"))).await;
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&catalog).unwrap()).unwrap(),
                        snapshot
                    );
                    app.update(|ctx| {
                        assert!(visible(ctx, peer, "pane_1"));
                        ctx.simulate_window_event(key("escape", None), remote, ctx.presenter(remote).unwrap());
                    });
                    wait_for(|| app.update(|ctx| !visible(ctx, remote, "delete_workspace"))).await;

                    let empty = "add_fterm-ws-000000000000002c";
                    app.update(|ctx| right_click(ctx, remote, "workspace_fterm-ws-000000000000002c", false));
                    wait_for(|| app.update(|ctx| visible(ctx, remote, "delete_workspace"))).await;
                    app.update(|ctx| click(ctx, remote, "delete_workspace"));
                    wait_for(|| app.update(|ctx| !visible(ctx, remote, empty) && !visible(ctx, peer, empty))).await;
                    snapshot["workspaces"].as_array_mut().unwrap().pop();
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&catalog).unwrap()).unwrap(),
                        snapshot
                    );
                    app.update(|ctx| right_click(ctx, remote, busy_header, false));
                    wait_for(|| app.update(|ctx| visible(ctx, remote, "Move Workspace Up"))).await;
                    app.update(|ctx| click(ctx, remote, "Move Workspace Up"));
                    wait_for(|| app.update(|ctx| {
                        let above = |id| {
                            let y = |name| ctx.element_position_by_id_at_last_frame(id, name)
                                .unwrap().origin().y();
                            y(busy) < y("add_fterm-ws-000000000000002a")
                        };
                        above(remote) && above(peer)
                    })).await;
                    snapshot["workspaces"].as_array_mut().unwrap().swap(0, 1);
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&catalog).unwrap()).unwrap(),
                        snapshot
                    );
                    app.update(|ctx| {
                        ctx.windows().close_window(peer, TerminationMode::ForceTerminate);
                    });
                    wait_for(|| app.update(|ctx| !ctx.window_ids().any(|id| id == peer))).await;
                    let id = uuid::Uuid::new_v4().as_u64_pair().0;
                    let server = TestServer(format!("fterm-ws-{id:016x}"));
                    server.run(&["new-session", "-d", "-s", "alpha", "-n", "editor"]);
                    server.run(&["new-session", "-d", "-s", "beta", "-n", "logs"]);
                    let sessions = serde_json::json!({
                        "version": 4, "windows": [], "workspaces": [{"id": id, "name": "Sessions"}]
                    });
                    std::fs::write(&catalog, sessions.to_string()).unwrap();
                    let tree = app.update(|ctx| {
                        fterm::open(ctx, None, false);
                        ctx.window_ids().find(|&id| id != window_id && id != remote).unwrap()
                    });
                    let alpha = format!("{}_session_0", server.0);
                    let beta = format!("{}_session_1", server.0);
                    let toggle = format!("toggle_{alpha}");
                    wait_for(|| app.update(|ctx| visible(ctx, tree, &alpha) && visible(ctx, tree, &beta))).await;
                    let alpha_hint = app.update(|ctx| {
                        assert!(!visible(ctx, tree, &toggle));
                        let bounds = |name: &str| ctx.element_position_by_id_at_last_frame(tree, name);
                        let alpha_y = bounds(&alpha).unwrap().origin_y();
                        let header = format!("workspace_{}", server.0);
                        let index = [header.as_str(), "tab_1", beta.as_str()].into_iter().filter(|name| {
                            bounds(name).is_some_and(|row| row.origin_y() < alpha_y)
                        }).count();
                        let alpha_hint = ["a", "b", "c", "d"][index];
                        assert!(ctx.simulate_window_event(
                            key("ctrl-shift-J", Some("j")), tree, ctx.presenter(tree).unwrap(),
                        ));
                        capture(ctx, tree);
                        ctx.invalidate_all_views();
                        alpha_hint
                    });
                    wait_for(|| rx.try_recv().is_ok_and(has_badges)).await;
                    app.update(|ctx| {
                        assert!(ctx.simulate_window_event(
                            key(alpha_hint, Some(alpha_hint)), tree, ctx.presenter(tree).unwrap(),
                        ));
                    });
                    wait_for(|| app.update(|ctx| visible(ctx, tree, &toggle))).await;
                    app.update(|ctx| click(ctx, tree, &beta));
                    let editor = "parked_1_tab_0";
                    wait_for(|| app.update(|ctx| visible(ctx, tree, editor) && visible(ctx, tree, "tab_1"))).await;
                    app.update(|ctx| click(ctx, tree, &toggle));
                    wait_for(|| app.update(|ctx| !visible(ctx, tree, editor) && visible(ctx, tree, "pane_1"))).await;
                    app.update(|ctx| click(ctx, tree, &toggle));
                    wait_for(|| app.update(|ctx| visible(ctx, tree, editor) && visible(ctx, tree, "pane_1"))).await;
                    server.run(&["new-window", "-d", "-t", "alpha:", "-n", "shell"]);
                    wait_for(|| app.update(|ctx| visible(ctx, tree, "parked_1_tab_2"))).await;
                    app.update(|ctx| click(ctx, tree, "parked_1_tab_2"));
                    wait_for(|| app.update(|ctx| visible(ctx, tree, "pane_2") && visible(ctx, tree, "parked_2_tab_1"))).await;
                    app.update(|ctx| click(ctx, tree, &toggle));
                    wait_for(|| app.update(|ctx| !visible(ctx, tree, "tab_2"))).await;
                    app.update(|ctx| click(ctx, tree, "parked_2_tab_1"));
                    wait_for(|| app.update(|ctx| visible(ctx, tree, "tab_1"))).await;
                    app.update(|ctx| click(ctx, tree, &alpha));
                    wait_for(|| app.update(|ctx| visible(ctx, tree, "pane_2"))).await;
                    app.update(|ctx| assert!(!visible(ctx, tree, "tab_2") && visible(ctx, tree, "parked_2_tab_1")));
                    app.update(|ctx| click(ctx, tree, &toggle));
                    wait_for(|| app.update(|ctx| visible(ctx, tree, "tab_2"))).await;
                    server.run(&["split-window", "-d", "-t", "%2"]);
                    let panes = format!("toggle_panes_{}_1_2", server.0);
                    wait_for(|| app.update(|ctx| visible(ctx, tree, &panes) && visible(ctx, tree, "pane_3"))).await;
                    for control in ["sidebar_add", toggle.as_str(), panes.as_str()] {
                        app.update(|ctx| {
                            right_click(ctx, tree, control, false);
                            while rx.try_recv().is_ok() {}
                            capture(ctx, tree);
                            ctx.invalidate_all_views();
                        });
                        wait_for(|| rx.try_recv().is_ok()).await;
                        app.update(|ctx| assert!(!visible(ctx, tree, "popup"), "{control} opened a menu"));
                    }
                    app.update(|ctx| click(ctx, tree, &panes));
                    wait_for(|| app.update(|ctx| visible(ctx, tree, "pane_item_3"))).await;
                    app.update(|ctx| right_click(ctx, tree, "pane_item_3", false));
                    wait_for(|| app.update(|ctx| visible(ctx, tree, "popup"))).await;
                    app.update(|ctx| {
                        assert!(visible(ctx, tree, "option_0_Close Pane"));
                        assert!(!visible(ctx, tree, "rename_workspace"));
                        assert!(!visible(ctx, tree, "delete_workspace"));
                        click(ctx, tree, "option_0_Close Pane");
                    });
                    wait_for(|| app.update(|ctx| visible(ctx, tree, "close_anyway"))).await;
                    app.update(|ctx| click(ctx, tree, "close_anyway"));
                    wait_for(|| app.update(|ctx| !visible(ctx, tree, "pane_3") && visible(ctx, tree, "pane_2"))).await;
                    app.update(|ctx| ctx.windows().close_window(tree, TerminationMode::ForceTerminate));
                    std::fs::write(&catalog, snapshot.to_string()).unwrap();
                }
                app.update(|ctx| right_click(ctx, remote, region, true));
                wait_for(|| app.update(|ctx| visible(ctx, remote, "delete_workspace"))).await;
                app.update(|ctx| click(ctx, remote, "delete_workspace"));
                wait_for(|| app.update(|ctx| !visible(ctx, remote, region))).await;
                snapshot["workspaces"].as_array_mut().unwrap().retain(|item| item["id"] != 42);
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&std::fs::read(&catalog).unwrap()).unwrap(),
                    snapshot
                );
                app.update(|ctx| {
                    ctx.windows()
                        .close_window(remote, TerminationMode::ForceTerminate);
                });
                let command_dir = dir.path().join("command cwd");
                std::fs::create_dir(&command_dir).unwrap();
                let result = command_dir.join("result");
                let catalog_with_ssh = serde_json::json!({
                    "version": 4,
                    "windows": [],
                    "workspaces": [{"id": 42, "name": "Tools", "ssh": {
                        "host": "unavailable.invalid", "user": "", "port": null
                    }}]
                });
                std::fs::write(&catalog, catalog_with_ssh.to_string()).unwrap();
                wait_for(|| app.update(|ctx| !ctx.window_ids().any(|id| id == remote))).await;
                let tools = app.update(|ctx| {
                    fterm::open(ctx, None, false);
                    ctx.window_ids().find(|&id| id != window_id).unwrap()
                });
                let add = "add_fterm-ws-000000000000002a";
                wait_for(|| app.update(|ctx| visible(ctx, tools, add))).await;
                app.update(|ctx| click(ctx, tools, add));
                wait_for(|| app.update(|ctx| visible(ctx, tools, "new_command"))).await;
                app.update(|ctx| click(ctx, tools, "new_command"));
                wait_for(|| app.update(|ctx| visible(ctx, tools, "local_workspace"))).await;
                app.update(|ctx| {
                    click(ctx, tools, "local_workspace");
                    for event in [
                        Event::TypedCharacters { chars: "Build".into() },
                        key("tab", None),
                        Event::TypedCharacters { chars: "pwd > result; printf 'build failed\\n'; exit 7".into() },
                        key("tab", None),
                        Event::TypedCharacters { chars: command_dir.to_str().unwrap().into() },
                        key("enter", None),
                    ] {
                        assert!(ctx.simulate_window_event(event, tools, ctx.presenter(tools).unwrap()));
                    }
                });
                wait_for(|| app.update(|ctx| !visible(ctx, tools, "popup"))).await;
                let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&catalog).unwrap()).unwrap();
                let command = &saved["workspaces"][0]["commands"][0];
                assert_eq!(command["remote"], false);
                let row = format!("command_fterm-ws-000000000000002a_{}", command["id"]);
                let peer = app.update(|ctx| {
                    fterm::open(ctx, None, false);
                    ctx.window_ids().find(|&id| id != window_id && id != tools).unwrap()
                });
                let toggle = "toggle_fterm-ws-000000000000002a";
                wait_for(|| app.update(|ctx| visible(ctx, peer, toggle))).await;
                app.update(|ctx| click(ctx, peer, toggle));
                wait_for(|| app.update(|ctx| visible(ctx, peer, &row))).await;
                assert!(!result.exists(), "saving and reopening must not run a command");
                app.update(|ctx| click(ctx, peer, &row));
                wait_for(|| app.update(|ctx| visible(ctx, peer, "command_exited"))).await;
                assert_eq!(std::fs::read_to_string(&result).unwrap().trim(), command_dir.canonicalize().unwrap().to_str().unwrap());
                app.update(|ctx| {
                    assert!(visible(ctx, peer, "pane_1"));
                    assert!(!visible(ctx, peer, "error_ok"));
                    right_click(ctx, peer, &row, false);
                });
                wait_for(|| app.update(|ctx| visible(ctx, peer, "edit_command"))).await;
                app.update(|ctx| click(ctx, peer, "edit_command"));
                wait_for(|| app.update(|ctx| visible(ctx, peer, "remote_workspace"))).await;
                app.update(|ctx| {
                    click(ctx, peer, "remote_workspace");
                    assert!(ctx.simulate_window_event(key("enter", None), peer, ctx.presenter(peer).unwrap()));
                });
                wait_for(|| app.update(|ctx| !visible(ctx, peer, "popup"))).await;
                std::fs::remove_file(&result).unwrap();
                app.update(|ctx| click(ctx, peer, &row));
                wait_for(|| app.update(|ctx| visible(ctx, peer, "error_ok"))).await;
                assert!(!result.exists(), "failed SSH must not run the command locally");
                app.update(|ctx| click(ctx, peer, "error_ok"));
                wait_for(|| app.update(|ctx| !visible(ctx, peer, "popup"))).await;
                app.update(|ctx| right_click(ctx, peer, &row, false));
                wait_for(|| app.update(|ctx| visible(ctx, peer, "delete_command"))).await;
                app.update(|ctx| click(ctx, peer, "delete_command"));
                wait_for(|| app.update(|ctx| !visible(ctx, peer, &row) && !visible(ctx, tools, &row))).await;
                if std::process::Command::new("python3")
                    .args(["-c", "import gi; gi.require_version('Gtk', '4.0'); from gi.repository import Gtk"])
                    .output().is_ok_and(|output| output.status.success())
                {
                    std::fs::write(command_dir.join("demo.py"), r#"
import gi
gi.require_version('Gtk', '4.0')
from gi.repository import Gtk, Gdk, GLib
from pathlib import Path
import os
Path('display').write_text(os.environ['WAYLAND_DISPLAY'])
loop = GLib.MainLoop()
window = Gtk.Window()
style = Gtk.CssProvider()
style.load_from_data(b'button { background: #f4019f; }')
Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(), style, 800)
button = Gtk.Button()
button.connect('clicked', lambda *_: Path('clicked').touch())
keys = Gtk.EventControllerKey()
def pressed(controller, sym, code, state):
    Path('key').write_text(Gdk.keyval_name(sym))
    loop.quit()
    return True
keys.connect('key-pressed', pressed)
window.add_controller(keys)
window.set_child(button)
window.present()
def measure():
    Path('width').write_text(str(window.get_width()))
    return True
GLib.timeout_add(50, measure)
loop.run()
window.destroy()
"#).unwrap();
                    app.update(|ctx| click(ctx, peer, add));
                    wait_for(|| app.update(|ctx| visible(ctx, peer, "new_command"))).await;
                    app.update(|ctx| click(ctx, peer, "new_command"));
                    wait_for(|| app.update(|ctx| visible(ctx, peer, "local_workspace"))).await;
                    app.update(|ctx| click(ctx, peer, "local_workspace"));
                    wait_for(|| app.update(|ctx| visible(ctx, peer, "command_gui"))).await;
                    app.update(|ctx| {
                        click(ctx, peer, "command_gui");
                        for event in [
                            Event::TypedCharacters { chars: "GTK".into() },
                            key("tab", None),
                            Event::TypedCharacters { chars: "python3 demo.py 2>gtk.log".into() },
                            key("tab", None),
                            Event::TypedCharacters { chars: command_dir.to_str().unwrap().into() },
                            key("enter", None),
                        ] {
                            assert!(ctx.simulate_window_event(event, peer, ctx.presenter(peer).unwrap()));
                        }
                    });
                    wait_for(|| app.update(|ctx| !visible(ctx, peer, "popup"))).await;
                    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&catalog).unwrap()).unwrap();
                    let command = &saved["workspaces"][0]["commands"][0];
                    assert_eq!(command["embedded"], true);
                    let gui = format!("command_fterm-ws-000000000000002a_{}", command["id"]);
                    app.update(|ctx| click(ctx, peer, &gui));
                    let surface = "embedded_2";
                    wait_for(|| app.update(|ctx| {
                        assert!(!visible(ctx, peer, "error_ok"), "embedded display failed");
                        if visible(ctx, peer, "tab_2") && visible(ctx, peer, "command_exited") {
                            panic!("GTK exited early: {:?}", std::fs::read_to_string(command_dir.join("gtk.log")));
                        }
                        visible(ctx, peer, surface)
                    })).await;
                    let display = std::fs::read_to_string(command_dir.join("display")).unwrap();
                    assert!(display.starts_with("fterm-"));
                    let socket = std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap()).join(display);
                    assert!(socket.exists());
                    while rx.try_recv().is_ok() {}
                    wait_for(|| {
                        if let Ok(mut frame) = rx.try_recv() {
                            frame.ensure_rgba();
                            let pixel = |x: usize| {
                                let start = (frame.height as usize / 2 * frame.width as usize + x) * 4;
                                &frame.data[start..start + 3]
                            };
                            if pixel(frame.width as usize * 2 / 3) == [244, 1, 159] {
                                assert_ne!(pixel(12), [244, 1, 159]);
                                return true;
                            }
                        }
                        app.update(|ctx| { capture(ctx, peer); ctx.invalidate_all_views(); });
                        false
                    }).await;
                    let gtk_width = || std::fs::read_to_string(command_dir.join("width")).ok()?.parse::<i32>().ok();
                    let pane_width = app.update(|ctx| ctx.element_position_by_id_at_last_frame(peer, surface).unwrap().width() as i32);
                    wait_for(|| gtk_width().is_some_and(|w| (w - pane_width).abs() < 10)).await;
                    let toggle_sidebar = |ctx: &mut warpui::AppContext| {
                        ctx.simulate_window_event(key("ctrl-shift-B", Some("b")), peer, ctx.presenter(peer).unwrap());
                    };
                    app.update(toggle_sidebar);
                    wait_for(|| gtk_width().is_some_and(|w| w > pane_width + 100)).await;
                    app.update(toggle_sidebar);
                    wait_for(|| gtk_width().is_some_and(|w| (w - pane_width).abs() < 10)).await;
                    app.update(|ctx| click(ctx, peer, "tab_1"));
                    wait_for(|| app.update(|ctx| !visible(ctx, peer, surface))).await;
                    app.update(|ctx| click(ctx, peer, "tab_2"));
                    wait_for(|| app.update(|ctx| visible(ctx, peer, surface))).await;
                    app.update(|ctx| click(ctx, peer, surface));
                    wait_for(|| command_dir.join("clicked").exists()).await;
                    app.update(|ctx| {
                        ctx.simulate_window_event(key("q", Some("q")), peer, ctx.presenter(peer).unwrap());
                    });
                    wait_for(|| app.update(|ctx| visible(ctx, peer, "command_exited") && !visible(ctx, peer, surface))).await;
                    assert_eq!(std::fs::read_to_string(command_dir.join("key")).unwrap(), "q");
                    app.update(|ctx| {
                        ctx.simulate_window_event(key("ctrl-shift-W", Some("w")), peer, ctx.presenter(peer).unwrap());
                    });
                    wait_for(|| !socket.exists()).await;
                    println!("Embedded GTK pixels, resize, tab switching, pointer, keyboard and cleanup passed");
                }
                app.update(|ctx| {
                    assert!(visible(ctx, peer, "command_exited"));
                    ctx.windows().close_window(peer, TerminationMode::ForceTerminate);
                    ctx.windows().close_window(tools, TerminationMode::ForceTerminate);
                });
                app.update(|ctx| {
                    let pane = ctx
                        .element_position_by_id_at_last_frame(window_id, "pane_2")
                        .expect("terminal pane in the new tab");
                    assert_eq!(pane.origin().x(), 248. + 16., "sidebar to terminal gap");
                    assert!(ctx.simulate_window_event(
                        key("ctrl-shift-Q", Some("q")),
                        window_id,
                        ctx.presenter(window_id).unwrap(),
                    ));
                });
                wait_for(|| {
                    app.update(|ctx| {
                        ctx.element_position_by_id_at_last_frame(window_id, "close_anyway")
                            .is_some()
                    })
                })
                .await;
                app.update(|ctx| {
                    assert!(ctx.simulate_window_event(
                        key("escape", None),
                        window_id,
                        ctx.presenter(window_id).unwrap(),
                    ));
                });
                wait_for(|| {
                    app.update(|ctx| {
                        ctx.element_position_by_id_at_last_frame(window_id, "close_anyway")
                            .is_none()
                    })
                })
                .await;
                app.update(|ctx| {
                    ctx.windows()
                        .close_window(window_id, TerminationMode::Cancellable);
                });
                wait_for(|| {
                    app.update(|ctx| {
                        ctx.element_position_by_id_at_last_frame(window_id, "close_anyway")
                            .is_some()
                    })
                })
                .await;
                app.update(|ctx| {
                    click(ctx, window_id, "close_anyway");
                });
                println!(
                    "Wayland rendering, PTY input, tab shortcut, workspace operations, and guarded window close passed"
                );
            })
            .detach();
    })
}
