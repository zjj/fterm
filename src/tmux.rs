use alacritty_terminal::{
    Term,
    event::VoidListener,
    grid::{Dimensions, Grid},
    term::Config,
    term::cell::Cell,
    vte::ansi::Processor,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::{BufRead, BufReader, ErrorKind, Write},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};
use warpui::r#async::FutureExt;

pub(super) const DEFAULT_SESSION: &str = "fterm";

#[derive(Clone, Debug)]
pub(super) enum Target {
    Open(String),
    Create(String),
    Managed {
        session: String,
        tab: Option<String>,
    },
    Attach(u64),
    Restore(String),
}

pub(super) fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !name.trim().is_empty()
            && !name.contains([':', '.'])
            && !name.chars().any(char::is_control),
        "Invalid name: avoid . and :"
    );
    Ok(())
}

pub(super) const GROUP_SEPARATOR: &str = " :: ";

pub(super) fn split_title(name: &str) -> (Option<&str>, &str) {
    match name.split_once(GROUP_SEPARATOR) {
        Some((group, title)) if !group.trim().is_empty() && !title.trim().is_empty() => {
            (Some(group), title)
        }
        _ => (None, name),
    }
}

pub(super) fn window_name_arg(name: &str) -> String {
    control_arg(&name.replace('#', "##"))
}

fn control_arg(value: &str) -> String {
    // Quote for the command parser without changing the tmux formats it passes through.
    let mut arg = String::from("\"");
    for ch in value.chars() {
        if ch == '\n' {
            arg.push_str("\\012");
            continue;
        }
        if matches!(ch, '"' | '\\' | '$') {
            arg.push('\\');
        }
        arg.push(ch);
    }
    arg.push('"');
    arg
}

pub(super) fn new_window(
    after: Option<(u64, u64)>,
    name: Option<&str>,
    directory: Option<&str>,
) -> String {
    let mut command = after.map_or_else(
        || "new-window".to_owned(),
        |(id, _)| format!("new-window -a -t @{id}"),
    );
    let directory = match (directory, after) {
        (Some(path), _) => control_arg(&session_directory(Some(path))),
        // new-window accepts only a window target. Expand the directory of the
        // locally focused pane, not the one last selected by another client.
        (None, Some((_, pane))) => format!(
            "'#{{P:#{{?#{{==:#{{pane_id}},%{pane}}},#{{pane_current_path}},}}}}'"
        ),
        (None, None) => "'#{pane_current_path}'".to_owned(),
    };
    command.push_str(" -c ");
    command.push_str(&directory);
    command.push_str(" -P -F '#{window_id} #{pane_id}'");
    if let Some(name) = name {
        command.push_str(" -n ");
        command.push_str(&window_name_arg(name));
    }
    command
}

fn session_record(record: &str) -> Result<(u64, String)> {
    let (id, name) = record
        .split_once(' ')
        .context("Invalid tmux session record")?;
    Ok((prefixed(id, '$')?, name.to_owned()))
}

use crate::ssh::Transport;

const SESSION_ORDER: &str = "@fterm-order";
const MANAGED_SOCKET: &str = "FTERM_MANAGED_SOCKET";

#[derive(Debug)]
pub(super) struct MissingTmux;

impl std::fmt::Display for MissingTmux {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("tmux was not found. Install tmux and reopen the workspace.")
    }
}

impl std::error::Error for MissingTmux {}

#[derive(Default)]
pub(super) struct Sessions {
    pub entries: Vec<(u64, String)>,
    pub managed: Option<u64>,
}

impl Sessions {
    pub fn new_target(&self, tab: Option<String>) -> Target {
        if let Some(id) = self.managed {
            return Target::Attach(id);
        }
        let mut session = "fterm-main".to_owned();
        let mut suffix = 1;
        while self.entries.iter().any(|(_, name)| *name == session) {
            suffix += 1;
            session = format!("fterm-main-{suffix}");
        }
        Target::Managed { session, tab }
    }
}

fn execute<T>(
    socket: &str,
    remote: Option<&Transport>,
    configure: impl Fn(&mut Command),
    mut run: impl FnMut(Command) -> std::io::Result<T>,
) -> Result<T> {
    if let Some(remote) = remote {
        let mut cmd = command("tmux", socket);
        configure(&mut cmd);
        return run(remote.tmux(&cmd)).context("Cannot run remote tmux over SSH");
    }
    with_binary(|binary| {
        let mut cmd = command(binary, socket);
        configure(&mut cmd);
        run(cmd)
    })
}

pub(super) fn list_sessions(
    socket: &str,
    remote: Option<&Transport>,
) -> Result<Vec<(u64, String)>> {
    Ok(discover(socket, remote)?.entries)
}

fn literal_format(field: &str) -> String {
    // Older tmux escapes $HOME-like text when printing command replies.
    // Protect every dollar with a suffix that can be removed unambiguously.
    format!("#{{s/[$]/$-/:{field}}}")
}

fn decode_literal(value: &str) -> String {
    value.replace("$-", "$")
}

pub(super) async fn remote_pane_directory(
    transport: &Transport,
    socket: &str,
    pane: u64,
) -> Result<String> {
    let mut tmux = command("tmux", socket);
    tmux.args([
        "display-message",
        "-p",
        "-t",
        &format!("%{pane}"),
        &literal_format("pane_current_path"),
    ]);
    let output = async_process::Command::from(transport.tmux(&tmux))
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .with_timeout(Duration::from_secs(8))
        .await
        .context("Reading the remote tmux pane directory timed out")??;
    ensure!(
        output.status.success(),
        "Cannot read the directory of remote tmux pane %{pane}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let path = std::str::from_utf8(&output.stdout)?
        .strip_suffix('\n')
        .context("Missing remote tmux pane directory")?;
    ensure!(
        path.starts_with('/') && !path.chars().any(char::is_control),
        "Invalid remote tmux pane directory"
    );
    Ok(decode_literal(path))
}

pub(super) fn discover(socket: &str, remote: Option<&Transport>) -> Result<Sessions> {
    let output = execute(
        socket,
        remote,
        |cmd| {
            cmd.args([
                "list-sessions",
                "-F",
                &format!(
                    "#{{{SESSION_ORDER}}}|#{{{MANAGED_SOCKET}}}|#{{session_id}} #{{session_name}}"
                ),
            ]);
        },
        |mut cmd| cmd.env("LC_ALL", "C").output(),
    )?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        if reason.starts_with("no server running on ")
            || (reason.starts_with("error connecting to ")
                && reason.contains("No such file or directory"))
        {
            return Ok(Sessions::default());
        }
        if output.status.code() == Some(127)
            && let Some(remote) = remote
            && remote.tmux_missing()?
        {
            return Err(MissingTmux.into());
        }
        bail!("Cannot list tmux sessions: {}", reason.trim());
    }
    let mut sessions = Vec::new();
    let mut managed = None;
    for line in std::str::from_utf8(&output.stdout)?.lines() {
        let (order, record) = line
            .split_once('|')
            .context("Missing tmux session order field")?;
        let order = if order.is_empty() {
            None
        } else {
            Some(
                order
                    .parse::<usize>()
                    .context("Invalid tmux session order")?,
            )
        };
        let (marker, record) = record
            .split_once('|')
            .context("Missing tmux session marker")?;
        let session = session_record(record)?;
        if marker == socket {
            ensure!(
                managed.replace(session.0).is_none(),
                "Multiple default tmux sessions"
            );
        }
        sessions.push((order, session));
    }
    sessions.sort_by_key(|(order, _)| (order.is_none(), *order));
    Ok(Sessions {
        entries: sessions.into_iter().map(|(_, session)| session).collect(),
        managed,
    })
}

pub(super) fn move_session(
    socket: &str,
    remote: Option<&Transport>,
    session: u64,
    neighbor: u64,
) -> Result<()> {
    let discovery = discover(socket, remote)?;
    let mut sessions = discovery.entries;
    sessions.retain(|(id, _)| Some(*id) != discovery.managed);
    let position = |id| {
        sessions
            .iter()
            .position(|(session, _)| *session == id)
            .context("tmux session list changed")
    };
    let (from, to) = (position(session)?, position(neighbor)?);
    ensure!(
        from.abs_diff(to) == 1,
        "tmux session order changed; try again"
    );
    sessions.swap(from, to);
    let output = execute(
        socket,
        remote,
        |cmd| {
            for (index, (id, _)) in sessions.iter().enumerate() {
                if index > 0 {
                    cmd.arg(";");
                }
                cmd.args([
                    "set-option",
                    "-t",
                    &format!("${id}"),
                    SESSION_ORDER,
                    &index.to_string(),
                ]);
            }
        },
        |mut cmd| cmd.output(),
    )?;
    ensure!(
        output.status.success(),
        "Cannot reorder tmux sessions: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}
const PANE_FIELDS: &str = concat!(
    "#{window_id} #{window_active} #{pane_id} #{pane_active} ",
    "#{window_visible_layout} #{pane_width} #{pane_height} #{pane_pid} ",
    "#{?FTERM_MANAGED_SOCKET,#{session_attached},1} #{automatic-rename}",
);
const SCREEN: &str = concat!(
    "#{cursor_x}|#{cursor_y}|#{alternate_on}|#{cursor_flag}|#{bracket_paste_flag}|",
    "#{keypad_cursor_flag}|#{keypad_flag}|#{insert_flag}|#{wrap_flag}|",
    "#{mouse_standard_flag}|#{mouse_button_flag}|#{mouse_all_flag}|",
    "#{mouse_sgr_flag}|#{mouse_utf8_flag}|#{pane_width}|#{pane_height}|#{history_size}",
);

#[derive(Debug)]
pub(super) struct Pane {
    pub id: u64,
    pub width: usize,
    pub height: usize,
    pub pid: i32,
}

#[derive(Debug)]
struct Screen {
    cursor: [usize; 2],
    modes: [Option<bool>; 12],
    history: Option<Result<crate::GridSize>>,
}

impl Screen {
    fn parse(data: &[Vec<u8>]) -> Result<Self> {
        let [line] = data else {
            bail!("Invalid tmux screen record")
        };
        // Older tmux versions expand unsupported mode formats to empty fields.
        let fields: Vec<_> = std::str::from_utf8(line)?.split('|').collect();
        ensure!(
            matches!(fields.len(), 14 | 17),
            "Incomplete tmux screen record"
        );
        let mut modes = [None; 12];
        for (mode, flag) in modes.iter_mut().zip(&fields[2..]) {
            *mode = match *flag {
                "" => None,
                "0" => Some(false),
                "1" => Some(true),
                _ => bail!("Invalid tmux screen mode: {flag}"),
            };
        }
        Ok(Self {
            history: match &fields[14..] {
                [width, height, history]
                    if modes[0] != Some(true) && !matches!(*history, "" | "0") =>
                {
                    Some(pane_size(width, height).and_then(|(width, height)| {
                        history
                            .parse::<usize>()
                            .context("Invalid tmux history size")?;
                        Ok(crate::GridSize(width, height, [0; 2]))
                    }))
                }
                _ => None,
            },
            cursor: [
                fields[0].parse().context("Invalid tmux cursor column")?,
                fields[1].parse().context("Invalid tmux cursor row")?,
            ],
            modes,
        })
    }

    fn restore(&self, lines: Vec<Vec<u8>>) -> Result<Vec<u8>> {
        let mut screen = Vec::new();
        if self.modes[0] == Some(true) {
            screen.extend_from_slice(b"\x1b[?1049h");
        }
        // Without -J, capture-pane returns one line per physical row, including blanks.
        for (index, line) in lines.into_iter().enumerate() {
            write!(screen, "\x1b[{};1H\x1b[0m", index + 1)?;
            screen.extend(unescape(&line)?);
        }
        let [x, y] = self.cursor;
        write!(screen, "\x1b[{};{}H", y + 1, x + 1)?;
        for (&enabled, mode) in self.modes[1..].iter().zip([
            "?25", "?2004", "?1", "", "4", "?7", "?1000", "?1002", "?1003", "?1006", "?1005",
        ]) {
            let Some(enabled) = enabled else { continue };
            if mode.is_empty() {
                screen.extend_from_slice(if enabled { b"\x1b=" } else { b"\x1b>" });
            } else {
                write!(screen, "\x1b[{mode}{}", if enabled { 'h' } else { 'l' })?;
            }
        }
        Ok(screen)
    }
}

#[derive(Debug)]
struct Snapshot {
    screen: Screen,
    visible: Vec<Vec<u8>>,
    prefix: Vec<u8>,
}

fn history_grid(size: crate::GridSize, lines: Vec<Vec<u8>>) -> Result<Box<Grid<Cell>>> {
    // -J joins soft wraps. Let Alacritty wrap them and evict old rows at its normal limit.
    let mut term = Term::new(Config::default(), &size, VoidListener);
    let mut parser = Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new();
    for (i, line) in lines.into_iter().enumerate() {
        if i != 0 {
            parser.advance(&mut term, b"\r\n");
        }
        let bytes = unescape(&line)?;
        std::str::from_utf8(&bytes).context("Invalid tmux history text")?;
        parser.advance(&mut term, &bytes);
    }
    ensure!(
        term.history_size() > 0 && term.grid().cursor.point.line == term.bottommost_line(),
        "Incomplete tmux history"
    );
    parser.advance(&mut term, b"\x1b[0m");
    Ok(Box::new(std::mem::replace(
        term.grid_mut(),
        Grid::new(1, 1, 0),
    )))
}

#[derive(Debug)]
pub(super) struct Window {
    pub id: u64,
    pub active: bool,
    pub focused: u64,
    pub layout: Layout,
    pub encoded: String,
    pub title: WindowTitle,
    pub panes: Vec<Pane>,
}

#[derive(Debug)]
pub(super) struct WindowTitle {
    pub text: String,
    pub automatic: bool,
}

#[derive(Debug)]
pub(super) enum Update {
    Session(u64, String),
    Windows(Vec<Window>),
    Directory(u64, std::path::PathBuf),
    History(u64, Box<Grid<Cell>>),
    Output(u64, Vec<u8>),
    Error(String),
    Ended,
    RestoreUnavailable,
    Disconnected(String),
}

enum Incoming {
    Request(String, Request),
    Line(Vec<u8>),
    Eof,
    ReadError(std::io::Error),
    Detach,
}

#[derive(Clone)]
pub(super) struct Commands(mpsc::Sender<Incoming>);

impl Commands {
    pub fn send(&self, command: String) -> Result<()> {
        self.request(command, Request::Command)
    }

    pub fn create(&self, command: String) -> Result<()> {
        self.request(command, Request::Created)
    }

    pub fn select(&self, window: u64, pane: Option<u64>) -> Result<()> {
        let command = match pane {
            Some(id) => format!("select-pane -t %{id}"),
            None => format!("select-window -t @{window}"),
        };
        self.request(command, Request::Select(window, pane))
    }

    pub fn navigate(&self, window: u64, pane: u64, direction: &str) -> Result<()> {
        self.request(
            format!(
                "select-pane -t %{pane} {direction} ; display-message -p -t @{window} '#{{window_id}} #{{pane_id}}'"
            ),
            Request::Navigate,
        )
    }

    pub fn resize_viewport(&self, window: u64, columns: usize, rows: usize) -> Result<()> {
        self.request(
            format!("refresh-client -C @{window}:{columns}x{rows}"),
            Request::Resize(columns, rows),
        )
    }

    fn request(&self, command: String, request: Request) -> Result<()> {
        self.0
            .send(Incoming::Request(command, request))
            .map_err(|_| anyhow!("tmux control client is disconnected"))
    }

    pub fn resize_layout(&self, window: u64, before: &str, after: &Layout) -> Result<()> {
        let before = before.replace(',', "#,").replace('}', "#}");
        let after = after.encode();
        self.request(
            format!(
                "if-shell -F -t @{window} '#{{==:#{{window_visible_layout}},{before}}}' \
                 'select-layout -t @{window} \"{after}\"' \
                 'display-message -p \"tmux layout changed; drag again\"'"
            ),
            Request::Guard,
        )
    }

    pub fn input(&self, id: u64, bytes: &[u8]) -> Result<()> {
        for chunk in bytes.chunks(512) {
            let mut command = format!("send-keys -H -t %{id}");
            for byte in chunk {
                use std::fmt::Write;
                write!(command, " {byte:02x}").expect("writing to a String cannot fail");
            }
            self.send(command)?;
        }
        Ok(())
    }
}

pub(super) struct Client(Commands);

impl Client {
    #[cfg(test)]
    pub fn start(
        socket: &str,
        target: Target,
        remote: Option<Transport>,
        directory: Option<String>,
    ) -> (Self, async_channel::Receiver<Update>) {
        Self::connect_to(socket, target, None, remote, directory)
    }

    #[cfg(test)]
    fn connect(
        socket: &str,
        target: Target,
        shell: Option<&str>,
    ) -> (Self, async_channel::Receiver<Update>) {
        Self::connect_to(socket, target, shell, None, None)
    }

    pub fn connect_to(
        socket: &str,
        target: Target,
        shell: Option<&str>,
        remote: Option<Transport>,
        directory: Option<String>,
    ) -> (Self, async_channel::Receiver<Update>) {
        let (tx, rx) = mpsc::channel();
        let (updates, output) = async_channel::bounded(256);
        let client = Self(Commands(tx.clone()));
        let socket = socket.to_owned();
        let shell = shell.map(str::to_owned);
        let restoring_local = remote.is_none() && matches!(&target, Target::Restore(_));
        thread::spawn(move || {
            let result = (|| -> Result<()> {
                let mut stderr = tempfile::tempfile().context("Cannot record tmux stderr")?;
                let mut child = spawn(
                    &socket,
                    target,
                    shell.as_deref(),
                    remote.as_ref(),
                    directory.as_deref(),
                    &stderr,
                )?;
                let stdout = child.stdout.take().context("Missing tmux stdout")?;
                let mut stdin = child.stdin.take().context("Missing tmux stdin")?;
                let (credit, slots) = mpsc::sync_channel(128);
                for _ in 0..128 {
                    credit.send(())?;
                }
                thread::spawn(move || {
                    let mut reader = BufReader::new(stdout);
                    while slots.recv().is_ok() {
                        let mut line = Vec::new();
                        let event = match reader.read_until(b'\n', &mut line) {
                            Ok(0) => Incoming::Eof,
                            Ok(_) => {
                                if line.last() == Some(&b'\n') {
                                    line.pop();
                                }
                                if tx.send(Incoming::Line(line)).is_err() {
                                    break;
                                }
                                continue;
                            }
                            Err(err) => Incoming::ReadError(err),
                        };
                        let _ = tx.send(event);
                        break;
                    }
                });
                let result = drive(rx, credit, &mut stdin, &updates);
                drop(stdin);
                // This is only the control client. The server and its panes stay running.
                if result.is_err() {
                    let _ = child.kill();
                }
                child.wait().context("Cannot reap tmux control client")?;
                let exit = result.map_err(|err| {
                    use std::io::{Read, Seek};
                    let mut bytes = Vec::new();
                    match stderr
                        .rewind()
                        .and_then(|_| stderr.take(4096).read_to_end(&mut bytes))
                    {
                        Ok(0) => err,
                        Ok(_) => err.context(format!(
                            "tmux client stderr: {}",
                            String::from_utf8_lossy(&bytes).trim()
                        )),
                        Err(read_err) => {
                            err.context(format!("Cannot read tmux stderr: {read_err}"))
                        }
                    }
                })?;
                match exit {
                    Exit::Detached => (),
                    Exit::Closed(id) => {
                        if list_sessions(&socket, remote.as_ref())?
                            .iter()
                            .any(|(session, _)| *session == id)
                        {
                            bail!("tmux detached while the workspace was still running");
                        }
                        let _ = updates.send_blocking(Update::Ended);
                    }
                }
                Ok(())
            })();
            if let Err(err) = result {
                let update = if restoring_local
                    && err
                        .downcast_ref::<AttachError>()
                        .is_some_and(|error| error.0.trim() == "no sessions")
                {
                    Update::RestoreUnavailable
                } else {
                    Update::Disconnected(format!("{err:#}"))
                };
                publish(&updates, update);
            }
        });
        (client, output)
    }

    pub fn commands(&self) -> Commands {
        self.0.clone()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.0.0.send(Incoming::Detach);
    }
}

fn command(binary: &str, socket: &str) -> Command {
    let mut command = Command::new(binary);
    command
        .args(["-u", "-L", socket, "-f", "/dev/null"])
        .env_remove("TMUX")
        .env_remove("TMUX_PANE");
    command
}

fn with_binary<T>(mut run: impl FnMut(&str) -> std::io::Result<T>) -> Result<T> {
    for binary in ["tmux", "/opt/homebrew/bin/tmux", "/usr/local/bin/tmux"] {
        match run(binary) {
            Ok(value) => return Ok(value),
            Err(err) if err.kind() == ErrorKind::NotFound => (),
            Err(err) => return Err(err).with_context(|| format!("Cannot run {binary}")),
        }
    }
    Err(MissingTmux.into())
}

fn session_directory(directory: Option<&str>) -> String {
    // Only HOME should expand, and on the tmux server, not in the local shell.
    let mut path = directory.unwrap_or("~").replace('#', "##");
    if path == "~" || path.starts_with("~/") {
        path.replace_range(..1, "#{HOME}");
    }
    path
}

fn spawn(
    socket: &str,
    mut target: Target,
    shell: Option<&str>,
    remote: Option<&Transport>,
    directory: Option<&str>,
    stderr: &std::fs::File,
) -> Result<Child> {
    // `new-session -A -c` would also change the cwd of an existing session.
    if let Target::Open(name) = &target
        && let Some((id, _)) = list_sessions(socket, remote)?
            .into_iter()
            .find(|(_, existing)| existing == name)
    {
        target = Target::Attach(id);
    }
    let mut directory = if let Target::Open(name)
    | Target::Create(name)
    | Target::Managed { session: name, .. } = &mut target
    {
        validate_name(name)?;
        // new-session expands tmux formats even in argv.
        *name = name.replace('#', "##");
        Some(session_directory(directory))
    } else {
        None
    };
    let name = match &mut target {
        Target::Open(name)
        | Target::Create(name)
        | Target::Restore(name)
        | Target::Managed { session: name, .. } => Some(name),
        Target::Attach(_) => None,
    };
    // tmux parses trailing command separators even in argv.
    for arg in name.into_iter().chain(directory.as_mut()) {
        if arg.ends_with(';') {
            arg.insert(arg.len() - 1, '\\');
        }
    }
    execute(
        socket,
        remote,
        |command| {
            command.arg("-C");
            match &target {
                Target::Open(name) => command.args(["new-session", "-A", "-s", name]),
                Target::Create(name) => command.args(["new-session", "-s", name]),
                Target::Managed { session, tab } => {
                    command.args(["new-session", "-s", session]);
                    if let Some(tab) = tab {
                        let mut tab = tab.replace('#', "##");
                        if tab.ends_with(';') {
                            tab.insert(tab.len() - 1, '\\');
                        }
                        command.arg("-n").arg(tab);
                    }
                    command.arg("-e").arg(format!("{MANAGED_SOCKET}={socket}"))
                }
                Target::Attach(id) => command.args(["attach-session", "-t", &format!("${id}")]),
                Target::Restore(name) => {
                    command.args(["attach-session", "-t", &format!("={name}")])
                }
            };
            if let Some(path) = &directory {
                command.args(["-c", path]);
            }
            if directory.is_some()
                && let Some(shell) = shell
            {
                command.arg(shell);
            }
        },
        |mut command| {
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(stderr.try_clone()?)
                .spawn()
        },
    )
}

#[derive(Debug)]
enum Request {
    Attach,
    Select(u64, Option<u64>),
    Navigate,
    Created,
    Resize(usize, usize),
    List,
    Screen(u64),
    Capture(u64, Screen),
    PendingEscape(u64, Snapshot),
    ChooseHistory(u64, Snapshot),
    History(u64, Snapshot),
    Command,
    Guard,
    Layout,
}

enum Exit {
    Closed(u64),
    Detached,
}

#[derive(Debug)]
struct AttachError(String);

impl std::fmt::Display for AttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cannot open tmux workspace: {}", self.0)
    }
}

impl std::error::Error for AttachError {}

#[derive(Default)]
struct PaneOutput {
    escape: bool,
}

impl PaneOutput {
    fn publish(&mut self, updates: &async_channel::Sender<Update>, id: u64, mut bytes: Vec<u8>) {
        for byte in &mut bytes {
            if self.escape && *byte == b'k' {
                // tmux owns window names. Map the legacy Screen title to an ignored APC string,
                // so Alacritty consumes the payload through ST instead of printing it.
                *byte = b'_';
            }
            self.escape = *byte == b'\x1b';
        }
        publish(updates, Update::Output(id, bytes));
    }
}

fn drive(
    rx: mpsc::Receiver<Incoming>,
    credit: mpsc::SyncSender<()>,
    stdin: &mut impl Write,
    updates: &async_channel::Sender<Update>,
) -> Result<Exit> {
    const MAX_IN_FLIGHT: usize = 8;
    let mut pending = VecDeque::from([Request::Attach]);
    let mut queued = VecDeque::new();
    let mut frame: Option<(Vec<u8>, Vec<Vec<u8>>)> = None;
    let mut live = HashMap::<u64, PaneOutput>::new();
    let mut known = HashSet::new();
    let mut capturing = HashMap::<u64, Option<Vec<u8>>>::new();
    let mut attached = false;
    let mut client_size_only = false;
    let mut session = None;
    let mut selection = Selection::default();
    let mut dirty = false;
    for message in rx {
        match message {
            Incoming::Detach => return Ok(Exit::Detached),
            Incoming::Eof => break,
            Incoming::ReadError(err) => return Err(err).context("Cannot read tmux control output"),
            Incoming::Request(command, request) => {
                queued.push_back((command, request));
            }
            Incoming::Line(line) => {
                let _ = credit.try_send(());
                if let Some((header, data)) = &mut frame {
                    let ok = line.strip_prefix(b"%end ") == Some(header);
                    let failed = line.strip_prefix(b"%error ") == Some(header);
                    if !ok && !failed {
                        data.push(line);
                        continue;
                    }
                    let data = std::mem::take(data);
                    frame = None;
                    let request = match pending
                        .pop_front()
                        .context("Unexpected tmux command reply")?
                    {
                        Request::ChooseHistory(id, snapshot) => {
                            let capture = Request::History(id, snapshot);
                            // if-shell replies before the selected capture command.
                            if !failed {
                                pending.push_front(capture);
                                continue;
                            }
                            capture
                        }
                        request => request,
                    };
                    if let Request::History(id, mut snapshot) = request {
                        let buffered = capturing.remove(&id).flatten().unwrap_or_default();
                        if known.contains(&id) {
                            if let Some(size) = snapshot.screen.history.take() {
                                let result = if failed {
                                    Err(anyhow!("{}", String::from_utf8_lossy(&data.join(&b'\n'))))
                                } else {
                                    size.and_then(|size| history_grid(size, data))
                                };
                                match result {
                                    Ok(grid) => {
                                        publish(updates, Update::History(id, grid));
                                        snapshot.visible.clear();
                                    }
                                    Err(err) => publish(
                                        updates,
                                        Update::Error(format!(
                                            "Cannot restore history for tmux pane %{id}: {err}"
                                        )),
                                    ),
                                }
                            }
                            let mut bytes = snapshot.screen.restore(snapshot.visible)?;
                            bytes.extend(snapshot.prefix);
                            bytes.extend(buffered);
                            live.entry(id).or_default().publish(updates, id, bytes);
                        }
                    } else if failed {
                        let reason = String::from_utf8_lossy(&data.join(&b'\n')).into_owned();
                        match request {
                            Request::Attach => return Err(AttachError(reason).into()),
                            Request::Resize(columns, rows)
                                if reason.trim() == "bad size argument" =>
                            {
                                // Older servers accept client dimensions but not @window:WxH.
                                if !pending.iter().any(|r| matches!(r, Request::Resize(..))) {
                                    client_size_only = true;
                                    queued
                                        .push_front((client_size(columns, rows), Request::Command));
                                }
                            }
                            request @ (Request::Screen(id)
                            | Request::Capture(id, _)
                            | Request::PendingEscape(id, _)) => {
                                let buffered = capturing.remove(&id).flatten().unwrap_or_default();
                                dirty = true;
                                if known.contains(&id) {
                                    publish(
                                        updates,
                                        Update::Error(format!(
                                            "Cannot restore tmux pane %{id}: {reason}"
                                        )),
                                    );
                                    let output = live.entry(id).or_default();
                                    if let Request::PendingEscape(_, snapshot) = request {
                                        output.publish(
                                            updates,
                                            id,
                                            snapshot.screen.restore(snapshot.visible)?,
                                        );
                                    }
                                    if !buffered.is_empty() {
                                        output.publish(updates, id, buffered);
                                    }
                                }
                            }
                            request => {
                                dirty |= !matches!(request, Request::List);
                                publish(
                                    updates,
                                    Update::Error(format!("tmux command failed: {reason}")),
                                );
                            }
                        }
                    } else {
                        match request {
                            Request::Attach => {
                                attached = true;
                                dirty = true;
                            }
                            Request::List => {
                                let (shared, mut windows) = windows(&data)?;
                                selection.apply(shared, &mut windows);
                                known = windows
                                    .iter()
                                    .flat_map(|w| w.panes.iter().map(|p| p.id))
                                    .collect();
                                live.retain(|pane, _| known.contains(pane));
                                for pane in windows.iter().flat_map(|w| &w.panes) {
                                    if !live.contains_key(&pane.id)
                                        && !capturing.contains_key(&pane.id)
                                    {
                                        capturing.insert(pane.id, None);
                                        // Keep the captures in one group. Older tmux does not
                                        // expand formats in -S, so choose between literal ranges.
                                        let limit = Config::default().scrolling_history;
                                        queued.push_back((
                                            format!(
                                                "display-message -p -t %{0} \"{SCREEN}\" ; \
                                                 capture-pane -p -e -C -t %{0} ; \
                                                 capture-pane -p -P -C -t %{0} ; \
                                                 if-shell -F -t %{0} '#{{alternate_on}}' \
                                                 'capture-pane -p -e -C -J -S 0 -t %{0}' \
                                                 'capture-pane -p -e -C -J -S -{limit} -t %{0}'",
                                                pane.id,
                                            ),
                                            Request::Screen(pane.id),
                                        ));
                                    }
                                }
                                publish(updates, Update::Windows(windows));
                            }
                            Request::Select(window, pane) => {
                                selection.select(window, pane);
                                dirty = true;
                            }
                            Request::Navigate => pending.push_front(Request::Created),
                            Request::Created => {
                                let [line] = data.as_slice() else {
                                    bail!("Missing tmux selection");
                                };
                                let (window, pane) = std::str::from_utf8(line)?
                                    .split_once(' ')
                                    .context("Invalid tmux selection")?;
                                selection
                                    .select(prefixed(window, '@')?, Some(prefixed(pane, '%')?));
                                dirty = true;
                            }
                            Request::Screen(id) => {
                                // Earlier output is already represented by this atomic command group.
                                capturing.insert(id, Some(Vec::new()));
                                pending.push_front(Request::Capture(id, Screen::parse(&data)?))
                            }
                            Request::Capture(id, screen) => {
                                pending.push_front(Request::PendingEscape(
                                    id,
                                    Snapshot {
                                        screen,
                                        visible: data,
                                        prefix: Vec::new(),
                                    },
                                ));
                            }
                            Request::PendingEscape(id, mut snapshot) => {
                                if known.contains(&id) {
                                    // Resume the terminal parser where live output will pick up.
                                    let prefix = match data.as_slice() {
                                        [line] => unescape(line),
                                        _ => Err(anyhow::anyhow!("Invalid pending escape record")),
                                    };
                                    match prefix {
                                        Ok(bytes) => snapshot.prefix = bytes,
                                        Err(err) => publish(
                                            updates,
                                            Update::Error(format!(
                                                "Cannot restore pending escape for tmux pane %{id}: {err}"
                                            )),
                                        ),
                                    }
                                }
                                pending.push_front(Request::ChooseHistory(id, snapshot));
                            }
                            Request::ChooseHistory(..) | Request::History(..) => unreachable!(),
                            Request::Guard => pending.push_front(Request::Layout),
                            Request::Layout if !data.is_empty() => publish(
                                updates,
                                Update::Error(
                                    String::from_utf8_lossy(&data.join(&b'\n')).into_owned(),
                                ),
                            ),
                            Request::Command | Request::Resize(..) | Request::Layout => (),
                        }
                    }
                } else if let Some(header) = line.strip_prefix(b"%begin ") {
                    frame = Some((header.to_vec(), Vec::new()));
                } else if let Some(output) = line.strip_prefix(b"%output ") {
                    let (id, bytes) = output
                        .split_at_checked(
                            output
                                .iter()
                                .position(|&b| b == b' ')
                                .context("Malformed tmux output")?,
                        )
                        .context("Malformed tmux output")?;
                    let id = prefixed(std::str::from_utf8(id)?, '%')?;
                    if let Some(output) = live.get_mut(&id) {
                        output.publish(updates, id, unescape(&bytes[1..])?);
                    } else if let Some(Some(buffer)) = capturing.get_mut(&id) {
                        buffer.extend(unescape(&bytes[1..])?);
                    }
                } else if let Some(record) = line.strip_prefix(b"%subscription-changed fterm-cwd ")
                {
                    if let Ok(record) = std::str::from_utf8(record)
                        && let Some((fields, path)) = record.split_once(" : ")
                        && let Some(pane) = fields.split_ascii_whitespace().nth(3)
                        && let Ok(id) = prefixed(pane, '%')
                        && known.contains(&id)
                    {
                        publish(updates, Update::Directory(id, path.into()));
                    }
                } else if let Some(record) = line
                    .strip_prefix(b"%session-changed ")
                    .or_else(|| line.strip_prefix(b"%session-renamed "))
                {
                    let (id, name) = session_record(std::str::from_utf8(record)?)?;
                    if line.starts_with(b"%session-changed ") || session == Some(id) {
                        session = Some(id);
                        publish(updates, Update::Session(id, name));
                        dirty = true;
                    }
                } else if line == b"%exit" {
                    return Ok(Exit::Closed(
                        session.context("tmux disconnected before attaching")?,
                    ));
                } else if let Some(reason) = line.strip_prefix(b"%exit ") {
                    bail!("tmux disconnected: {}", String::from_utf8_lossy(reason));
                } else {
                    let event = line.split(|&b| b == b' ').next().unwrap_or_default();
                    dirty |= matches!(
                        event,
                        b"%session-window-changed"
                            | b"%window-add"
                            | b"%window-renamed"
                            | b"%window-close"
                            | b"%unlinked-window-close"
                            | b"%window-pane-changed"
                            | b"%layout-change"
                            | b"%pane-mode-changed"
                    );
                }
            }
        }
        if attached
            && dirty
            && !pending.iter().any(|r| matches!(r, Request::List))
            && !queued.iter().any(|(_, r)| matches!(r, Request::List))
        {
            let title = literal_format("window_name");
            queued.push_front((
                format!("list-panes -s -F '{PANE_FIELDS}|{title}'"),
                Request::List,
            ));
            dirty = false;
        }
        while attached && pending.len() < MAX_IN_FLIGHT {
            let Some((command, request)) = queued.pop_front() else {
                break;
            };
            let (command, request) = match request {
                Request::Resize(columns, rows) if client_size_only => {
                    (client_size(columns, rows), Request::Command)
                }
                _ => (command, request),
            };
            writeln!(stdin, "{command}").context("Cannot send tmux command")?;
            pending.push_back(request);
        }
    }
    bail!("tmux control connection closed unexpectedly")
}

fn client_size(columns: usize, rows: usize) -> String {
    format!("refresh-client -C {columns},{rows}")
}

fn publish(updates: &async_channel::Sender<Update>, update: Update) {
    let _ = updates.send_blocking(update);
}

fn prefixed(value: &str, prefix: char) -> Result<u64> {
    Ok(value
        .strip_prefix(prefix)
        .context("Invalid tmux ID")?
        .parse()?)
}

fn unescape(mut bytes: &[u8]) -> Result<Vec<u8>> {
    let mut decoded = Vec::with_capacity(bytes.len());
    while let Some((&byte, rest)) = bytes.split_first() {
        bytes = rest;
        if byte == b'\\' {
            if let Some(rest) = bytes.strip_prefix(b"\\") {
                decoded.push(b'\\');
                bytes = rest;
                continue;
            }
            let octal = bytes
                .first_chunk::<3>()
                .context("Truncated tmux octal escape")?;
            ensure!(
                octal[0] <= b'3' && octal.iter().all(|&b| (b'0'..=b'7').contains(&b)),
                "Invalid tmux octal escape"
            );
            decoded.push((octal[0] - b'0') * 64 + (octal[1] - b'0') * 8 + (octal[2] - b'0'));
            bytes = &bytes[3..];
        } else {
            decoded.push(byte);
        }
    }
    Ok(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn reconnect_mid_title_sequence_does_not_print_the_title_as_prompt_text() {
        reconnect_mid_title_sequence(r"\033]0;", r"user@short:~\007", Some("user@short:~"));
    }

    #[test]
    fn reconnect_mid_screen_title_does_not_print_the_title_as_prompt_text() {
        reconnect_mid_title_sequence(r"\033k", r"user@short:~\033\\", None);
        reconnect_mid_title_sequence(r"\033", r"kuser@short:~\033\\", None);
    }

    fn reconnect_mid_title_sequence(start: &str, rest: &str, expected_title: Option<&str>) {
        use alacritty_terminal::vte::ansi::{Handler, Processor};

        #[derive(Default)]
        struct Display {
            text: String,
            title: Option<String>,
        }
        impl Handler for Display {
            fn input(&mut self, c: char) {
                self.text.push(c);
            }

            fn set_title(&mut self, title: Option<String>) {
                self.title = title;
            }
        }

        if with_binary(|binary| Command::new(binary).arg("-V").output()).is_err() {
            eprintln!("Skipping split OSC test: tmux not installed");
            return;
        }
        let socket = Socket::new();
        let shell = format!(
            "stty -echo; printf '{start}'; read answer; printf '{rest}[user@host ~]$ '; exec sleep 120"
        );
        socket.run(&["new-session", "-d", "-s", "dev", &shell]);
        let pending = format!("{start}\n");
        eventually(|| (socket.run(&["capture-pane", "-pPC", "-t", "%0"]) == pending).then_some(()));
        let (client, updates) = Client::start(&socket.0, Target::Restore("dev".into()), None, None);
        let first = until(&updates, |update| match update {
            Update::Output(0, data) => Some(data),
            _ => None,
        });
        let mut parser = Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new();
        let mut display = Display::default();
        parser.advance(&mut display, &first);
        client.commands().input(0, b"\r").unwrap();
        until(&updates, |update| match update {
            Update::Output(0, data) => {
                parser.advance(&mut display, &data);
                display.text.ends_with("[user@host ~]$ ").then_some(())
            }
            _ => None,
        });
        assert_eq!(display.text, "[user@host ~]$ ");
        assert_eq!(display.title.as_deref(), expected_title);
    }

    #[test]
    fn session_order_is_discovered_from_tmux_without_renaming() {
        if with_binary(|binary| Command::new(binary).arg("-V").output()).is_err() {
            eprintln!("Skipping real session-order test: tmux not installed");
            return;
        }
        let socket = Socket::new();
        socket.run(&["new-session", "-d", "-s", "alpha"]);
        socket.run(&["new-session", "-d", "-s", "beta 中文"]);
        let initial = list_sessions(&socket.0, None).unwrap();
        move_session(&socket.0, None, initial[1].0, initial[0].0).unwrap();
        socket.run(&["new-session", "-d", "-s", "aardvark"]);
        let discovered = list_sessions(&socket.0, None).unwrap();
        assert_eq!(&discovered[..2], &[initial[1].clone(), initial[0].clone()]);
        assert_eq!(discovered[2].1, "aardvark");
        assert_eq!(
            socket
                .run(&[
                    "show-options",
                    "-v",
                    "-t",
                    &format!("${}", initial[1].0),
                    SESSION_ORDER,
                ])
                .trim(),
            "0"
        );
    }

    #[test]
    fn connection_failure_reports_tmux_stderr() {
        if with_binary(|binary| Command::new(binary).arg("-V").output()).is_err() {
            eprintln!("Skipping real control-mode test: tmux not installed");
            return;
        }
        let (_client, updates) =
            Client::start(&"a".repeat(512), Target::Create("dev".into()), None, None);
        let message = eventually(|| match updates.try_recv().ok()? {
            Update::Disconnected(message) => Some(message),
            _ => None,
        });
        assert!(message.contains("tmux client stderr:"), "{message}");
        assert!(message.contains("too long"), "{message}");
    }

    #[test]
    fn local_restore_with_no_sessions_does_not_create_one() {
        if with_binary(|binary| Command::new(binary).arg("-V").output()).is_err() {
            eprintln!("Skipping real control-mode test: tmux not installed");
            return;
        }
        let socket = Socket::new();
        let assert_empty_restore = || {
            let (_client, updates) =
                Client::start(&socket.0, Target::Restore("dev".into()), None, None);
            until(&updates, |update| {
                assert!(matches!(update, Update::RestoreUnavailable), "{update:?}");
                Some(())
            });
            assert!(list_sessions(&socket.0, None).unwrap().is_empty());
        };
        assert_empty_restore();

        socket.run(&["new-session", "-d", "-s", "dev", "/bin/cat"]);
        socket.run(&["set-option", "-s", "exit-empty", "off"]);
        socket.run(&["kill-session", "-t", "=dev"]);
        assert_empty_restore();
    }

    #[test]
    fn new_window_before_first_layout_targets_the_attached_session() {
        if with_binary(|binary| Command::new(binary).arg("-V").output()).is_err() {
            eprintln!("Skipping real control-mode test: tmux not installed");
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let home_path = home.path().canonicalize().unwrap();
        let name = "work '\" #{pane_id} $HOME ${HOME} $- \\;";
        let updated = home_path.join(name);
        std::fs::create_dir(&updated).unwrap();
        let socket = Socket::new();
        socket.run(&["new-session", "-d", "-s", "other"]);
        socket.run(&["new-session", "-d", "-s", "dev", "-c", "/", "cat"]);
        socket.run(&[
            "set-environment",
            "-t",
            "=dev",
            "HOME",
            home_path.to_str().unwrap(),
        ]);
        let (client, updates) = Client::start(&socket.0, Target::Restore("dev".into()), None, None);
        client
            .commands()
            .create(format!(
                "{} cat",
                new_window(None, Some("early window"), Some(&format!("~/{name}")))
            ))
            .unwrap();
        let windows = layout_when(&updates, |windows| windows.len() == 2);
        let active = windows.iter().find(|window| window.active).unwrap();
        assert_eq!(active.title.text, "early window");
        assert_eq!(
            decode_literal(&socket.run(&[
                "list-windows",
                "-t",
                "=dev",
                "-F",
                &literal_format("pane_current_path"),
            ])),
            format!("/\n{}\n", updated.display())
        );
        assert_eq!(
            socket
                .run(&["list-windows", "-t", "=other", "-F", "#{window_id}"])
                .lines()
                .count(),
            1
        );
    }

    fn replay_capture(prefix: &[&str]) -> (String, Vec<String>) {
        replay_history(
            prefix,
            "13|2|0||1|0||0|1|0|0|0|1|",
            &["%end 6", "%begin 7", "%end 7"],
        )
    }

    fn replay_history(prefix: &[&str], screen: &str, history: &[&str]) -> (String, Vec<String>) {
        let (tx, rx) = mpsc::channel();
        for line in [
            "%begin 1",
            "%end 1",
            "%begin 2",
            "@0 1 %0 1 fc5d,80x8,0,0,0 80 8 2632 1 1|sh",
            "%end 2",
            r"%output %0 \033]0;pi@host:~\007[pi@host ~]$ ",
            "%begin 3",
            screen,
            "%end 3",
            "%begin 4",
            "0 jobs",
            "",
            "[pi@host ~]$",
            "",
            "",
            "",
            "",
            "",
            "%end 4",
            "%begin 5",
        ]
        .into_iter()
        .chain(prefix.iter().copied())
        .chain(["%end 5", "%output %0 pwd", "%begin 6"])
        .chain(history.iter().copied())
        {
            tx.send(Incoming::Line(line.as_bytes().to_vec())).unwrap();
        }
        tx.send(Incoming::Detach).unwrap();
        let (updates, events) = async_channel::unbounded();
        let mut input = Vec::new();
        drive(rx, mpsc::sync_channel(1).0, &mut input, &updates).unwrap();
        let input = String::from_utf8(input).unwrap();
        assert!(!input.contains(" -L "));
        let starts: Vec<_> = input
            .split("capture-pane -p -e -C -J -S ")
            .skip(1)
            .map(|command| {
                command
                    .split_ascii_whitespace()
                    .next()
                    .unwrap()
                    .parse::<i32>()
            })
            .collect();
        assert!(matches!(starts.as_slice(), [Ok(0), Ok(start)] if *start < 0));
        let mut bytes = Vec::new();
        let mut errors = Vec::new();
        while let Ok(event) = events.try_recv() {
            match event {
                Update::Output(0, data) => bytes.extend(data),
                Update::Error(error) => errors.push(error),
                _ => (),
            }
        }
        (String::from_utf8(bytes).unwrap(), errors)
    }

    #[test]
    fn malformed_pending_escape_keeps_snapshot_and_live_output() {
        let (expected, _) = replay_capture(&[""]);
        for prefix in [&[][..], &["a", "b"], &[r"\033]0;\12"], &[r"\999"]] {
            let (text, errors) = replay_capture(prefix);
            assert_eq!(text, expected);
            assert!(text.ends_with("pwd"));
            assert_eq!(errors.len(), 1);
            assert!(errors[0].contains("pane %0"));
        }
    }

    #[test]
    fn legacy_capture_preserves_rows_and_known_modes_without_replaying_the_prompt() {
        let (text, errors) = replay_capture(&[""]);
        assert!(errors.is_empty());
        assert!(text.contains("\x1b[1;1H\x1b[0m0 jobs"));
        assert!(text.contains("\x1b[3;1H\x1b[0m[pi@host ~]$"));
        assert_eq!(text.matches("pi@host").count(), 1);
        assert!(text.contains("\x1b[3;14H"));
        assert!(text.contains("\x1b[?2004h"));
        assert!(text.contains("\x1b[?1006h"));
        assert!(!text.contains("\x1b[?25"));
        assert!(!text.contains("\x1b[?1005"));
        assert!(text.ends_with("pwd"));
    }

    #[test]
    fn failed_history_keeps_visible_pending_and_buffered_bytes() {
        let (expected, _) = replay_capture(&[r"\033]0;"]);
        for history in [
            &["Cannot select capture range", "%error 6"][..],
            &["%end 6", "%begin 7", "unsupported", "%error 7"],
            &["%end 6", "%begin 7", r"\999", "%end 7"],
            &["%end 6", "%begin 7", "short", "%end 7"],
        ] {
            let (bytes, errors) =
                replay_history(&[r"\033]0;"], "13|2|0||1|0||0|1|0|0|0|1||80|8|5", history);
            assert_eq!(bytes, expected);
            assert!(bytes.ends_with("\x1b]0;pwd"));
            assert_eq!(errors.len(), 1);
            assert!(errors[0].contains("history for tmux pane %0"));
        }
    }

    #[test]
    fn history_preserves_wrapping_styles_blanks_and_caps_scrollback() {
        use alacritty_terminal::{
            grid::Dimensions,
            index::{Column, Line},
            term::cell::Flags,
        };
        let size = crate::GridSize(6, 2, [8, 16]);
        let mut lines = vec![b"old".to_vec(); Config::default().scrolling_history + 1];
        lines.extend([
            r"\033[1;4m中文abnext".as_bytes().to_vec(),
            vec![],
            b"end".to_vec(),
        ]);
        let grid = history_grid(size, lines).unwrap();
        assert_eq!(grid.history_size(), Config::default().scrolling_history);
        assert_eq!(grid.display_offset(), 0);
        assert_eq!(grid[Line(-2)][Column(0)].c, '中');
        assert!(
            grid[Line(-2)][Column(0)]
                .flags
                .contains(Flags::BOLD | Flags::UNDERLINE)
        );
        assert!(grid[Line(-2)][Column(5)].flags.contains(Flags::WRAPLINE));
        assert_eq!(grid[Line(-1)][Column(0)].c, 'n');
        assert_eq!(grid[Line(0)][Column(0)].c, ' ');
        assert_eq!(grid[Line(1)][Column(0)].c, 'e');
        assert!(history_grid(size, vec![br"\999".to_vec()]).is_err());
        let alt = Screen::parse(&[b"0|0|1||1|0||0|1|0|0|0|1||6|2|99".to_vec()]).unwrap();
        assert!(alt.history.is_none());
    }

    #[test]
    fn real_history_reconnect_has_no_duplicate_visible_rows() {
        use alacritty_terminal::{grid::Dimensions, index::Line};
        if with_binary(|binary| Command::new(binary).arg("-V").output()).is_err() {
            return;
        }
        let socket = Socket::new();
        socket.run(&["new-session", "-d", "-s", "hist", "exec sleep 120"]);
        socket.run(&["set-option", "-t", "hist", "history-limit", "5000"]);
        socket.run(&[
            "new-window",
            "-d",
            "-t",
            "hist",
            "seq 1 5100; exec sleep 120",
        ]);
        eventually(|| {
            socket
                .run(&["capture-pane", "-p", "-t", "%1"])
                .contains("5100")
                .then_some(())
        });
        for _ in 0..2 {
            let (client, updates) =
                Client::connect(&socket.0, Target::Restore("hist".into()), None);
            let grid = until(&updates, |update| match update {
                Update::History(1, grid) => Some(grid),
                _ => None,
            });
            let expected = socket.run(&["capture-pane", "-p", "-S", "-10000", "-t", "%1"]);
            assert!(grid.history_size() > 4000 && grid.history_size() <= 5000);
            assert_eq!(expected.lines().count(), grid.total_lines());
            for (i, line) in expected.lines().enumerate() {
                let row = &grid[Line(i as i32 - grid.history_size() as i32)];
                let text: String = row[..].iter().map(|cell| cell.c).collect();
                assert_eq!(text.trim_end(), line);
            }
            drop(client);
            eventually(|| socket.run(&["list-clients"]).is_empty().then_some(()));
        }
    }

    #[test]
    fn rejected_window_size_retries_once_and_remembers_client_sizing() {
        let (tx, rx) = mpsc::channel();
        let commands = Commands(tx.clone());
        let reply = |body: &[&str]| {
            for line in body {
                tx.send(Incoming::Line(line.as_bytes().to_vec())).unwrap();
            }
        };
        reply(&["%begin 1", "%end 1", "%begin 2", "%end 2"]);
        commands.resize_viewport(7, 90, 30).unwrap();
        commands.resize_viewport(7, 100, 32).unwrap();
        reply(&["%begin 3", "bad size argument", "%error 3"]);
        reply(&["%begin 4", "bad size argument", "%error 4"]);
        reply(&["%begin 5", "%end 5"]);
        commands.resize_viewport(8, 120, 40).unwrap();
        reply(&["%begin 6", "bad size argument", "%error 6"]);
        tx.send(Incoming::Detach).unwrap();

        let (updates, events) = async_channel::unbounded();
        let mut input = Vec::new();
        drive(rx, mpsc::sync_channel(1).0, &mut input, &updates).unwrap();
        let input = String::from_utf8(input).unwrap();
        assert_eq!(
            input
                .lines()
                .filter(|line| line.starts_with("refresh-client"))
                .collect::<Vec<_>>(),
            [
                "refresh-client -C @7:90x30",
                "refresh-client -C @7:100x32",
                "refresh-client -C 100,32",
                "refresh-client -C 120,40"
            ]
        );
        let errors: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|event| match event {
                Update::Error(err) => Some(err),
                _ => None,
            })
            .collect();
        assert_eq!(errors, ["tmux command failed: bad size argument"]);
    }

    #[test]
    fn only_first_spaced_separator_groups_a_window() {
        assert_eq!(
            split_title("支付 :: API :: 日志"),
            (Some("支付"), "API :: 日志")
        );
        for name in [
            "模块::函数",
            "支付 ::",
            " :: API",
            "支付 :: ",
            "a:: b",
            "/tmp/foo",
        ] {
            assert_eq!(split_title(name), (None, name));
        }
    }

    struct Socket(String);

    impl Socket {
        fn new() -> Self {
            Self(format!("fterm-test-{}", uuid::Uuid::new_v4().simple()))
        }

        fn run(&self, args: &[&str]) -> String {
            let output =
                with_binary(|binary| command(binary, &self.0).args(args).output()).unwrap();
            assert!(
                output.status.success(),
                "tmux {args:?}: {}",
                String::from_utf8_lossy(&output.stderr),
            );
            String::from_utf8(output.stdout).unwrap()
        }
    }

    impl Drop for Socket {
        fn drop(&mut self) {
            let _ = with_binary(|binary| command(binary, &self.0).arg("kill-server").output());
        }
    }

    fn eventually<T>(mut check: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(value) = check() {
                return value;
            }
            assert!(Instant::now() < deadline, "timed out waiting for tmux");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn until<T>(
        updates: &async_channel::Receiver<Update>,
        mut check: impl FnMut(Update) -> Option<T>,
    ) -> T {
        eventually(|| {
            while let Ok(update) = updates.try_recv() {
                match update {
                    Update::Error(err) | Update::Disconnected(err) => panic!("{err}"),
                    other => {
                        if let Some(result) = check(other) {
                            return Some(result);
                        }
                    }
                }
            }
            None
        })
    }

    fn layout_when(
        updates: &async_channel::Receiver<Update>,
        check: impl Fn(&[Window]) -> bool,
    ) -> Vec<Window> {
        until(updates, |update| match update {
            Update::Windows(windows) if check(&windows) => Some(windows),
            _ => None,
        })
    }

    #[test]
    fn only_missing_executables_allow_automatic_fallback() {
        let missing = with_binary::<()>(|_| Err(ErrorKind::NotFound.into())).unwrap_err();
        assert!(missing.is::<MissingTmux>());
        for kind in [ErrorKind::PermissionDenied, ErrorKind::InvalidData] {
            let failure = with_binary::<()>(|_| Err(kind.into())).unwrap_err();
            assert!(!failure.is::<MissingTmux>());
            assert_eq!(
                failure.downcast_ref::<std::io::Error>().unwrap().kind(),
                kind
            );
        }
    }

    #[test]
    fn managed_session_ignores_name_collisions_and_reconnects_without_extra_windows() {
        if with_binary(|binary| Command::new(binary).arg("-V").output()).is_err() {
            return;
        }
        let socket = Socket::new();
        assert!(discover(&socket.0, None).unwrap().entries.is_empty());
        socket.run(&["new-session", "-d", "-s", "fterm-main"]);
        let sessions = discover(&socket.0, None).unwrap();
        assert_eq!(sessions.managed, None);
        let target = sessions.new_target(Some("API".into()));
        let (client, updates) = Client::connect(&socket.0, target, Some("exec /bin/sh -l"));
        let windows = layout_when(&updates, |windows| windows.len() == 1);
        let id = discover(&socket.0, None).unwrap().managed.unwrap();
        let session = format!("${id}");
        assert_eq!(
            socket
                .run(&["list-windows", "-t", &session, "-F", "#{window_name}"])
                .trim(),
            "API"
        );
        socket.run(&["rename-session", "-t", &session, "renamed"]);
        drop(client);
        let sessions = discover(&socket.0, None).unwrap();
        assert_eq!(sessions.entries.len(), 2);
        assert!(matches!(sessions.new_target(None), Target::Attach(found) if found == id));
        let (_client, updates) =
            Client::start(&socket.0, Target::Restore("renamed".into()), None, None);
        let restored = layout_when(&updates, |windows| windows.len() == 1);
        assert_eq!(restored[0].panes[0].id, windows[0].panes[0].id);
    }

    #[test]
    fn only_the_leading_tilde_expands_in_the_tmux_server_environment() {
        assert_eq!(session_directory(None), "#{HOME}");
        assert_eq!(session_directory(Some("~")), "#{HOME}");
        assert_eq!(
            session_directory(Some("~/项目 #{pid}")),
            "#{HOME}/项目 ##{pid}"
        );
        assert_eq!(session_directory(Some("/~/$HOME")), "/~/$HOME");
    }

    #[test]
    fn new_session_uses_literal_directory_and_cli_reopen_ignores_default() {
        if with_binary(|binary| Command::new(binary).arg("-V").output()).is_err() {
            eprintln!("Skipping real control-mode test: tmux not installed");
            return;
        }
        let root = tempfile::tempdir_in(".").unwrap();
        let path = root
            .path()
            .canonicalize()
            .unwrap()
            .join("项目 '\" #{pid} $(pwd);");
        std::fs::create_dir(&path).unwrap();
        let socket = Socket::new();
        let (client, updates) = Client::start(
            &socket.0,
            Target::Create("dev".into()),
            None,
            Some(path.display().to_string()),
        );
        let initial = layout_when(&updates, |windows| windows.len() == 1);
        assert_eq!(
            socket.run(&["display-message", "-p", "#{pane_current_path}"]),
            format!("{}\n", path.display()),
        );
        drop(client);
        let (_client, updates) = Client::start(
            &socket.0,
            Target::Open("dev".into()),
            None,
            Some(path.join("missing").display().to_string()),
        );
        let reopened = layout_when(&updates, |windows| windows.len() == 1);
        assert_eq!(reopened[0].panes[0].pid, initial[0].panes[0].pid);
        assert_eq!(
            socket.run(&["display-message", "-p", "#{session_path}"]),
            format!("{}\n", path.display()),
        );
    }

    #[test]
    fn workspace_sockets_isolate_identical_session_and_pane_ids() {
        if with_binary(|binary| Command::new(binary).arg("-V").output()).is_err() {
            eprintln!("Skipping real control-mode test: tmux not installed");
            return;
        }
        let a = Socket::new();
        let b = Socket::new();
        let (_first, left) = Client::start(&a.0, Target::Create("dev".into()), None, None);
        let (_second, right) = Client::start(&b.0, Target::Create("dev".into()), None, None);
        let left = layout_when(&left, |windows| windows.len() == 1);
        let right = layout_when(&right, |windows| windows.len() == 1);
        assert_eq!(left[0].panes[0].id, right[0].panes[0].id);
        assert_ne!(left[0].panes[0].pid, right[0].panes[0].pid);
        a.run(&["rename-session", "-t", "=dev", "renamed"]);
        assert_eq!(list_sessions(&a.0, None).unwrap()[0].1, "renamed");
        assert_eq!(list_sessions(&b.0, None).unwrap()[0].1, "dev");
    }

    #[test]
    fn named_sessions_are_isolated_and_reconnect_by_id_after_rename() {
        if with_binary(|binary| Command::new(binary).arg("-V").output()).is_err() {
            eprintln!("Skipping real control-mode test: tmux not installed");
            return;
        }
        let socket = Socket::new();
        assert!(list_sessions(&socket.0, None).unwrap().is_empty());
        let (_first, a) = Client::connect(&socket.0, Target::Open(DEFAULT_SESSION.into()), None);
        let original = layout_when(&a, |windows| windows.len() == 1);
        let name = "项目 #{pid};";
        let (second, b) = Client::connect(&socket.0, Target::Create(name.into()), None);
        let other = layout_when(&b, |windows| windows.len() == 1);
        assert_ne!(original[0].id, other[0].id);
        let sessions = list_sessions(&socket.0, None).unwrap();
        assert_eq!(sessions.len(), 2);
        let (id, _) = sessions.iter().find(|(_, n)| n == name).unwrap();
        let target = format!("${id}");
        let (_duplicate, duplicate) = Client::connect(&socket.0, Target::Create(name.into()), None);
        eventually(|| match duplicate.try_recv() {
            Ok(Update::Disconnected(reason)) => {
                assert!(reason.contains("duplicate session"), "{reason}");
                Some(())
            }
            Ok(other) => panic!("unexpected duplicate session: {other:?}"),
            Err(_) => None,
        });
        socket.run(&["rename-session", "-t", &target, "renamed"]);
        until(&b, |update| {
            matches!(update, Update::Session(_, n) if n == "renamed").then_some(())
        });
        drop(second);
        let (_second, b) = Client::connect(&socket.0, Target::Attach(*id), None);
        let restored = layout_when(&b, |windows| windows.len() == 1);
        assert_eq!(restored[0].panes[0].pid, other[0].panes[0].pid);
        socket.run(&["kill-session", "-t", &target]);
        until(&b, |update| matches!(update, Update::Ended).then_some(()));
        socket.run(&["split-window", "-t", "=fterm:"]);
        let remaining = layout_when(&a, |windows| windows[0].panes.len() == 2);
        assert_eq!(remaining[0].id, original[0].id);
        assert_eq!(remaining[0].panes[0].pid, original[0].panes[0].pid);
    }

    #[test]
    fn managed_clients_keep_local_focus_across_shared_layout_changes() {
        if with_binary(|binary| Command::new(binary).arg("-V").output()).is_err() {
            eprintln!("Skipping real control-mode test: tmux not installed");
            return;
        }
        let socket = Socket::new();
        let cwd = std::env::current_dir().unwrap();
        socket.run(&[
            "new-session",
            "-d",
            "-s",
            "dev",
            "-e",
            &format!("{MANAGED_SOCKET}={}", socket.0),
            "-c",
            cwd.to_str().unwrap(),
            "sleep 120",
        ]);
        let attach = || Client::start(&socket.0, Target::Restore("dev".into()), None, None);
        let (first, a) = attach();
        layout_when(&a, |w| w.len() == 1);
        let (second, b) = attach();
        layout_when(&b, |w| w.len() == 1);
        second
            .commands()
            .create("split-window -h -t %0 -c / -P -F '#{window_id} #{pane_id}' 'cat'".into())
            .unwrap();
        let split = layout_when(&a, |w| w[0].panes.len() == 2);
        assert_eq!(split[0].focused, 0);
        layout_when(&b, |w| w[0].focused == 1);

        first
            .commands()
            .create(format!(
                "{} 'cat'",
                new_window(Some((0, 0)), Some("local"), None)
            ))
            .unwrap();
        let added = layout_when(&a, |w| w.len() == 2 && w[1].active);
        assert_eq!(added[0].focused, 0);
        let other = layout_when(&b, |w| w.len() == 2);
        assert!(other[0].active);
        assert_eq!(other[0].focused, 1);
        assert_eq!(
            socket
                .run(&["display-message", "-p", "-t", "%2", "#{pane_current_path}"])
                .trim(),
            cwd.to_str().unwrap(),
        );
        first
            .commands()
            .input(added[1].focused, b"first\r")
            .unwrap();
        second
            .commands()
            .input(other[0].focused, b"second\r")
            .unwrap();
        for (pane, expected, unexpected) in [("%1", "second", "first"), ("%2", "first", "second")] {
            let text = eventually(|| {
                let text = socket.run(&["capture-pane", "-p", "-t", pane]);
                text.contains(expected).then_some(text)
            });
            assert!(!text.contains(unexpected));
        }

        second.commands().navigate(0, 1, "-L").unwrap();
        let navigated = layout_when(&b, |w| w[0].focused == 0);
        assert!(navigated[0].active);
        second.commands().select(0, Some(1)).unwrap();
        layout_when(&b, |w| w[0].focused == 1);
        first.commands().select(0, None).unwrap();
        let selected = layout_when(&a, |w| w[0].active);
        assert_eq!(selected[0].focused, 0);
        socket.run(&["kill-window", "-t", "@1"]);
        assert!(layout_when(&a, |w| w.len() == 1)[0].active);
        assert!(layout_when(&b, |w| w.len() == 1)[0].active);
        drop(second);
        eventually(|| {
            (socket
                .run(&["display-message", "-p", "#{session_attached}"])
                .trim()
                == "1")
                .then_some(())
        });
        socket.run(&["select-pane", "-t", "%0"]);
        socket.run(&["rename-window", "-t", "@0", "solo"]);
        layout_when(&a, |w| w[0].title.text == "solo" && w[0].focused == 0);
        socket.run(&["select-pane", "-t", "%1"]);
        layout_when(&a, |w| w[0].focused == 1);
    }

    #[test]
    fn control_stream_tracks_windows_resizes_and_recovers_running_panes() {
        if with_binary(|binary| Command::new(binary).arg("-V").output()).is_err() {
            eprintln!("Skipping real control-mode test: tmux not installed");
            return;
        }
        let socket = Socket::new();
        let (client, updates) = Client::connect(
            &socket.0,
            Target::Open(DEFAULT_SESSION.into()),
            Some(
                "stty raw -echo; printf '\\033[31mvisible %s\\n' '\\screen'; od -An -v -tx1 -N 6 | awk '{$1 = $1; print}'; exec sleep 120",
            ),
        );
        let commands = client.commands();
        let original = layout_when(&updates, |windows| windows.len() == 1);
        let first_window = original[0].id;
        let first_pane = original[0].focused;
        let pid = original[0].panes[0].pid;
        let mut received = Vec::new();
        until(&updates, |update| match update {
            Update::Output(id, data) if id == first_pane => {
                received.extend(data);
                received
                    .windows(b"visible \\screen".len())
                    .any(|window| window == b"visible \\screen")
                    .then_some(())
            }
            _ => None,
        });

        let title = r#"项目 | "'A'" $HOME ${HOME} $- #{pid};"#;
        commands
            .send(format!(
                "new-window -a -t @{first_window} -n {}",
                window_name_arg(title)
            ))
            .unwrap();
        let windows = layout_when(&updates, |windows| windows.len() == 2 && !windows[0].active);
        assert_eq!(windows[1].title.text, title);
        assert!(!windows[1].title.automatic);
        let id = windows[1].id;
        let pane = windows[1].focused;
        commands.resize_viewport(id, 100, 32).unwrap();
        layout_when(&updates, |windows| windows[1].layout.size == [100, 32]);
        commands
            .send(format!("split-window -h -t %{pane}"))
            .unwrap();
        let windows = layout_when(&updates, |windows| windows[1].panes.len() == 2);
        let other = windows[1].focused;
        assert_ne!(other, pane);
        socket.run(&["split-window", "-d", "-v", "-t", &format!("%{pane}")]);
        let windows = layout_when(&updates, |windows| windows[1].panes.len() == 3);
        let mut new_layout = windows[1].layout.clone();
        assert!(new_layout.move_divider(&[], 0, Some(0.7)));
        commands
            .resize_layout(id, &windows[1].encoded, &new_layout)
            .unwrap();
        let resized = layout_when(&updates, |windows| {
            windows[1].encoded == new_layout.encode()
        });
        assert!(
            resized[1]
                .panes
                .iter()
                .find(|p| p.id == pane)
                .unwrap()
                .width
                > 60
        );
        assert!(
            resized[1]
                .panes
                .iter()
                .find(|p| p.id == other)
                .unwrap()
                .width
                < 40
        );

        commands.input(first_pane, b"\0\x1b\xe4\xb8\xad\r").unwrap();
        let mut received = Vec::new();
        until(&updates, |update| match update {
            Update::Output(id, data) if id == first_pane => {
                received.extend(data);
                received
                    .windows(b"00 1b e4 b8 ad 0d".len())
                    .any(|window| window == b"00 1b e4 b8 ad 0d")
                    .then_some(())
            }
            _ => None,
        });

        drop(client);
        eventually(|| socket.run(&["list-clients"]).is_empty().then_some(()));
        let (client, updates) =
            Client::connect(&socket.0, Target::Open(DEFAULT_SESSION.into()), None);
        let restored = layout_when(&updates, |windows| windows.len() == 2);
        assert_eq!(restored[0].panes[0].pid, pid);
        assert_eq!(restored[1].title.text, title);
        assert_eq!(restored[1].encoded, resized[1].encoded);
        until(&updates, |update| match update {
            Update::Output(id, data) if id == first_pane => {
                assert!(
                    data.windows(b"visible \\screen".len())
                        .any(|window| window == b"visible \\screen")
                );
                assert!(
                    data.windows(b"00 1b e4 b8 ad 0d".len())
                        .any(|window| window == b"00 1b e4 b8 ad 0d")
                );
                Some(())
            }
            _ => None,
        });

        client
            .commands()
            .send(format!("kill-pane -t %{other}"))
            .unwrap();
        let remaining = layout_when(&updates, |windows| windows[1].panes.len() == 2);
        assert!(remaining[1].panes.iter().all(|pane| pane.id != other));
        assert_eq!(remaining[0].panes[0].pid, pid);
        // Keep the socket available for the client's final session check.
        socket.run(&["set-option", "-s", "exit-empty", "off"]);
        socket.run(&["kill-session", "-t", "=fterm"]);
        until(&updates, |update| {
            matches!(update, Update::Ended).then_some(())
        });
    }
}

fn pane_size(width: &str, height: &str) -> Result<(usize, usize)> {
    let (width, height) = (width.parse()?, height.parse()?);
    ensure!(
        (1..=10_000).contains(&width)
            && (1..=10_000).contains(&height)
            && width * height <= 1_000_000,
        "Unsupported tmux pane dimensions: {width}x{height}"
    );
    Ok((width, height))
}

#[derive(Default)]
struct Focus {
    local: Option<u64>,
    server: Option<u64>,
}

impl Focus {
    fn reconcile(&mut self, server: u64, shared: bool, valid: impl Fn(u64) -> bool) -> u64 {
        // After another client detaches, don't jump back on an unrelated
        // rename or resize. Follow subsequent single-client focus changes.
        if !self.local.is_some_and(valid) || (!shared && self.server != Some(server)) {
            self.local = Some(server);
        }
        self.server = Some(server);
        self.local.unwrap()
    }
}

#[derive(Default)]
struct Selection {
    window: Focus,
    panes: HashMap<u64, Focus>,
}

impl Selection {
    fn select(&mut self, window: u64, pane: Option<u64>) {
        self.window.local = Some(window);
        if let Some(pane) = pane {
            self.panes.entry(window).or_default().local = Some(pane);
        }
    }

    fn apply(&mut self, shared: bool, windows: &mut [Window]) {
        let Some(active) = windows
            .iter()
            .find(|w| w.active)
            .or_else(|| windows.first())
        else {
            return;
        };
        let exists = |id| windows.iter().any(|window| window.id == id);
        let active = self.window.reconcile(active.id, shared, exists);
        self.panes.retain(|id, _| exists(*id));
        for window in windows {
            window.active = window.id == active;
            window.focused =
                self.panes
                    .entry(window.id)
                    .or_default()
                    .reconcile(window.focused, shared, |id| window.layout.contains(id));
        }
    }
}

fn windows(lines: &[Vec<u8>]) -> Result<(bool, Vec<Window>)> {
    let mut windows = Vec::<Window>::new();
    let mut shared = false;
    let mut indices = HashMap::new();
    for line in lines {
        let line = std::str::from_utf8(line)?;
        let (fields, title) = line.split_once('|').context("Missing tmux window name")?;
        let fields: Vec<_> = fields.split_ascii_whitespace().collect();
        let [
            window,
            active,
            id,
            focused,
            layout,
            width,
            height,
            pid,
            attached,
            automatic,
        ] = fields.as_slice()
        else {
            bail!("Incomplete tmux pane record");
        };
        let window_id = prefixed(window, '@')?;
        shared |= attached.parse::<usize>()? > 1;
        let id = prefixed(id, '%')?;
        let i = if let Some(&i) = indices.get(&window_id) {
            i
        } else {
            let i = windows.len();
            indices.insert(window_id, i);
            windows.push(Window {
                id: window_id,
                active: *active == "1",
                focused: id,
                layout: Layout::parse(layout)?,
                encoded: (*layout).into(),
                title: WindowTitle {
                    text: decode_literal(title),
                    automatic: *automatic == "1",
                },
                panes: vec![],
            });
            i
        };
        let window = &mut windows[i];
        if *focused == "1" {
            window.focused = id;
        }
        let (width, height) = pane_size(width, height)?;
        window.panes.push(Pane {
            id,
            width,
            height,
            pid: pid.parse()?,
        });
    }
    for window in &windows {
        let mut ids = HashSet::new();
        ensure!(
            window.layout.ids(&mut ids)
                && ids.contains(&window.focused)
                && ids
                    .iter()
                    .all(|id| window.panes.iter().any(|p| p.id == *id)),
            "tmux layout and panes disagree for @{}",
            window.id,
        );
    }
    Ok((shared, windows))
}

#[derive(Clone, Debug)]
pub(super) struct Layout {
    pub size: [usize; 2],
    origin: [usize; 2],
    pub kind: Node,
}

#[derive(Clone, Debug)]
pub(super) enum Node {
    Pane(u64),
    Split { axis: usize, children: Vec<Layout> },
}

impl Layout {
    fn contains(&self, id: u64) -> bool {
        match &self.kind {
            Node::Pane(pane) => *pane == id,
            Node::Split { children, .. } => children.iter().any(|child| child.contains(id)),
        }
    }

    fn parse(text: &str) -> Result<Self> {
        let (checksum, input) = text
            .split_once(',')
            .context("Missing tmux layout checksum")?;
        ensure!(
            u16::from_str_radix(checksum, 16)? == Self::checksum(input),
            "Invalid tmux layout checksum"
        );
        let mut rest = input;
        let node = Self::read(&mut rest, 0)?;
        ensure!(rest.is_empty(), "Unexpected trailing tmux layout data");
        Ok(node)
    }

    fn checksum(input: &str) -> u16 {
        input.bytes().fold(0u16, |sum, byte| {
            sum.rotate_right(1).wrapping_add(u16::from(byte))
        })
    }

    fn read(input: &mut &str, depth: usize) -> Result<Self> {
        ensure!(depth < 128, "tmux layout is nested too deeply");
        fn number(input: &mut &str) -> Result<usize> {
            let end = input
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(input.len());
            let (number, rest) = input.split_at(end);
            *input = rest;
            Ok(number.parse()?)
        }
        fn expect(input: &mut &str, ch: char) -> Result<()> {
            *input = input
                .strip_prefix(ch)
                .with_context(|| format!("Expected {ch} in tmux layout"))?;
            Ok(())
        }
        let width = number(input)?;
        expect(input, 'x')?;
        let height = number(input)?;
        expect(input, ',')?;
        let x = number(input)?;
        expect(input, ',')?;
        let y = number(input)?;
        let kind = if input.starts_with(',') {
            expect(input, ',')?;
            Node::Pane(number(input)?.try_into()?)
        } else {
            let (axis, open, close) = if input.starts_with('{') {
                (0, '{', '}')
            } else {
                (1, '[', ']')
            };
            expect(input, open)?;
            let mut children = vec![Self::read(input, depth + 1)?];
            while input.starts_with(',') {
                expect(input, ',')?;
                children.push(Self::read(input, depth + 1)?);
            }
            expect(input, close)?;
            ensure!(children.len() >= 2, "Invalid tmux split");
            Node::Split { axis, children }
        };
        ensure!(width > 0 && height > 0, "Empty tmux layout cell");
        Ok(Self {
            size: [width, height],
            origin: [x, y],
            kind,
        })
    }

    fn ids(&self, ids: &mut HashSet<u64>) -> bool {
        match &self.kind {
            Node::Pane(id) => ids.insert(*id),
            Node::Split { children, .. } => children.iter().all(|child| child.ids(ids)),
        }
    }

    pub fn encode(&self) -> String {
        let mut layout = String::new();
        self.write(&mut layout);
        format!("{:04x},{layout}", Self::checksum(&layout))
    }

    fn write(&self, out: &mut String) {
        use std::fmt::Write;
        let [w, h] = self.size;
        let [x, y] = self.origin;
        write!(out, "{w}x{h},{x},{y}").unwrap();
        match &self.kind {
            Node::Pane(id) => write!(out, ",{id}").unwrap(),
            Node::Split { axis, children } => {
                let (open, close) = if *axis == 0 { ('{', '}') } else { ('[', ']') };
                out.push(open);
                for (i, child) in children.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    child.write(out);
                }
                out.push(close);
            }
        }
    }

    fn minimum(&self, axis: usize) -> usize {
        match &self.kind {
            Node::Pane(_) => 1,
            Node::Split {
                axis: direction,
                children,
            } if *direction == axis => {
                children
                    .iter()
                    .map(|child| child.minimum(axis))
                    .sum::<usize>()
                    + children.len()
                    - 1
            }
            Node::Split { children, .. } => children
                .iter()
                .map(|child| child.minimum(axis))
                .max()
                .unwrap_or(1),
        }
    }

    fn resize(&mut self, axis: usize, length: usize) {
        let old = self.size[axis];
        self.size[axis] = length;
        if let Node::Split {
            axis: direction,
            children,
        } = &mut self.kind
        {
            if *direction != axis {
                for child in children {
                    child.resize(axis, length);
                }
            } else if length >= old {
                if let Some(last) = children.last_mut() {
                    last.resize(axis, last.size[axis] + length - old);
                }
            } else {
                let mut excess = old - length;
                for child in children.iter_mut().rev() {
                    let shrink = excess.min(child.size[axis].saturating_sub(child.minimum(axis)));
                    child.resize(axis, child.size[axis] - shrink);
                    excess -= shrink;
                }
            }
        }
    }

    fn position(&mut self, origin: [usize; 2]) {
        self.origin = origin;
        if let Node::Split { axis, children } = &mut self.kind {
            let mut next = origin;
            for child in children {
                child.position(next);
                next[*axis] += child.size[*axis] + 1;
            }
        }
    }

    pub fn move_divider(&mut self, path: &[usize], index: usize, fraction: Option<f32>) -> bool {
        let Node::Split { axis, children } = &mut self.kind else {
            return false;
        };
        let axis = *axis;
        if let Some((&first, rest)) = path.split_first() {
            return children
                .get_mut(first)
                .is_some_and(|child| child.move_divider(rest, index, fraction));
        }
        if let Some(fraction) = fraction {
            let (left, right) = children.split_at_mut(index + 1);
            let (a, b) = (&mut left[index], &mut right[0]);
            let total = a.size[axis] + b.size[axis];
            let length = ((total as f32 * fraction).round() as usize)
                .clamp(a.minimum(axis), total - b.minimum(axis));
            if length == a.size[axis] {
                return false;
            }
            a.resize(axis, length);
            b.resize(axis, total - length);
        } else {
            let mut available = self.size[axis] + 1 - children.len();
            for i in 0..children.len() {
                let minimum_rest: usize = children[i + 1..]
                    .iter()
                    .map(|child| child.minimum(axis))
                    .sum();
                let length = (available / (children.len() - i))
                    .clamp(children[i].minimum(axis), available - minimum_rest);
                children[i].resize(axis, length);
                available -= length;
            }
        }
        self.position(self.origin);
        true
    }
}
