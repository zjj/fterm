use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use async_channel::Sender;
use async_process::Command;
use futures_lite::io::AsyncWriteExt;
use uuid::Uuid;
use warpui::{ViewContext, r#async::FutureExt, elements::*, text_layout::ClipConfig};

use crate::{
    Input, Workspace,
    input::FormField,
    sftp::{Direction, Outcome, Progress},
    sidebar::CopyableText,
    ssh,
    workspace::{self, WorkspaceId},
};

#[derive(Clone, Debug)]
pub(crate) enum Action {
    Cancel,
    Back,
    Open(String),
    Choose(String),
    Location,
    Go,
    Hidden,
    Retry,
    Select,
}

enum State {
    Loading,
    Ready(Vec<(Entry, MouseStateHandle)>),
    Error(String),
    Copying {
        cancel: Sender<()>,
        progress: Option<Progress>,
    },
    Complete {
        target: String,
        bytes: u64,
    },
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Entry {
    Folder(String),
    File(String),
}

impl Entry {
    fn name(&self) -> &str {
        match self {
            Self::Folder(name) | Self::File(name) => name,
        }
    }
}

struct Destination {
    source: String,
    filename: Input,
}

struct Transfer {
    workspace: WorkspaceId,
    transport: ssh::Transport,
    direction: Direction,
    start_dir: String,
    destination: Option<Destination>,
}

impl Transfer {
    fn is_remote_side(&self) -> bool {
        (self.direction == Direction::Upload) == self.destination.is_some()
    }

    fn verb(&self) -> &'static str {
        match self.direction {
            Direction::Upload => "Upload",
            Direction::Download => "Download",
        }
    }
}

pub(crate) struct Picker {
    id: Uuid,
    config: Option<ssh::Config>,
    private: Option<ssh::Connection>,
    transport: Option<ssh::Transport>,
    transfer: Option<Transfer>,
    path: String,
    selected: Option<String>,
    location: Option<Input>,
    feedback: Option<String>,
    hidden: bool,
    state: State,
    scroll: ClippedScrollStateHandle,
    breadcrumbs: ClippedScrollStateHandle,
    buttons: [MouseStateHandle; 8],
    ancestors: Vec<(PathBuf, MouseStateHandle)>,
}

impl Picker {
    fn new(path: String, config: Option<ssh::Config>, transport: Option<ssh::Transport>) -> Self {
        Self {
            id: Uuid::new_v4(),
            config,
            private: None,
            transport,
            transfer: None,
            path,
            selected: None,
            location: None,
            feedback: None,
            hidden: false,
            state: State::Loading,
            scroll: Default::default(),
            breadcrumbs: Default::default(),
            buttons: Default::default(),
            ancestors: Vec::new(),
        }
    }

    pub fn is_transfer(&self) -> bool {
        self.transfer.is_some()
    }

    pub fn is_copying(&self) -> bool {
        matches!(self.state, State::Copying { .. })
    }

    fn choosing_file(&self) -> bool {
        self.transfer
            .as_ref()
            .is_some_and(|t| t.destination.is_none())
    }

    fn selected_file(&self) -> Option<&str> {
        let name = self.selected.as_deref()?;
        let State::Ready(entries) = &self.state else {
            return None;
        };
        entries
            .iter()
            .any(|(entry, _)| matches!(entry, Entry::File(file) if file == name))
            .then_some(name)
    }

    pub fn input(&mut self) -> Option<&mut Input> {
        if self.location.is_some() {
            self.location.as_mut()
        } else if matches!(self.state, State::Ready(_)) {
            Some(&mut self.transfer.as_mut()?.destination.as_mut()?.filename)
        } else {
            None
        }
    }

    fn change_side(&mut self, path: String, selected: Option<String>) {
        self.id = Uuid::new_v4();
        self.path = path;
        self.hidden = selected.as_ref().is_some_and(|name| name.starts_with('.'));
        self.selected = selected;
        self.location = None;
        self.feedback = None;
        self.transport = self
            .transfer
            .as_ref()
            .filter(|t| t.is_remote_side())
            .map(|t| t.transport.clone());
    }
}

fn picker_path(value: &str) -> &str {
    if workspace::is_directory_path(value) {
        value
    } else {
        "~"
    }
}

fn local_path(value: &str) -> Result<PathBuf> {
    workspace::resolve_local_path(value, || {
        std::env::home_dir().context("Cannot locate your home directory.")
    })
}

fn initial_directory(value: &str) -> Result<PathBuf> {
    let path = local_path(picker_path(value))?;
    if path.is_absolute() && path.is_dir() {
        Ok(path)
    } else {
        local_path("~")
    }
}

// Keep the command constant: the requested path is data on stdin, never shell source.
const LIST: &str = r#"sh -c '
IFS= read -r mode && IFS= read -r dir || exit 1
case "$dir" in
    "~") dir=$HOME ;;
    "~/"*) dir=$HOME/${dir#??} ;;
    /*) ;;
    *) exit 1 ;;
esac
cd -P "$dir" || exit 1
if ! [ -r . ]; then echo "Permission denied" >&2; exit 1; fi
printf "\000%s\000" "$PWD"
for entry in ./* ./.[!.]* ./..?*; do
    if [ -d "$entry" ]; then printf "d%s\000" "${entry#./}"
    elif [ "$mode" = files ] && [ -f "$entry" ]; then printf "f%s\000" "${entry#./}"
    fi
done
'"#;

async fn list_remote(
    mut command: Command,
    path: &str,
    files: bool,
) -> Result<(String, Vec<Entry>)> {
    ensure!(!path.chars().any(char::is_control), "Invalid folder name.");
    let mut child = command
        .arg(LIST)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mode = if files { "files" } else { "folders" };
    let sent = child
        .stdin
        .take()
        .context("Missing SSH input pipe")?
        .write_all(format!("{mode}\n{path}\n").as_bytes())
        .await;
    let out = child.output().await?;
    ensure!(
        out.status.success(),
        "Cannot list {path}: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    sent?;
    // Ignore any login banner before the first NUL.
    let mut fields = out.stdout.split(|b| *b == 0).skip(1);
    let cwd = std::str::from_utf8(fields.next().context("Missing remote directory.")?)?;
    ensure!(
        cwd.starts_with('/') && !cwd.chars().any(char::is_control),
        "Invalid remote directory."
    );
    let mut entries: Vec<_> = fields
        .filter_map(|bytes| {
            let (kind, name) = bytes.split_first()?;
            let name = std::str::from_utf8(name).ok()?;
            if !valid_name(name) {
                return None;
            }
            match kind {
                b'd' => Some(Entry::Folder(name.into())),
                b'f' if files => Some(Entry::File(name.into())),
                _ => None,
            }
        })
        .collect();
    entries.sort();
    Ok((cwd.to_owned(), entries))
}

fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains('/') && !name.chars().any(char::is_control)
}

fn list_local(path: &str, files: bool) -> Result<(String, Vec<Entry>)> {
    let path = local_path(path)?;
    let path =
        fs::canonicalize(&path).with_context(|| format!("Cannot open {}.", path.display()))?;
    ensure!(path.is_dir(), "{} is not a folder.", path.display());
    let mut entries = Vec::new();
    for entry in fs::read_dir(&path).with_context(|| format!("Cannot list {}.", path.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !valid_name(name) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            entries.push(Entry::Folder(name.into()));
        } else if files && path.is_file() {
            entries.push(Entry::File(name.into()));
        }
    }
    entries.sort();
    let path = path
        .to_str()
        .context("Folder path is not valid UTF-8.")?
        .to_owned();
    Ok((path, entries))
}

impl Workspace {
    pub(super) fn begin_transfer(
        &mut self,
        workspace: WorkspaceId,
        direction: Direction,
        preset: Option<&str>,
        ctx: &mut ViewContext<Self>,
    ) {
        let transport = match self.panel.transport(workspace) {
            Ok(Some(transport)) => transport,
            _ => {
                self.panel
                    .report_error("An active SSH connection is required to transfer files.".into());
                ctx.notify();
                return;
            }
        };
        let start_dir = self
            .panel
            .config(workspace)
            .working_directory
            .as_deref()
            .unwrap_or("~")
            .to_owned();
        let initial = preset.and_then(|path| {
            let path = Path::new(path);
            Some((
                path.parent()?.to_str()?.to_owned(),
                path.file_name()?.to_str()?.to_owned(),
            ))
        });
        let (path, selected) = match (direction, initial) {
            (Direction::Download, Some((path, name))) => (path, Some(name)),
            (Direction::Download, None) => (start_dir.clone(), None),
            (Direction::Upload, _) => ("~".into(), None),
        };
        self.panel.cancel();
        self.find = None;
        self.link = Default::default();
        self.marked.clear();
        let mut picker = Picker::new(
            path,
            None,
            (direction == Direction::Download).then(|| transport.clone()),
        );
        picker.hidden = selected.as_ref().is_some_and(|name| name.starts_with('.'));
        picker.selected = selected;
        picker.transfer = Some(Transfer {
            workspace,
            transport,
            direction,
            start_dir,
            destination: None,
        });
        self.panel.picker = Some(picker);
        self.load_directory(ctx);
        ctx.notify();
    }

    pub(crate) fn browse_directory(&mut self, ctx: &mut ViewContext<Self>) {
        let (config, transport) = match self.panel.picker_target() {
            Ok(target) => target,
            Err(err) => {
                self.panel.session_error = Some(err.to_string());
                ctx.notify();
                return;
            }
        };
        self.panel.session_error = None;
        let value = self.panel.form_input(FormField::Directory).as_str();
        let path = if config.is_some() {
            picker_path(value).to_owned()
        } else {
            match initial_directory(value) {
                Ok(path) => match path.to_str() {
                    Some(path) => path.to_owned(),
                    None => {
                        self.panel.session_error = Some("Folder path is not valid UTF-8.".into());
                        ctx.notify();
                        return;
                    }
                },
                Err(err) => {
                    self.panel.session_error = Some(format!("Cannot open folder picker: {err:#}"));
                    ctx.notify();
                    return;
                }
            }
        };
        self.panel.picker = Some(Picker::new(path, config, transport));
        self.load_directory(ctx);
        ctx.notify();
    }

    fn load_directory(&mut self, ctx: &mut ViewContext<Self>) {
        let picker = self.panel.picker.as_mut().unwrap();
        picker.state = State::Loading;
        let id = picker.id;
        if let Some(config) = &picker.config
            && picker.transport.is_none()
        {
            let (connection, events) = ssh::Connection::start(config.clone());
            let connection_id = connection.id;
            picker.private = Some(connection);
            ctx.spawn_stream_local(
                events,
                move |view, result, ctx| {
                    let Some(picker) = view.panel.picker.as_mut().filter(|p| p.id == id) else {
                        if let Err(err) = result {
                            view.panel
                                .preview_disconnected(connection_id, format!("{err:#}"));
                            ctx.notify();
                        }
                        return;
                    };
                    match result {
                        Ok(transport) => {
                            picker.transport = Some(transport);
                            view.load_directory(ctx);
                        }
                        Err(err) => {
                            picker.id = Uuid::new_v4();
                            picker.private = None;
                            picker.transport = None;
                            picker.state = State::Error(format!("{err:#}"));
                        }
                    }
                    ctx.notify();
                },
                |_, _| {},
            );
            return;
        }
        let transport = picker.transport.clone();
        let path = picker.path.clone();
        let files = picker.choosing_file();
        ctx.spawn(
            async move {
                if let Some(transport) = transport {
                    let mut ssh = Command::new("/usr/bin/ssh");
                    ssh.args(transport.args(false));
                    list_remote(ssh, &path, files)
                        .with_timeout(Duration::from_secs(8))
                        .await
                        .context("SSH folder listing timed out")?
                } else {
                    list_local(&path, files)
                }
            },
            move |view, result, ctx| {
                let Some(picker) = view
                    .panel
                    .picker
                    .as_mut()
                    .filter(|p| p.id == id && matches!(p.state, State::Loading))
                else {
                    return;
                };
                picker.scroll = Default::default();
                picker.state = match result {
                    Ok((path, names)) => {
                        picker.path = path;
                        State::Ready(
                            names
                                .into_iter()
                                .map(|name| (name, Default::default()))
                                .collect(),
                        )
                    }
                    Err(err) => State::Error(format!("{err:#}")),
                };
                if matches!(picker.state, State::Ready(_)) && picker.choosing_file() {
                    if let Some(name) = picker.selected_file() {
                        picker.scroll.scroll_to_position(ScrollTarget {
                            position_id: format!("picker_entry_{name}"),
                            mode: ScrollToPositionMode::FullyIntoView,
                        });
                    } else if picker.selected.take().is_some() {
                        picker.feedback = Some(
                            "The suggested path is not an available file. Choose a file to continue."
                                .into(),
                        );
                    }
                }
                picker.ancestors = Path::new(&picker.path)
                    .ancestors()
                    .filter(|p| p.is_absolute())
                    .map(|p| (p.to_owned(), Default::default()))
                    .collect();
                picker.breadcrumbs = Default::default();
                picker.breadcrumbs.scroll_to_position(ScrollTarget {
                    position_id: "picker_current".into(),
                    mode: ScrollToPositionMode::FullyIntoView,
                });
                ctx.notify();
            },
        );
    }

    pub(crate) fn picker_action(&mut self, action: &Action, ctx: &mut ViewContext<Self>) {
        let Some(picker) = self.panel.picker.as_mut() else {
            return;
        };
        match action {
            Action::Cancel => {
                if let State::Copying { cancel, .. } = &picker.state {
                    cancel.close();
                } else {
                    self.panel.picker = None;
                    self.marked.clear();
                }
            }
            _ if matches!(picker.state, State::Copying { .. } | State::Complete { .. }) => return,
            Action::Back => {
                let Some(destination) = picker.transfer.as_mut().and_then(|t| t.destination.take())
                else {
                    return;
                };
                let path = Path::new(&destination.source);
                let directory = path
                    .parent()
                    .and_then(Path::to_str)
                    .unwrap_or("~")
                    .to_owned();
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_owned);
                picker.change_side(directory, name);
                self.marked.clear();
                self.load_directory(ctx);
            }
            _ if matches!(picker.state, State::Loading) => return,
            Action::Open(path) => {
                picker.path = path.clone();
                picker.selected = None;
                picker.location = None;
                picker.feedback = None;
                self.load_directory(ctx);
            }
            Action::Location => {
                if picker.location.take().is_none() {
                    let mut location = Input::from(picker.path.as_str());
                    location.select_all();
                    picker.location = Some(location);
                }
                picker.feedback = None;
                self.marked.clear();
            }
            Action::Go => {
                let Some(path) = picker.location.as_ref().map(Input::as_str) else {
                    return;
                };
                if workspace::is_directory_path(path) && !path.chars().any(char::is_control) {
                    let open = Action::Open(path.to_owned());
                    self.picker_action(&open, ctx);
                } else {
                    picker.feedback =
                        Some("Enter an absolute folder path or a path starting with ~/.".into());
                }
            }
            Action::Choose(name) => {
                picker.selected = Some(name.clone());
                picker.location = None;
                picker.feedback = None;
                self.marked.clear();
            }
            Action::Retry => {
                if !picker.is_transfer() && picker.private.is_none() {
                    let transport = self
                        .panel
                        .picker_target()
                        .ok()
                        .and_then(|(_, transport)| transport);
                    self.panel.picker.as_mut().unwrap().transport = transport;
                }
                self.load_directory(ctx);
            }
            Action::Hidden => {
                picker.hidden = !picker.hidden;
                picker.scroll = Default::default();
            }
            Action::Select => {
                if matches!(picker.state, State::Ready(_)) {
                    if picker.is_transfer() {
                        self.select_transfer_path(ctx);
                        return;
                    }
                    let directory = Input::from(picker.path.as_str());
                    if matches!(self.panel.menu, Some(crate::Menu::NewWorkspace))
                        && let (Some(config), Some(mut connection)) =
                            (picker.config.take(), picker.private.take())
                    {
                        connection.transport = picker.transport.take();
                        self.panel.preview = Some((config, connection));
                    }
                    *self.panel.form_input_mut(FormField::Directory) = directory;
                    self.panel.picker = None;
                }
            }
        }
        ctx.notify();
    }

    fn select_transfer_path(&mut self, ctx: &mut ViewContext<Self>) {
        let picker = self.panel.picker.as_mut().unwrap();
        if picker.choosing_file() {
            let Some(name) = picker.selected_file() else {
                return;
            };
            let source = Path::new(&picker.path)
                .join(name)
                .to_string_lossy()
                .into_owned();
            let mut filename = Input::from(name);
            filename.select_all();
            let transfer = picker.transfer.as_mut().unwrap();
            let path = match transfer.direction {
                Direction::Upload => transfer.start_dir.clone(),
                Direction::Download
                    if std::env::home_dir().is_some_and(|home| home.join("Downloads").is_dir()) =>
                {
                    "~/Downloads".into()
                }
                Direction::Download => "~".into(),
            };
            transfer.destination = Some(Destination { source, filename });
            picker.change_side(path, None);
            self.load_directory(ctx);
        } else {
            self.copy_file(ctx);
        }
        self.marked.clear();
        ctx.notify();
    }

    fn copy_file(&mut self, ctx: &mut ViewContext<Self>) {
        let picker = self.panel.picker.as_ref().unwrap();
        let transfer = picker.transfer.as_ref().unwrap();
        let destination = transfer.destination.as_ref().unwrap();
        let request = (|| {
            let name = destination.filename.as_str();
            ensure!(
                valid_name(name),
                "Enter a file name without slashes or control characters."
            );
            let transport = self
                .panel
                .transport(transfer.workspace)
                .ok()
                .flatten()
                .filter(|t| *t == transfer.transport)
                .context(
                    "The SSH connection changed. Close this picker and start the transfer again.",
                )?;
            let target = Path::new(&picker.path)
                .join(name)
                .to_string_lossy()
                .into_owned();
            let (local, remote, display) = match transfer.direction {
                Direction::Upload => (
                    destination.source.clone(),
                    target.clone(),
                    format!("{}:{target}", transport.host()),
                ),
                Direction::Download => (target.clone(), destination.source.clone(), target),
            };
            Ok::<_, anyhow::Error>((transport, transfer.direction, local, remote, display))
        })();
        let picker = self.panel.picker.as_mut().unwrap();
        let (transport, direction, local, remote, display) = match request {
            Ok(request) => request,
            Err(error) => {
                picker.feedback = Some(error.to_string());
                return;
            }
        };
        let id = picker.id;
        let (cancel, cancellation) = async_channel::bounded(1);
        let (progress_tx, progress_rx) = async_channel::bounded(2);
        picker.feedback = None;
        picker.state = State::Copying {
            cancel,
            progress: None,
        };
        ctx.spawn_stream_local(
            progress_rx,
            move |view, update, ctx| {
                if let Some(picker) = view.panel.picker.as_mut().filter(|p| p.id == id)
                    && let State::Copying { progress, .. } = &mut picker.state
                {
                    *progress = Some(update);
                    ctx.notify();
                }
            },
            |_, _| {},
        );
        ctx.spawn(
            async move {
                transport
                    .transfer_file(
                        direction,
                        Path::new(&local),
                        &remote,
                        &cancellation,
                        &progress_tx,
                    )
                    .await
            },
            move |view, result, ctx| {
                let Some(picker) = view.panel.picker.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                let message = match result {
                    Ok(Outcome::Saved(bytes)) => {
                        picker.state = State::Complete {
                            target: display,
                            bytes,
                        };
                        ctx.notify();
                        return;
                    }
                    Ok(Outcome::Cancelled) => "Transfer cancelled.".into(),
                    Err(err) => format!("Cannot save {display}: {err:#}"),
                };
                picker.feedback = Some(message);
                view.load_directory(ctx);
                ctx.notify();
            },
        );
    }

    pub(crate) fn picker_key(&mut self, key: &str, ctx: &mut ViewContext<Self>) {
        let location = self
            .panel
            .picker
            .as_ref()
            .is_some_and(|p| p.location.is_some());
        match key {
            "escape" if location => self.picker_action(&Action::Location, ctx),
            "escape" => self.picker_action(&Action::Cancel, ctx),
            "enter" | "numpadenter" if location => self.picker_action(&Action::Go, ctx),
            "enter" | "numpadenter" => {
                let action = if self
                    .panel
                    .picker
                    .as_ref()
                    .is_some_and(|p| matches!(p.state, State::Complete { .. }))
                {
                    Action::Cancel
                } else {
                    Action::Select
                };
                self.picker_action(&action, ctx);
            }
            _ => {}
        }
    }

    pub(crate) fn picker_view(&self) -> Box<dyn Element> {
        let picker = self.panel.picker.as_ref().unwrap();
        let colors = self.colors;
        let ui = self.ui;
        let button = |mouse: &MouseStateHandle, label: String, action: Action| {
            let primary = matches!(action, Action::Select | Action::Retry | Action::Go);
            Hoverable::new(mouse.clone(), move |state| {
                let alpha = if state.is_hovered() { 32 } else { 12 };
                Container::new(
                    Text::new_inline(label, ui, 13.)
                        .with_clip(ClipConfig::ellipsis())
                        .with_color(if primary { colors.accent } else { colors.fg })
                        .copyable(),
                )
                .with_horizontal_padding(8.)
                .with_vertical_padding(6.)
                .with_background_color(colors.overlay(alpha))
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(5.)))
                .finish()
            })
            .on_click(move |ctx, _, _| {
                ctx.dispatch_typed_action(crate::Action::Picker(action.clone()))
            })
            .finish()
        };
        let message = |value: String| {
            Text::new(value, ui, 13.)
                .with_color(colors.muted)
                .copyable()
        };
        let input = |input: &Input, active: bool, key: &str| {
            let field = Container::new(input.view(
                ui,
                13.,
                colors,
                if active { &self.marked } else { "" },
                Some((FormField::Name, active)),
                true,
            ))
            .with_horizontal_padding(9.)
            .with_vertical_padding(7.)
            .with_background_color(colors.bg)
            .with_border(Border::all(1.).with_border_fill(Fill::Solid(if active {
                colors.accent
            } else {
                colors.overlay(40)
            })))
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)))
            .finish();
            SavePosition::new(input.with_text_cursor(field), key)
                .for_single_frame()
                .finish()
        };
        let [home, up, hidden, cancel, primary, back, location, go] = &picker.buttons;
        let mut body = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_spacing(12.);
        let mut footer = Flex::row()
            .with_main_axis_alignment(MainAxisAlignment::End)
            .with_spacing(8.);
        let mut list = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_spacing(3.);
        let browsing = matches!(
            picker.state,
            State::Ready(_) | State::Loading | State::Error(_)
        );
        let transfer = picker.transfer.as_ref();
        body.add_child(
            Text::new_inline(
                if let Some(transfer) = transfer {
                    format!("{} File — {}", transfer.verb(), transfer.transport.host())
                } else {
                    picker.config.as_ref().map_or_else(
                        || "Select Folder".into(),
                        |config| format!("Select Folder — {}", config.host),
                    )
                },
                ui,
                16.,
            )
            .with_clip(ClipConfig::ellipsis())
            .with_color(colors.fg)
            .copyable(),
        );
        if browsing && let Some(transfer) = transfer {
            let side = if transfer.is_remote_side() {
                "remote"
            } else {
                "local"
            };
            let step = if let Some(dest) = &transfer.destination {
                format!(
                    "2 of 2 · Choose a {side} destination folder\nSource: {}",
                    dest.source
                )
            } else {
                format!("1 of 2 · Choose a {side} file")
            };
            body.add_child(message(step));
        }
        if let Some(path) = &picker.location {
            body.add_child(
                Flex::row()
                    .with_spacing(6.)
                    .with_child(
                        Expanded::new(1., input(path, true, "picker_location_input")).finish(),
                    )
                    .with_child(button(go, "Go".into(), Action::Go))
                    .with_child(button(location, "Browse".into(), Action::Location))
                    .finish(),
            );
        } else if matches!(picker.state, State::Ready(_) | State::Error(_)) {
            let mut row = Flex::row().with_spacing(6.).with_child(button(
                home,
                "Home".into(),
                Action::Open("~".into()),
            ));
            let mut crumbs = Flex::row()
                .with_main_axis_size(MainAxisSize::Min)
                .with_spacing(3.);
            let path = Path::new(&picker.path);
            for (ancestor, mouse) in picker.ancestors.iter().rev() {
                let full = ancestor.to_string_lossy().into_owned();
                let name = ancestor
                    .file_name()
                    .map_or_else(|| "/".into(), |n| n.to_string_lossy().into_owned());
                let item = button(mouse, name, Action::Open(full));
                crumbs.add_child(if ancestor == path {
                    SavePosition::new(item, "picker_current")
                        .for_single_frame()
                        .finish()
                } else {
                    item
                });
            }
            let scroll = ClippedScrollable::horizontal(
                picker.breadcrumbs.clone(),
                crumbs.finish(),
                ScrollbarWidth::Custom(3.),
                Fill::Solid(colors.overlay(40)),
                Fill::Solid(colors.overlay(90)),
                Fill::None,
            )
            .with_overlayed_scrollbar()
            .finish();
            row.add_child(Expanded::new(1., scroll).finish());
            if let Some(parent) = path.parent().filter(|p| p.is_absolute()) {
                row.add_child(button(
                    up,
                    "↑ Up".into(),
                    Action::Open(parent.to_string_lossy().into_owned()),
                ));
            }
            if transfer.is_some() {
                row.add_child(
                    SavePosition::new(
                        button(location, "Go to…".into(), Action::Location),
                        "picker_go_to",
                    )
                    .for_single_frame()
                    .finish(),
                );
            }
            body.add_child(ConstrainedBox::new(row.finish()).with_height(32.).finish());
        }
        match &picker.state {
            State::Loading => list.add_child(message(
                if picker.config.is_some() && picker.transport.is_none() {
                    "Connecting…".into()
                } else {
                    format!("Loading {}…", picker.path)
                },
            )),
            State::Error(err) => list.add_child(message(err.clone())),
            State::Ready(entries) => {
                let mut empty = true;
                for (entry, mouse) in entries {
                    let name = entry.name();
                    if !picker.hidden && name.starts_with('.') {
                        continue;
                    }
                    empty = false;
                    let (label, action) = match entry {
                        Entry::Folder(_) => (
                            format!("{name}  ›"),
                            Action::Open(
                                Path::new(&picker.path)
                                    .join(name)
                                    .to_string_lossy()
                                    .into_owned(),
                            ),
                        ),
                        Entry::File(_) => (
                            if picker.selected.as_deref() == Some(name) {
                                format!("✓ {name}")
                            } else {
                                name.into()
                            },
                            Action::Choose(name.into()),
                        ),
                    };
                    list.add_child(
                        SavePosition::new(
                            button(mouse, label, action),
                            &format!("picker_entry_{name}"),
                        )
                        .for_single_frame()
                        .finish(),
                    );
                }
                if empty {
                    list.add_child(message(if picker.choosing_file() {
                        "No files or subfolders".into()
                    } else {
                        "No subfolders".into()
                    }));
                }
                footer.add_child(button(
                    hidden,
                    if picker.hidden {
                        "✓ Show hidden"
                    } else {
                        "Show hidden"
                    }
                    .into(),
                    Action::Hidden,
                ));
            }
            State::Copying { cancel, progress } => {
                list.add_child(message(if cancel.is_closed() {
                    "Cancelling transfer…".into()
                } else if transfer.is_some_and(|t| t.direction == Direction::Upload) {
                    "Uploading…".into()
                } else {
                    "Downloading…".into()
                }));
                if let Some(progress) = progress {
                    list.add_child(message(format!(
                        "{} of {}",
                        display_size(progress.copied),
                        display_size(progress.total)
                    )));
                }
            }
            State::Complete { target, bytes } => {
                list.add_child(message(format!(
                    "Saved {} to\n{target}",
                    display_size(*bytes)
                )));
            }
        }
        if browsing {
            let scroll = ClippedScrollable::vertical(
                picker.scroll.clone(),
                list.finish(),
                ScrollbarWidth::Custom(4.),
                Fill::Solid(colors.overlay(40)),
                Fill::Solid(colors.overlay(90)),
                Fill::None,
            )
            .with_overlayed_scrollbar()
            .finish();
            body.add_child(
                Shrinkable::new(1., ConstrainedBox::new(scroll).with_height(208.).finish())
                    .finish(),
            );
            if let Some(dest) = transfer.and_then(|t| t.destination.as_ref()) {
                footer.add_child(button(back, "Back".into(), Action::Back));
                if matches!(picker.state, State::Ready(_)) && picker.location.is_none() {
                    body.add_child(message("File name".into()));
                    body.add_child(input(&dest.filename, true, "transfer_filename"));
                }
            }
            if let Some(err) = &picker.feedback {
                body.add_child(message(err.clone()));
            }
        } else {
            body.add_child(list.finish());
        }
        if !matches!(&picker.state, State::Copying { cancel, .. } if cancel.is_closed()) {
            let complete = matches!(picker.state, State::Complete { .. });
            let action = button(
                cancel,
                if complete { "Done" } else { "Cancel" }.into(),
                Action::Cancel,
            );
            footer.add_child(
                SavePosition::new(
                    action,
                    if complete {
                        "picker_done"
                    } else {
                        "picker_cancel"
                    },
                )
                .for_single_frame()
                .finish(),
            );
        }
        let confirmation = match picker.state {
            _ if picker.location.is_some() => None,
            State::Ready(_) => match transfer {
                Some(t) if t.destination.is_some() => {
                    Some((format!("{} Here", t.verb()), Action::Select))
                }
                Some(_) if picker.selected_file().is_some() => {
                    Some(("Next".into(), Action::Select))
                }
                Some(_) => None,
                None => Some(("Select Folder".into(), Action::Select)),
            },
            State::Error(_) => Some(("Retry".into(), Action::Retry)),
            _ => None,
        };
        if let Some((label, action)) = confirmation {
            footer.add_child(
                SavePosition::new(button(primary, label, action), "picker_primary")
                    .for_single_frame()
                    .finish(),
            );
        }
        body.add_child(footer.finish());
        ConstrainedBox::new(
            Container::new(body.finish())
                .with_uniform_padding(18.)
                .with_background_color(colors.surface())
                .with_border(Border::all(1.).with_border_fill(Fill::Solid(colors.overlay(50))))
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(12.)))
                .with_drop_shadow(DropShadow::default())
                .finish(),
        )
        .with_width(460.)
        .finish()
    }
}

fn display_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64;
    for unit in ["KiB", "MiB", "GiB"] {
        size /= 1024.;
        if size < 1024. {
            return format!("{size:.1} {unit}");
        }
    }
    format!("{:.1} TiB", size / 1024.)
}

#[cfg(test)]
mod tests {
    use super::*;
    use warpui::r#async::block_on;

    fn shell() -> Command {
        let mut shell = Command::new("sh");
        shell.arg("-c");
        shell
    }

    #[test]
    fn picker_starts_in_existing_directory_or_home() {
        let folder = tempfile::tempdir_in(".").unwrap();
        let path = folder.path().canonicalize().unwrap();
        assert_eq!(initial_directory(path.to_str().unwrap()).unwrap(), path);
        let home = std::env::home_dir().unwrap();
        for invalid in ["", "~", ".", path.join("missing").to_str().unwrap()] {
            assert_eq!(initial_directory(invalid).unwrap(), home);
        }
    }

    #[test]
    fn local_folder_listing_hides_files_and_preserves_directory_names() {
        let dir = tempfile::tempdir_in(".").unwrap();
        let home = dir.path().canonicalize().unwrap();
        let name = " 项目 '$(false)' $HOME ";
        let folder = home.join(name);
        std::fs::create_dir(&folder).unwrap();
        std::fs::create_dir(folder.join("..hidden")).unwrap();
        std::fs::create_dir(folder.join(".config")).unwrap();
        std::fs::write(folder.join("file"), "").unwrap();
        assert_eq!(
            list_local(folder.to_str().unwrap(), false).unwrap(),
            (
                folder.to_string_lossy().into_owned(),
                vec![
                    Entry::Folder("..hidden".into()),
                    Entry::Folder(".config".into())
                ]
            )
        );
    }

    #[test]
    fn remote_folder_listing_preserves_literal_names_and_resolves_remote_home() {
        let dir = tempfile::tempdir_in(".").unwrap();
        let home = dir.path().canonicalize().unwrap();
        let name = " 项目 '$(false)' $HOME ";
        let folder = home.join(name);
        std::fs::create_dir(&folder).unwrap();
        std::fs::create_dir(folder.join("..hidden")).unwrap();
        std::fs::create_dir(folder.join(".config")).unwrap();
        std::fs::create_dir(folder.join(name)).unwrap();
        std::fs::write(folder.join("file"), "").unwrap();
        let mut command = shell();
        command.env("HOME", home);
        let (cwd, names) = block_on(list_remote(command, &format!("~/{name}"), false)).unwrap();
        assert_eq!(Path::new(&cwd), folder);
        assert_eq!(
            names,
            [
                Entry::Folder(name.into()),
                Entry::Folder("..hidden".into()),
                Entry::Folder(".config".into())
            ]
        );
        assert!(
            block_on(list_remote(
                shell(),
                folder.join("file").to_str().unwrap(),
                false
            ))
            .is_err()
        );
    }

    #[test]
    fn file_pickers_include_literal_file_names_but_not_special_files() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().to_str().unwrap();
        let name = "项目 ' [a] $HOME; #.txt";
        fs::create_dir(dir.path().join("folder")).unwrap();
        fs::write(dir.path().join(name), b"").unwrap();
        let special = std::os::unix::net::UnixListener::bind(dir.path().join("socket")).unwrap();
        let expected = [Entry::Folder("folder".into()), Entry::File(name.into())];
        assert_eq!(list_local(folder, true).unwrap().1, expected);
        assert_eq!(
            block_on(list_remote(shell(), folder, true)).unwrap().1,
            expected
        );
        drop(special);
    }
}
