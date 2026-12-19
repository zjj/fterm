//! Four synchronized PTYs, a real WarpUI window and frame callbacks.
use std::{
    cell::RefCell,
    env, fs,
    io::{Read, Write},
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};
use warpui::{
    Event,
    r#async::Timer,
    keymap::Keystroke,
    platform::{AppBuilder, TerminationMode},
};

const BATCHES: usize = 600;
const ROWS: usize = 32;

fn split_key(binding: &str) -> Event {
    Event::KeyDown {
        keystroke: Keystroke::parse(binding).unwrap(),
        chars: String::new(),
        is_composing: false,
        details: warpui::event::KeyEventDetails {
            key_without_modifiers: Some("d".into()),
            ..Default::default()
        },
    }
}

fn producer(dir: &Path) -> anyhow::Result<()> {
    let id = env::var("ALACRITTY_WINDOW_ID")?;
    anyhow::ensure!(
        std::process::Command::new("/bin/stty")
            .args(["-icanon", "-echo"])
            .status()?
            .success()
    );
    fs::write(dir.join(format!("ready-{id}")), "")?;
    let timeout = Instant::now() + Duration::from_secs(15);
    while !dir.join("go").exists() {
        anyhow::ensure!(Instant::now() < timeout);
        std::thread::sleep(Duration::from_millis(1));
    }
    let burst = env::var_os("FTERM_BURST").is_some();
    let start = Instant::now();
    let mut out = std::io::stdout().lock();
    let mut batch = String::with_capacity(2048);
    for n in 0..BATCHES {
        use std::fmt::Write;
        batch.clear();
        for i in 0..ROWS {
            writeln!(
                batch,
                "\x1b[{}mLOG\x1b[0m pane={id} seq={:06} latency=14.2ms OK",
                31 + i % 6,
                n * ROWS + i
            )?;
        }
        out.write_all(batch.as_bytes())?;
        out.flush()?;
        if !burst {
            std::thread::sleep(
                (start + Duration::from_secs_f64((n + 1) as f64 / 120.))
                    .saturating_duration_since(Instant::now()),
            );
        }
    }
    // A cursor-position response proves the terminal processed the final batch.
    write!(out, "\x1b[6n")?;
    out.flush()?;
    let mut input = std::io::stdin().lock();
    let mut byte = [0];
    loop {
        input.read_exact(&mut byte)?;
        if byte[0] == b'R' {
            break;
        }
    }
    fs::write(dir.join(format!("done-{id}")), "")?;
    write!(
        out,
        "\x1b[H\x1b[2JPane {id} • {} lines\n\x1b[1;32mBold 0123456789\x1b[0m\n\x1b[4;44mUnderlined\x1b[0m  中文 e\u{301} 🦀\n",
        BATCHES * ROWS
    )?;
    for i in 0..10 {
        writeln!(out, "{i} abcdefghijklmnopqrstuvwxyz 0123456789")?;
    }
    out.flush()?;
    input.read_exact(&mut byte)?;
    Ok(())
}

fn cpu() -> f64 {
    let mut usage = std::mem::MaybeUninit::uninit();
    // RUSAGE_SELF excludes the four producer processes.
    let usage = unsafe {
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()), 0);
        usage.assume_init()
    };
    let secs = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    secs(usage.ru_utime) + secs(usage.ru_stime)
}

async fn wait_for(dir: &Path, stage: &str, count: usize) {
    let start = Instant::now();
    for id in 1..=count {
        let path = dir.join(format!("{stage}-{id}"));
        while !path.exists() {
            assert!(start.elapsed().as_secs() < 30, "timeout: {stage}-{id}");
            Timer::after(Duration::from_millis(5)).await;
        }
    }
}

fn main() -> anyhow::Result<()> {
    let exe = env::current_exe()?;
    if env::args().nth(1).as_deref() == Some("-l") {
        return producer(exe.parent().unwrap());
    }
    let dir = tempfile::tempdir()?;
    let worker = dir.path().join("worker");
    fs::copy(exe, &worker)?;
    let settings = dir.path().join("settings.json");
    fs::write(
        &settings,
        serde_json::to_vec(&serde_json::json!({"shell":worker,"session_persistence":"disabled"}))?,
    )?;
    fs::write(
        dir.path().join("workspace.json"),
        r#"{"version":3,"windows":[],"workspaces":[{"id":1,"name":"Benchmark"}]}"#,
    )?;
    alacritty_terminal::tty::setup_env();
    AppBuilder::new(Default::default(),Box::new(fterm::Assets),None).run(move |ctx|{
        fterm::install_settings(ctx,settings);
        fterm::open(ctx,None,false);
        let id=ctx.window_ids().next().unwrap();
        let frames=Rc::new(RefCell::new(Vec::new()));
        let record=frames.clone();
        ctx.on_frame_drawn(move |_,window| if window==id {record.borrow_mut().push(Instant::now())});
        let weak=ctx.weak_app();
        ctx.foreground_executor().spawn(async move {
            let mut app=weak.upgrade().unwrap();
            #[cfg(target_os = "macos")]
            let (right, down) = ("cmd-d", "cmd-shift-D");
            #[cfg(target_os = "linux")]
            let (right, down) = ("ctrl-shift-D", "ctrl-shift-alt-D");
            for (count, name) in [(1, right), (2, down), (3, down)] {
                wait_for(dir.path(), "ready", count).await;
                // The PTY can be ready before Wayland has presented its first frame.
                let pane = format!("pane_{count}");
                let start = Instant::now();
                while !app.update(|ctx| ctx.element_position_by_id_at_last_frame(id, &pane).is_some()) {
                    assert!(start.elapsed().as_secs() < 5, "missing {pane}");
                    Timer::after(Duration::from_millis(10)).await;
                }
                app.update(|ctx| {
                    if count == 3 {
                        let position = ctx.element_position_by_id_at_last_frame(id, "pane_1").unwrap().center();
                        for event in [
                            Event::LeftMouseDown { position, modifiers: Default::default(), click_count: 1, is_first_mouse: false },
                            Event::LeftMouseUp { position, modifiers: Default::default() },
                        ] {
                            ctx.simulate_window_event(event, id, ctx.presenter(id).unwrap());
                        }
                    }
                    assert!(ctx.simulate_window_event(split_key(name), id, ctx.presenter(id).unwrap()), "unhandled {name} after {pane}");
                });
            }
            wait_for(dir.path(),"ready",4).await;
            Timer::after(Duration::from_millis(250)).await;
            frames.borrow_mut().clear();
            let start=Instant::now();
            let before=cpu();
            fs::write(dir.path().join("go"),"").unwrap();
            wait_for(dir.path(),"done",4).await;
            let elapsed=start.elapsed().as_secs_f64();
            let used=cpu()-before;
            let mut gaps:Vec<_>=frames.borrow().windows(2).map(|p|(p[1]-p[0]).as_secs_f64()*1000.).collect();
            gaps.sort_by(f64::total_cmp);
            let count = frames.borrow().len();
            assert!(env::var_os("FTERM_BURST").is_some() || count >= 2, "no measurable frame interval");
            let interval = |index| gaps.get(index).copied().unwrap_or(f64::NAN);
            println!("render rows={} wall={elapsed:.3}s cpu={:.1}% cpu_s={used:.3} frames={} fps={:.1} p95_ms={:.2} max_ms={:.2}",
                4*BATCHES*ROWS,used*100./elapsed,count,count as f64/elapsed,
                interval(gaps.len()*95/100),interval(gaps.len().saturating_sub(1)));
            if let Some(path)=env::var_os("FTERM_BENCH_FRAME") {
                Timer::after(Duration::from_millis(250)).await;
                let (tx,rx)=async_channel::bounded(1);
                app.update(|ctx|{
                    ctx.windows().platform_window(id).unwrap().as_ctx().request_frame_capture(Box::new(move|frame|tx.try_send(frame).unwrap()));
                    ctx.invalidate_all_views();
                });
                Timer::after(Duration::from_millis(500)).await;
                let mut frame=rx.try_recv().unwrap();
                frame.ensure_rgba();
                image::save_buffer(path,&frame.data,frame.width,frame.height,image::ColorType::Rgba8).unwrap();
            }
            dir.close().unwrap();
            app.update(|ctx|ctx.terminate_app(TerminationMode::ForceTerminate,Some(Ok(()))));
        }).detach();
    })
}
