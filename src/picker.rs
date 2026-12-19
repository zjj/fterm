use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use async_channel::{Receiver, Sender};
use async_process::Command;
use futures_lite::io::AsyncWriteExt;
use uuid::Uuid;
use warpui::{
    ViewContext,
    r#async::FutureExt,
    elements::*,
    keymap::Keystroke,
    text_layout::{ClipConfig, ClipDirection},
    ui_components::button::ButtonTooltipPosition,
};

use crate::{
    Input, Workspace,
    input::{FormField, Pointer},
    links::RemotePath,
    settings::Colors,
    sftp::{DestinationExists, Direction, Outcome, Progress, cancellable},
    shortcuts::is_text_shortcut,
    sidebar::{
        ButtonStyle, CopyableText, action_button, dialog_caption, dialog_title, icon_button,
        input_frame, tinted_icon, validation_message,
    },
    ssh, tmux,
    workspace::{self, WorkspaceId},
};

#[derive(Clone, Debug)]
pub(crate) enum Action {
    Cancel,
    Dismiss,
    Back,
    Open(String),
    Choose(String),
    OpenFile(String),
    Location,
    Go,
    Hidden,
    Retry,
    Select,
    BrowseDrop(Uuid),
    ConfirmDrop(Uuid),
    CopyTarget,
    #[cfg(target_os = "macos")]
    RevealTarget,
}

enum State {
    Loading,
    Ready(Vec<(Entry, MouseStateHandle)>),
    Error(String),
    ResolvingPaneDirectory(Sender<()>),
    ChooseDestination(String),
    ResolvingDrop {
        local: PathBuf,
        cancel: Sender<()>,
    },
    ConfirmDrop(DropUpload),
    Copying {
        cancel: Sender<()>,
        progress: Option<Progress>,
        direction: Direction,
        target: String,
    },
    Complete {
        target: TransferTarget,
        bytes: u64,
    },
}

struct TransferTarget {
    path: String,
    host: Option<String>,
}

fn transfer_path_label(path: &str, host: Option<&str>) -> String {
    match host {
        Some(host) => format!("{host}:{path}"),
        None => path.to_owned(),
    }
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

struct DropUpload {
    workspace: WorkspaceId,
    transport: ssh::Transport,
    local: PathBuf,
    destination: Input,
}

struct Transfer {
    workspace: WorkspaceId,
    transport: ssh::Transport,
    direction: Direction,
    destination_dir: Result<String, String>,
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

    fn path_label(&self, path: &str, remote: bool) -> String {
        transfer_path_label(path, remote.then(|| self.transport.host()))
    }
}

pub(crate) struct Picker {
    id: Uuid,
    config: Option<ssh::Config>,
    private: Option<ssh::Connection>,
    transport: Option<ssh::Transport>,
    transfer: Option<Transfer>,
    drop_browser: Option<DropUpload>,
    path: String,
    selected: Option<String>,
    location: Option<Input>,
    filename_focused: bool,
    feedback: Option<String>,
    hidden: bool,
    state: State,
    scroll: ClippedScrollStateHandle,
    breadcrumbs: ClippedScrollStateHandle,
    buttons: [MouseStateHandle; 10],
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
            drop_browser: None,
            path,
            selected: None,
            location: None,
            filename_focused: false,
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
            || self.drop_browser.is_some()
            || matches!(
                self.state,
                State::ResolvingDrop { .. }
                    | State::ConfirmDrop(_)
                    | State::Copying { .. }
                    | State::Complete { .. }
            )
    }

    pub fn is_copying(&self) -> bool {
        matches!(self.state, State::Copying { .. })
    }

    fn choosing_file(&self) -> bool {
        self.transfer
            .as_ref()
            .is_some_and(|t| t.destination.is_none())
    }

    fn visible_entries(&self) -> impl DoubleEndedIterator<Item = &(Entry, MouseStateHandle)> {
        let entries = match &self.state {
            State::Ready(entries) => entries.as_slice(),
            _ => &[],
        };
        entries
            .iter()
            .filter(|(entry, _)| self.hidden || !entry.name().starts_with('.'))
    }

    fn selected_entry(&self) -> Option<&Entry> {
        let name = self.selected.as_deref()?;
        self.visible_entries()
            .find_map(|(entry, _)| (entry.name() == name).then_some(entry))
    }

    fn selected_file(&self) -> Option<&str> {
        match self.selected_entry()? {
            Entry::File(name) => Some(name),
            Entry::Folder(_) => None,
        }
    }

    fn move_selection(&mut self, down: bool) {
        let next = {
            let current = self.selected_entry().map(Entry::name);
            let mut names = self.visible_entries().map(|(entry, _)| entry.name());
            match (current, down) {
                (Some(current), true) => names
                    .find(|name| *name == current)
                    .and_then(|_| names.next()),
                (Some(current), false) => names
                    .rfind(|name| *name == current)
                    .and_then(|_| names.next_back()),
                (None, true) => names.next(),
                (None, false) => names.next_back(),
            }
            .map(str::to_owned)
        };
        if let Some(name) = next {
            self.selected = Some(name);
        }
        self.filename_focused = false;
        self.reveal_selection();
    }

    fn reveal_selection(&self) {
        if let Some(entry) = self.selected_entry() {
            self.scroll.scroll_to_position(ScrollTarget {
                position_id: format!("picker_entry_{}", entry.name()),
                mode: ScrollToPositionMode::FullyIntoView,
            });
        }
    }

    fn child_path(&self, name: &str) -> String {
        Path::new(&self.path)
            .join(name)
            .to_string_lossy()
            .into_owned()
    }

    fn parent_action(&self) -> Option<Action> {
        let parent = Path::new(&self.path).parent().filter(|p| p.is_absolute())?;
        Some(Action::Open(parent.to_str()?.to_owned()))
    }

    fn return_action(&self) -> Action {
        if self.location.is_some() {
            Action::Go
        } else if matches!(self.state, State::Complete { .. }) {
            Action::Cancel
        } else if !self.filename_focused
            && let Some(Entry::Folder(name)) = self.selected_entry()
        {
            Action::Open(self.child_path(name))
        } else {
            Action::Select
        }
    }

    fn target_path(&self) -> Option<String> {
        let name = self
            .transfer
            .as_ref()?
            .destination
            .as_ref()?
            .filename
            .as_str();
        valid_name(name).then(|| self.child_path(name))
    }

    pub fn point_input(&mut self, pointer: Pointer) {
        if self.location.is_none() {
            self.filename_focused = true;
        }
        if let Some(input) = self.input() {
            input.pointer(pointer);
        }
    }

    pub fn input(&mut self) -> Option<&mut Input> {
        match &mut self.state {
            State::ConfirmDrop(upload) => Some(&mut upload.destination),
            _ if self.location.is_some() => self.location.as_mut(),
            State::Ready(_) if self.filename_focused => {
                Some(&mut self.transfer.as_mut()?.destination.as_mut()?.filename)
            }
            _ => None,
        }
    }

    fn change_side(&mut self, path: String, selected: Option<String>) {
        self.id = Uuid::new_v4();
        self.path = path;
        self.hidden = selected.as_ref().is_some_and(|name| name.starts_with('.'));
        self.selected = selected;
        self.location = None;
        self.filename_focused = self
            .transfer
            .as_ref()
            .is_some_and(|t| t.destination.is_some());
        self.feedback = None;
        self.transport = self
            .transfer
            .as_ref()
            .filter(|t| t.is_remote_side())
            .map(|t| t.transport.clone());
    }

    fn set_source(&mut self, source: String, name: &str) {
        let mut filename = Input::from(name);
        filename.select_all();
        let transfer = self.transfer.as_mut().unwrap();
        transfer.destination = Some(Destination { source, filename });
        match transfer.destination_dir.clone() {
            Ok(path) => {
                self.change_side(path, None);
                self.state = State::Loading;
            }
            Err(error) => {
                self.change_side(String::new(), None);
                self.ancestors.clear();
                self.state = State::ChooseDestination(error);
            }
        }
    }

    fn return_to_drop(&mut self, mut upload: DropUpload, select: bool) {
        if select {
            let path = drop_path_in_folder(upload.destination.as_str(), &self.path);
            upload.destination = Input::from(path.as_str());
        }
        *self = Self::new(String::new(), None, None);
        self.state = State::ConfirmDrop(upload);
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

#[derive(Debug, PartialEq, Eq)]
struct Listing {
    path: String,
    selected: Option<String>,
    entries: Vec<Entry>,
}

enum RemoteMode {
    Resolve,
    Folders,
    Files,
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
selected=
if [ "$mode" = files ] && [ -f "$dir" ]; then
    selected=${dir##*/}
    dir=${dir%/*}
    dir=${dir:-/}
fi
cd -P "$dir" || exit 1
if [ "$mode" = resolve ]; then printf "\000%s\000\000" "$PWD"; exit 0; fi
if ! [ -r . ]; then echo "Permission denied" >&2; exit 1; fi
printf "\000%s\000%s\000" "$PWD" "$selected"
for entry in ./* ./.[!.]* ./..?*; do
    if [ -d "$entry" ]; then printf "d%s\000" "${entry#./}"
    elif [ "$mode" = files ] && [ -f "$entry" ]; then printf "f%s\000" "${entry#./}"
    fi
done
'"#;

async fn ssh_listing(transport: &ssh::Transport, path: &str, mode: RemoteMode) -> Result<Listing> {
    let mut command = Command::new("/usr/bin/ssh");
    command.args(transport.args(false));
    list_remote(command, path, mode)
        .with_timeout(Duration::from_secs(8))
        .await
        .context("SSH folder request timed out")?
}

async fn list_remote(mut command: Command, path: &str, mode: RemoteMode) -> Result<Listing> {
    ensure!(!path.chars().any(char::is_control), "Invalid folder name.");
    let mut child = command
        .arg(LIST)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let files = matches!(mode, RemoteMode::Files);
    let mode = match mode {
        RemoteMode::Resolve => "resolve",
        RemoteMode::Folders => "folders",
        RemoteMode::Files => "files",
    };
    let sent = child
        .stdin
        .take()
        .context("Missing SSH input pipe")?
        .write_all(format!("{mode}\n{path}\n").as_bytes())
        .await;
    let out = child.output().await?;
    ensure!(
        out.status.success(),
        "Cannot open {path}: {}",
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
    let selected = std::str::from_utf8(fields.next().context("Missing remote selection.")?)?;
    ensure!(
        selected.is_empty() || (files && valid_name(selected)),
        "Invalid remote file name."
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
    Ok(Listing {
        path: cwd.to_owned(),
        selected: (!selected.is_empty()).then(|| selected.to_owned()),
        entries,
    })
}

fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains('/') && !name.chars().any(char::is_control)
}

fn split_drop_path(path: &str) -> Result<(&str, Option<&str>)> {
    ensure!(
        workspace::is_directory_path(path) && !path.chars().any(char::is_control),
        "Enter an absolute remote path or a path starting with ~/."
    );
    if path == "~" || path.ends_with('/') {
        return Ok((path, None));
    }
    let (directory, name) = path
        .rsplit_once('/')
        .filter(|(_, name)| valid_name(name))
        .context("Enter a destination name, or end a directory path with /.")?;
    Ok((
        if directory.is_empty() { "/" } else { directory },
        Some(name),
    ))
}

fn drop_destination(path: &str, local: &Path) -> Result<String> {
    let (directory, name) = split_drop_path(path)?;
    if name.is_some() {
        return Ok(path.to_owned());
    }
    let name = local
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| valid_name(name))
        .context("The dropped item must have a valid file or folder name.")?;
    Ok(format!("{}/{name}", directory.trim_end_matches('/')))
}

fn drop_path_in_folder(path: &str, folder: &str) -> String {
    let name = split_drop_path(path).ok().and_then(|(_, name)| name);
    format!(
        "{}/{}",
        folder.trim_end_matches('/'),
        name.unwrap_or_default()
    )
}

fn list_local(path: &str, files: bool) -> Result<Listing> {
    let path = local_path(path)?;
    let (path, selected) = if files && path.is_file() {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .context("Invalid file name.")?;
        ensure!(valid_name(name), "Invalid file name.");
        (
            path.parent().context("Missing source folder.")?,
            Some(name.to_owned()),
        )
    } else {
        (path.as_path(), None)
    };
    let path =
        fs::canonicalize(path).with_context(|| format!("Cannot open {}.", path.display()))?;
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
    Ok(Listing {
        path,
        selected,
        entries,
    })
}

impl Workspace {
    pub(super) fn begin_drop_upload(
        &mut self,
        workspace: WorkspaceId,
        pane: Option<u64>,
        paths: &[String],
        ctx: &mut ViewContext<Self>,
    ) {
        let request = (|| {
            let [path] = paths else {
                anyhow::bail!("Drop one file or folder at a time to upload.");
            };
            let path = PathBuf::from(path);
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| valid_name(name))
                .context("The dropped item must have a valid file or folder name.")?
                .to_owned();
            ensure!(
                path.is_absolute(),
                "The dropped item must have an absolute path."
            );
            let transport = self
                .panel
                .transport(workspace)
                .map_err(anyhow::Error::msg)?
                .context("An active SSH connection is required to upload files.")?;
            Ok::<_, anyhow::Error>((transport, path, name))
        })();
        let (transport, local, name) = match request {
            Ok(request) => request,
            Err(error) => {
                self.panel.report_error(error.to_string());
                ctx.notify();
                return;
            }
        };
        let socket = workspace.socket();
        let directory = self
            .panel
            .config(workspace)
            .working_directory
            .clone()
            .unwrap_or_else(|| "~".into());
        self.panel.cancel();
        self.find = None;
        self.link = Default::default();
        self.marked.clear();
        let (cancel, cancellation) = async_channel::bounded(1);
        let mut picker = Picker::new(String::new(), None, None);
        let id = picker.id;
        picker.state = State::ResolvingDrop {
            local: local.clone(),
            cancel,
        };
        self.panel.picker = Some(picker);
        ctx.spawn(
            async move {
                let Some(directory) = cancellable(&cancellation, async {
                    if let Some(pane) = pane {
                        tmux::remote_pane_directory(&transport, &socket, pane).await
                    } else {
                        Ok(ssh_listing(&transport, &directory, RemoteMode::Resolve)
                            .await?
                            .path)
                    }
                })
                .await?
                else {
                    return Ok(None);
                };
                let remote = Path::new(&directory).join(name);
                let remote = remote
                    .to_str()
                    .context("Invalid upload destination")?
                    .to_owned();
                Ok::<_, anyhow::Error>(Some((transport, local, remote)))
            },
            move |view, result, ctx| {
                let Some(picker) = view.panel.picker.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                match result {
                    Ok(Some((transport, local, remote))) => {
                        picker.state = State::ConfirmDrop(DropUpload {
                            workspace,
                            transport,
                            local,
                            destination: Input::from(remote.as_str()),
                        });
                    }
                    Ok(None) => view.panel.picker = None,
                    Err(error) => {
                        view.panel.picker = None;
                        view.panel
                            .report_error(format!("Cannot prepare upload: {error:#}"));
                    }
                }
                ctx.notify();
            },
        );
        ctx.notify();
    }

    fn confirm_drop_upload(&mut self, id: Uuid, ctx: &mut ViewContext<Self>) {
        let Some(picker) = self.panel.picker.as_ref().filter(|p| p.id == id) else {
            return;
        };
        let State::ConfirmDrop(upload) = &picker.state else {
            return;
        };
        let destination = if self.marked.is_empty() {
            drop_destination(upload.destination.as_str(), &upload.local)
        } else {
            Err(anyhow::anyhow!("Finish typing the path before uploading."))
        };
        let destination = match destination {
            Ok(destination) => destination,
            Err(error) => {
                self.panel.picker.as_mut().unwrap().feedback = Some(error.to_string());
                ctx.notify();
                return;
            }
        };
        let transport = match self.panel.transport(upload.workspace) {
            Ok(Some(transport)) if transport == upload.transport => transport,
            _ => {
                self.panel.picker = None;
                self.panel.report_error(
                    "The SSH connection changed. Drop the item again after reconnecting.".into(),
                );
                ctx.notify();
                return;
            }
        };
        let target = TransferTarget {
            host: Some(transport.host().to_owned()),
            path: destination.clone(),
        };
        let local = upload.local.clone();
        self.run_copy(
            Direction::Upload,
            target,
            move |cancel, progress| async move {
                let remote = if let Some(relative) = destination.strip_prefix("~/") {
                    let Some(home) =
                        cancellable(&cancel, ssh_listing(&transport, "~", RemoteMode::Resolve))
                            .await?
                    else {
                        return Ok((Outcome::Cancelled, destination));
                    };
                    Path::new(&home.path)
                        .join(relative.trim_start_matches('/'))
                        .into_os_string()
                        .into_string()
                        .map_err(|_| anyhow::anyhow!("Invalid upload destination"))?
                } else {
                    destination
                };
                let result = transport
                    .upload_drop(&local, &remote, &cancel, &progress)
                    .await?;
                Ok((result, remote))
            },
            ctx,
        );
        ctx.notify();
    }

    pub(super) fn begin_transfer(
        &mut self,
        workspace: WorkspaceId,
        direction: Direction,
        preset: Option<&RemotePath>,
        upload_pane: Option<u64>,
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
        let initial = preset.and_then(|preset| {
            let path = Path::new(&preset.path);
            let name = path.file_name()?.to_str()?;
            (path.is_absolute() && valid_name(name)).then_some((
                preset,
                path.parent()?.to_str()?,
                name,
            ))
        });
        let (path, selected) = match (direction, initial) {
            (Direction::Download, Some((_, path, name))) => {
                (path.to_owned(), Some(name.to_owned()))
            }
            (Direction::Download, None) => (start_dir.clone(), None),
            (Direction::Upload, _) => ("~".into(), None),
        };
        let destination_dir = match direction {
            Direction::Upload => start_dir,
            Direction::Download
                if std::env::home_dir().is_some_and(|home| home.join("Downloads").is_dir()) =>
            {
                "~/Downloads".into()
            }
            Direction::Download => "~".into(),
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
            transport: transport.clone(),
            direction,
            destination_dir: Ok(destination_dir),
            destination: None,
        });
        if direction == Direction::Download
            && let Some((preset, _, name)) = initial.filter(|(preset, _, _)| preset.confirmed_file)
        {
            picker.set_source(preset.path.clone(), name);
        }
        if let Some(pane) = upload_pane {
            let id = picker.id;
            let socket = workspace.socket();
            let (cancel, cancellation) = async_channel::bounded(1);
            picker.state = State::ResolvingPaneDirectory(cancel);
            self.panel.picker = Some(picker);
            ctx.spawn(
                async move {
                    cancellable(
                        &cancellation,
                        tmux::remote_pane_directory(&transport, &socket, pane),
                    )
                    .await
                },
                move |view, result, ctx| {
                    let Some(transfer) = view
                        .panel
                        .picker
                        .as_mut()
                        .filter(|p| p.id == id)
                        .and_then(|p| p.transfer.as_mut())
                    else {
                        return;
                    };
                    transfer.destination_dir = match result {
                        Ok(Some(path)) => Ok(path),
                        Ok(None) => return,
                        Err(err) => Err(format!(
                            "Cannot use the tmux pane directory: {err:#}\nChoose a remote folder to continue."
                        )),
                    };
                    view.load_directory(ctx);
                    ctx.notify();
                },
            );
        } else {
            self.panel.picker = Some(picker);
            self.load_directory(ctx);
        }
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
                            view.ssh_connection_lost(connection_id, format!("{err:#}"));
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
                    let mode = if files { RemoteMode::Files } else { RemoteMode::Folders };
                    ssh_listing(&transport, &path, mode).await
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
                    Ok(listing) => {
                        picker.path = listing.path;
                        if let Some(name) = listing.selected {
                            picker.hidden |= name.starts_with('.');
                            picker.selected = Some(name);
                        }
                        State::Ready(
                            listing
                                .entries
                                .into_iter()
                                .map(|entry| (entry, Default::default()))
                                .collect(),
                        )
                    }
                    Err(err) => State::Error(format!("{err:#}")),
                };
                if matches!(picker.state, State::Ready(_)) && picker.choosing_file() {
                    if picker.selected_file().is_some() {
                        picker.reveal_selection();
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
            Action::Cancel | Action::Dismiss => {
                if matches!(action, Action::Dismiss) && picker.location.take().is_some() {
                    picker.feedback = None;
                } else if let State::Copying { cancel, .. } = &picker.state {
                    cancel.close();
                } else if let Some(upload) = picker.drop_browser.take() {
                    picker.return_to_drop(upload, false);
                } else {
                    if let State::ResolvingDrop { cancel, .. }
                    | State::ResolvingPaneDirectory(cancel) = &picker.state
                    {
                        cancel.close();
                    }
                    self.panel.picker = None;
                }
                self.marked.clear();
            }
            Action::BrowseDrop(id)
                if *id == picker.id && matches!(picker.state, State::ConfirmDrop(_)) =>
            {
                if !self.marked.is_empty() {
                    picker.feedback = Some("Finish typing the path before browsing.".into());
                } else {
                    let State::ConfirmDrop(upload) =
                        std::mem::replace(&mut picker.state, State::Loading)
                    else {
                        unreachable!();
                    };
                    let path = split_drop_path(upload.destination.as_str())
                        .map_or("~", |(directory, _)| directory);
                    let mut browser =
                        Picker::new(path.to_owned(), None, Some(upload.transport.clone()));
                    browser.drop_browser = Some(upload);
                    *picker = browser;
                    self.load_directory(ctx);
                }
            }
            Action::BrowseDrop(_) => return,
            Action::ConfirmDrop(id) => {
                self.confirm_drop_upload(*id, ctx);
                return;
            }
            Action::CopyTarget => {
                if let State::Complete { target, .. } = &picker.state {
                    crate::copy_text(ctx, &target.path);
                }
            }
            #[cfg(target_os = "macos")]
            Action::RevealTarget => {
                let State::Complete { target, .. } = &picker.state else {
                    return;
                };
                if target.host.is_some() {
                    return;
                }
                let id = picker.id;
                let path = target.path.clone();
                picker.feedback = None;
                ctx.spawn(
                    async move {
                        let output = Command::new("/usr/bin/open")
                            .arg("-R")
                            .arg(path)
                            .output()
                            .await?;
                        ensure!(
                            output.status.success(),
                            "{} ({})",
                            String::from_utf8_lossy(&output.stderr).trim(),
                            output.status
                        );
                        Ok::<_, anyhow::Error>(())
                    },
                    move |view, result, ctx| {
                        if let Err(err) = result {
                            let message = format!("Cannot show the file in Finder: {err:#}");
                            if let Some(picker) = view.panel.picker.as_mut().filter(|p| p.id == id) {
                                picker.feedback = Some(message);
                            } else {
                                view.panel.report_error(message);
                            }
                            ctx.notify();
                        }
                    },
                );
            }
            _ if matches!(
                picker.state,
                State::ResolvingPaneDirectory(_)
                    | State::ResolvingDrop { .. }
                    | State::ConfirmDrop(_)
                    | State::Copying { .. }
                    | State::Complete { .. }
            ) =>
            {
                return;
            }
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
                self.marked.clear();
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
                    let kind = if picker.choosing_file() {
                        "file or folder"
                    } else {
                        "folder"
                    };
                    picker.feedback = Some(format!(
                        "Enter an absolute {kind} path or a path starting with ~/."
                    ));
                }
            }
            Action::Choose(name) | Action::OpenFile(name) if picker.choosing_file() => {
                picker.selected = Some(name.clone());
                picker.location = None;
                picker.feedback = None;
                self.marked.clear();
                if matches!(action, Action::OpenFile(_)) {
                    self.select_transfer_path(ctx);
                    return;
                }
            }
            Action::Choose(_) | Action::OpenFile(_) => return,
            Action::Retry if matches!(picker.state, State::Error(_)) => {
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
            Action::Retry => return,
            Action::Hidden => {
                picker.hidden = !picker.hidden;
                picker.scroll = Default::default();
                picker.reveal_selection();
            }
            Action::Select => {
                if matches!(picker.state, State::Ready(_)) {
                    if let Some(upload) = picker.drop_browser.take() {
                        picker.return_to_drop(upload, true);
                        self.marked.clear();
                    } else if picker.is_transfer() {
                        self.select_transfer_path(ctx);
                        return;
                    } else {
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
        }
        ctx.notify();
    }

    fn select_transfer_path(&mut self, ctx: &mut ViewContext<Self>) {
        let picker = self.panel.picker.as_mut().unwrap();
        if picker.choosing_file() {
            let Some(name) = picker.selected_file().map(str::to_owned) else {
                return;
            };
            picker.set_source(picker.child_path(&name), &name);
            if matches!(picker.state, State::Loading) {
                self.load_directory(ctx);
            }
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
            let target = picker
                .target_path()
                .context("Enter a file name without slashes or control characters.")?;
            let transport = self
                .panel
                .transport(transfer.workspace)
                .ok()
                .flatten()
                .filter(|t| *t == transfer.transport)
                .context(
                    "The SSH connection changed. Close this picker and start the transfer again.",
                )?;
            let target = TransferTarget {
                path: target,
                host: (transfer.direction == Direction::Upload)
                    .then(|| transport.host().to_owned()),
            };
            let (local, remote) = match transfer.direction {
                Direction::Upload => (destination.source.clone(), target.path.clone()),
                Direction::Download => (target.path.clone(), destination.source.clone()),
            };
            Ok::<_, anyhow::Error>((transport, transfer.direction, local, remote, target))
        })();
        let (transport, direction, local, remote, target) = match request {
            Ok(request) => request,
            Err(error) => {
                self.panel.picker.as_mut().unwrap().feedback = Some(error.to_string());
                return;
            }
        };
        self.run_copy(
            direction,
            target,
            move |cancel, progress| async move {
                let result = transport
                    .transfer_file(direction, Path::new(&local), &remote, &cancel, &progress)
                    .await?;
                let path = if direction == Direction::Upload {
                    remote
                } else {
                    local
                };
                Ok((result, path))
            },
            ctx,
        );
    }

    fn run_copy<F>(
        &mut self,
        direction: Direction,
        target: TransferTarget,
        copy: impl FnOnce(Receiver<()>, Sender<Progress>) -> F,
        ctx: &mut ViewContext<Self>,
    ) where
        F: Future<Output = Result<(Outcome, String)>> + Send + 'static,
    {
        let picker = self.panel.picker.as_mut().unwrap();
        let id = picker.id;
        let (cancel, cancellation) = async_channel::bounded(1);
        let (progress_tx, progress_rx) = async_channel::bounded(2);
        let display = transfer_path_label(&target.path, target.host.as_deref());
        picker.feedback = None;
        let previous = std::mem::replace(
            &mut picker.state,
            State::Copying {
                cancel,
                progress: None,
                direction,
                target: display.clone(),
            },
        );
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
        ctx.spawn(copy(cancellation, progress_tx), move |view, result, ctx| {
            let Some(picker) = view.panel.picker.as_mut().filter(|p| p.id == id) else {
                return;
            };
            let message = match result {
                Ok((Outcome::Saved(bytes), path)) => {
                    picker.state = State::Complete {
                        target: TransferTarget { path, ..target },
                        bytes,
                    };
                    ctx.notify();
                    return;
                }
                Ok((Outcome::Cancelled, _)) if picker.transfer.is_none() => {
                    view.panel.picker = None;
                    ctx.notify();
                    return;
                }
                Err(err) if err.is::<DestinationExists>() => {
                    picker.state = previous;
                    if let State::ConfirmDrop(upload) = &mut picker.state {
                        upload.destination.select_filename();
                    } else if matches!(picker.state, State::Ready(_)) {
                        picker.filename_focused = true;
                        if let Some(input) = picker.input() {
                            input.select_all();
                        }
                    }
                    picker.feedback = Some(format!("{err:#}"));
                    ctx.notify();
                    return;
                }
                Err(err) if picker.transfer.is_none() => {
                    view.panel.picker = None;
                    view.panel
                        .report_error(format!("Cannot upload {display}: {err:#}"));
                    ctx.notify();
                    return;
                }
                Ok((Outcome::Cancelled, _)) => "Transfer cancelled.".into(),
                Err(err) => format!("Cannot save {display}: {err:#}"),
            };
            picker.feedback = Some(message);
            view.load_directory(ctx);
            ctx.notify();
        });
    }

    pub(crate) fn picker_key(&mut self, key: &Keystroke, ctx: &mut ViewContext<Self>) {
        let picker = self.panel.picker.as_mut().unwrap();
        let browsing = picker.is_transfer()
            && matches!(picker.state, State::Ready(_))
            && picker.location.is_none()
            && !(key.cmd || key.ctrl || key.alt || key.meta);
        let action = match key.key.as_str() {
            "escape" => Action::Dismiss,
            "enter" | "numpadenter" => picker.return_action(),
            "l" | "L" if picker.is_transfer() && is_text_shortcut(key) && !key.shift => {
                if let Some(location) = &mut picker.location {
                    location.select_all();
                    self.marked.clear();
                    return;
                }
                Action::Location
            }
            "up" | "down" if browsing && !key.shift => {
                picker.move_selection(key.key == "down");
                self.marked.clear();
                return;
            }
            "tab"
                if browsing
                    && picker
                        .transfer
                        .as_ref()
                        .is_some_and(|t| t.destination.is_some()) =>
            {
                picker.filename_focused = !picker.filename_focused;
                self.marked.clear();
                return;
            }
            "backspace" if browsing && !picker.filename_focused && !key.shift => {
                let Some(action) = picker.parent_action() else {
                    return;
                };
                action
            }
            _ => return,
        };
        self.picker_action(&action, ctx);
    }

    pub(crate) fn picker_view(&self) -> Box<dyn Element> {
        let picker = self.panel.picker.as_ref().unwrap();
        let colors = self.colors;
        let ui = self.ui;
        let control = |mouse: &MouseStateHandle,
                       label: String,
                       action: Action,
                       selected: bool,
                       entry: Option<&Entry>| {
            let folder = matches!(entry, Some(Entry::Folder(_)));
            let entry = entry.is_some();
            Hoverable::new(mouse.clone(), move |state| {
                let hovered = state.is_hovered();
                let background = if selected {
                    colors.active_surface()
                } else {
                    colors.overlay(if hovered { 26 } else { 12 })
                };
                let text = Text::new_inline(label, ui, 13.)
                    .with_clip(ClipConfig::ellipsis())
                    .with_color(colors.fg)
                    .copyable();
                let content = if entry {
                    let leading = if folder {
                        tinted_icon(colors.muted, "folder.svg", 14.)
                    } else {
                        ConstrainedBox::new(Empty::new().finish())
                            .with_width(14.)
                            .with_height(0.)
                            .finish()
                    };
                    let mut row = Flex::row()
                        .with_cross_axis_alignment(CrossAxisAlignment::Center)
                        .with_spacing(8.)
                        .with_child(leading)
                        .with_child(Expanded::new(1., text).finish());
                    if folder {
                        row.add_child(tinted_icon(colors.muted, "chevron-right.svg", 12.));
                    }
                    row.finish()
                } else {
                    text
                };
                Container::new(content)
                    .with_horizontal_padding(8.)
                    .with_vertical_padding(6.)
                    .with_background_color(background)
                    .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)))
                    .finish()
            })
            .on_click(move |ctx, _, _| {
                ctx.dispatch_typed_action(crate::Action::Picker(action.clone()))
            })
            .with_cursor(warpui::platform::Cursor::PointingHand)
        };
        let button = |mouse: &MouseStateHandle, label: String, action: Action| {
            control(mouse, label, action, false, None).finish()
        };
        let dialog_button = |mouse: &MouseStateHandle, label: String, action, style| {
            action_button(
                colors,
                ui,
                mouse,
                label,
                crate::Action::Picker(action),
                style,
            )
        };
        let message = |value: String| {
            Text::new(value, ui, 13.)
                .with_color(colors.muted)
                .copyable()
        };
        let path_clip = ClipConfig {
            direction: ClipDirection::Start,
            ..ClipConfig::ellipsis()
        };
        let path_label = |value| {
            Text::new_inline(value, ui, 13.)
                .with_color(colors.fg)
                .with_clip(path_clip)
                .copyable()
        };
        let transfer_target = |target| {
            SavePosition::new(path_label(target), "picker_transfer_target")
                .for_single_frame()
                .finish()
        };
        let caption = |value: &str| dialog_caption(colors, ui, value);
        let input = |input: &Input, active: bool, key: &str| {
            let field = input.view(
                ui,
                13.,
                colors,
                if active { &self.marked } else { "" },
                Some((FormField::Name, active)),
                true,
            );
            let field = input_frame(colors, field, active);
            SavePosition::new(input.with_text_cursor(field), key)
                .for_single_frame()
                .finish()
        };
        let [home, up, hidden, cancel, primary, back, location, go, copy, _reveal] = &picker.buttons;
        let confirming_drop = matches!(
            picker.state,
            State::ResolvingDrop { .. } | State::ConfirmDrop(_)
        );
        let cancelling =
            matches!(&picker.state, State::Copying { cancel, .. } if cancel.is_closed());
        let mut body = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_spacing(12.);
        let mut actions = Flex::row()
            .with_main_axis_size(MainAxisSize::Min)
            .with_spacing(8.);
        let mut list = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_spacing(3.);
        let browsing = matches!(
            picker.state,
            State::Ready(_) | State::Loading | State::Error(_) | State::ChooseDestination(_)
        );
        let transfer = picker.transfer.as_ref();
        let title = if matches!(picker.state, State::Complete { .. }) {
            "Transfer complete".into()
        } else if let Some(transfer) = transfer {
            format!("{} File — {}", transfer.verb(), transfer.transport.host())
        } else if let Some(upload) = &picker.drop_browser {
            format!("Select Destination — {}", upload.transport.host())
        } else if confirming_drop {
            "Confirm SSH Upload".into()
        } else if picker.is_transfer() {
            "Upload to SSH".into()
        } else {
            picker.config.as_ref().map_or_else(
                || "Select Folder".into(),
                |config| format!("Select Folder — {}", config.host),
            )
        };
        body.add_child(dialog_title(colors, ui, title));
        if browsing && let Some(transfer) = transfer {
            let side = if transfer.is_remote_side() {
                transfer.transport.host()
            } else {
                "This computer"
            };
            let step = if transfer.destination.is_some() {
                "Destination"
            } else {
                "Choose a file"
            };
            body.add_child(message(format!("{step} · {side}")));
            if let Some(dest) = &transfer.destination {
                let source = transfer.path_label(&dest.source, !transfer.is_remote_side());
                body.add_child(
                    Flex::row()
                        .with_spacing(6.)
                        .with_cross_axis_alignment(CrossAxisAlignment::Center)
                        .with_child(caption("Source"))
                        .with_child(
                            Expanded::new(
                                1.,
                                Text::new_inline(source, ui, 13.)
                                    .with_clip(path_clip)
                                    .with_color(colors.muted)
                                    .copyable(),
                            )
                            .finish(),
                        )
                        .with_child(
                            SavePosition::new(
                                dialog_button(
                                    back,
                                    "Change Source…".into(),
                                    Action::Back,
                                    ButtonStyle::Secondary,
                                ),
                                "picker_change_source",
                            )
                            .for_single_frame()
                            .finish(),
                        )
                        .finish(),
                );
            }
        }
        if let Some(path) = &picker.location {
            body.add_child(message(if picker.choosing_file() {
                "Enter or paste a file or folder path.".into()
            } else {
                "Enter or paste a folder path.".into()
            }));
            body.add_child(
                Flex::row()
                    .with_spacing(6.)
                    .with_child(
                        Expanded::new(1., input(path, true, "picker_location_input")).finish(),
                    )
                    .with_child(dialog_button(
                        go,
                        "Go".into(),
                        Action::Go,
                        ButtonStyle::Primary,
                    ))
                    .with_child(dialog_button(
                        location,
                        "Browse".into(),
                        Action::Location,
                        ButtonStyle::Secondary,
                    ))
                    .finish(),
            );
        } else if matches!(
            picker.state,
            State::Ready(_) | State::Error(_) | State::ChooseDestination(_)
        ) {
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
            if let Some(action) = picker.parent_action() {
                row.add_child(button(up, "↑ Up".into(), action));
            }
            if picker.is_transfer() {
                let shortcut = if cfg!(target_os = "macos") {
                    "⌘L"
                } else {
                    "Ctrl+L"
                };
                row.add_child(
                    SavePosition::new(
                        button(location, format!("Go to…  {shortcut}"), Action::Location),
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
            State::Error(err) => list.add_child(validation_message(colors, ui, err)),
            State::ResolvingPaneDirectory(_) => {
                list.add_child(message("Checking the tmux pane directory…".into()));
            }
            State::ChooseDestination(err) => list.add_child(
                SavePosition::new(message(err.clone()), "picker_destination_required")
                    .for_single_frame()
                    .finish(),
            ),
            State::Ready(_) => {
                for (entry, mouse) in picker.visible_entries() {
                    let name = entry.name();
                    let selected = picker.selected.as_deref() == Some(name);
                    let action = match entry {
                        Entry::Folder(_) => Action::Open(picker.child_path(name)),
                        Entry::File(_) => Action::Choose(name.into()),
                    };
                    let mut row = control(mouse, name.into(), action, selected, Some(entry));
                    if matches!(entry, Entry::File(_)) {
                        let name = name.to_owned();
                        row = row.on_double_click(move |ctx, _, _| {
                            ctx.dispatch_typed_action(crate::Action::Picker(Action::OpenFile(
                                name.clone(),
                            )))
                        });
                    }
                    list.add_child(
                        SavePosition::new(row.finish(), &format!("picker_entry_{name}"))
                            .for_single_frame()
                            .finish(),
                    );
                }
                if picker.visible_entries().next().is_none() {
                    list.add_child(message(if picker.choosing_file() {
                        "No files or subfolders".into()
                    } else {
                        "No subfolders".into()
                    }));
                }
            }
            State::ResolvingDrop { local, .. } | State::ConfirmDrop(DropUpload { local, .. }) => {
                let group = || {
                    Flex::column()
                        .with_main_axis_size(MainAxisSize::Min)
                        .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
                        .with_spacing(4.)
                };
                list = list.with_spacing(12.);
                list.add_child(
                    group()
                        .with_child(caption("From"))
                        .with_child(
                            SavePosition::new(
                                path_label(local.display().to_string()),
                                "drop_upload_source",
                            )
                            .for_single_frame()
                            .finish(),
                        )
                        .finish(),
                );
                if let State::ConfirmDrop(upload) = &picker.state {
                    let browse = icon_button(
                        colors,
                        ui,
                        location,
                        "folder.svg",
                        "Browse remote folders",
                        ButtonTooltipPosition::AboveRight,
                        crate::Action::Picker(Action::BrowseDrop(picker.id)),
                    );
                    let mut destination = group().with_child(
                        Flex::row()
                            .with_main_axis_size(MainAxisSize::Max)
                            .with_main_axis_alignment(MainAxisAlignment::SpaceBetween)
                            .with_cross_axis_alignment(CrossAxisAlignment::Center)
                            .with_spacing(8.)
                            .with_child(caption("To"))
                            .with_child(
                                Shrinkable::new(1., caption(upload.transport.host())).finish(),
                            )
                            .finish(),
                    );
                    destination.add_child(
                        Flex::row()
                            .with_spacing(8.)
                            .with_cross_axis_alignment(CrossAxisAlignment::Center)
                            .with_child(
                                Expanded::new(
                                    1.,
                                    input(&upload.destination, true, "drop_upload_destination"),
                                )
                                .finish(),
                            )
                            .with_child(
                                SavePosition::new(browse, "drop_upload_browse")
                                    .for_single_frame()
                                    .finish(),
                            )
                            .finish(),
                    );
                    if let Some(error) = &picker.feedback {
                        destination.add_child(
                            SavePosition::new(
                                validation_message(colors, ui, error),
                                "drop_upload_error",
                            )
                            .for_single_frame()
                            .finish(),
                        );
                    }
                    list.add_child(destination.finish());
                } else {
                    list.add_child(message("Checking destination…".into()));
                }
            }
            State::Copying {
                progress,
                direction,
                target,
                ..
            } => {
                list = list.with_spacing(8.);
                let status = match progress {
                    _ if cancelling => "Cancelling transfer…",
                    None => "Preparing transfer…",
                    Some(p) if p.copied >= p.total => "Finishing transfer…",
                    Some(_) if *direction == Direction::Upload => "Uploading…",
                    Some(_) => "Downloading…",
                };
                let percent = progress.and_then(transfer_percent);
                list.add_child(transfer_target(target.clone()));
                list.add_child(
                    SavePosition::new(
                        progress_track(
                            colors,
                            percent.unwrap_or(if progress.is_some() { 100 } else { 0 }),
                        ),
                        "picker_progress",
                    )
                    .for_single_frame()
                    .finish(),
                );
                let mut summary = Flex::row()
                    .with_main_axis_size(MainAxisSize::Max)
                    .with_main_axis_alignment(MainAxisAlignment::SpaceBetween)
                    .with_cross_axis_alignment(CrossAxisAlignment::Center)
                    .with_spacing(8.)
                    .with_child(caption(status));
                if let (Some(progress), Some(percent)) = (progress, percent) {
                    summary.add_child(dialog_caption(
                        colors,
                        ui,
                        format!(
                            "{} of {} · {percent}%",
                            display_size(progress.copied),
                            display_size(progress.total)
                        ),
                    ));
                }
                let summary = summary.finish();
                if progress.is_some_and(|p| p.copied > 0 && p.copied < p.total) {
                    list.add_child(
                        SavePosition::new(summary, "transfer_in_progress")
                            .for_single_frame()
                            .finish(),
                    );
                } else {
                    list.add_child(summary);
                }
            }
            State::Complete { target, bytes } => {
                list = list.with_spacing(5.);
                list.add_child(dialog_caption(
                    colors,
                    ui,
                    format!("Saved {}", display_size(*bytes)),
                ));
                list.add_child(transfer_target(transfer_path_label(
                    &target.path,
                    target.host.as_deref(),
                )));
                if let Some(error) = &picker.feedback {
                    list.add_child(validation_message(colors, ui, error));
                }
                #[cfg(target_os = "macos")]
                if target.host.is_none() {
                    actions.add_child(
                        SavePosition::new(
                            dialog_button(
                                _reveal,
                                "Show in Finder".into(),
                                Action::RevealTarget,
                                ButtonStyle::Secondary,
                            ),
                            "picker_show_in_finder",
                        )
                        .for_single_frame()
                        .finish(),
                    );
                }
                actions.add_child(
                    SavePosition::new(
                        dialog_button(
                            copy,
                            if target.host.is_some() {
                                "Copy Remote Path"
                            } else {
                                "Copy Local Path"
                            }
                            .into(),
                            Action::CopyTarget,
                            ButtonStyle::Secondary,
                        ),
                        "picker_copy_path",
                    )
                    .for_single_frame()
                    .finish(),
                );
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
            if let Some(transfer) = transfer
                && matches!(picker.state, State::Ready(_))
                && picker.location.is_none()
            {
                let hint = if transfer.destination.is_some() {
                    "↑/↓ Browse folders · Tab Switch focus"
                } else {
                    "↑/↓ Select · Return Open or Next"
                };
                body.add_child(
                    Text::new_inline(hint, ui, 11.)
                        .with_color(colors.muted)
                        .finish(),
                );
                if let Some(dest) = &transfer.destination {
                    body.add_child(caption("File name"));
                    body.add_child(input(
                        &dest.filename,
                        picker.filename_focused,
                        "transfer_filename",
                    ));
                    let preview = picker.target_path().map_or_else(
                        || "Enter a file name to see where it will be saved.".into(),
                        |target| {
                            format!(
                                "Save as: {}",
                                transfer.path_label(&target, transfer.is_remote_side())
                            )
                        },
                    );
                    body.add_child(message(preview));
                }
            }
            if let Some(err) = &picker.feedback {
                body.add_child(
                    SavePosition::new(validation_message(colors, ui, err), "picker_feedback")
                        .for_single_frame()
                        .finish(),
                );
            }
        } else {
            body.add_child(list.finish());
        }
        if !cancelling {
            let complete = matches!(picker.state, State::Complete { .. });
            actions.add_child(
                SavePosition::new(
                    dialog_button(
                        cancel,
                        if complete { "Done" } else { "Cancel" }.into(),
                        Action::Cancel,
                        if complete {
                            ButtonStyle::Primary
                        } else {
                            ButtonStyle::Secondary
                        },
                    ),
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
            State::ConfirmDrop(_) => Some(("Upload".into(), Action::ConfirmDrop(picker.id))),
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
            let action = dialog_button(primary, label, action, ButtonStyle::Primary);
            actions.add_child(
                SavePosition::new(action, "picker_primary")
                    .for_single_frame()
                    .finish(),
            );
        }
        if !cancelling {
            let mut footer = Flex::row()
                .with_main_axis_size(MainAxisSize::Max)
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_spacing(8.);
            if matches!(picker.state, State::Ready(_)) {
                footer = footer
                    .with_main_axis_alignment(MainAxisAlignment::SpaceBetween)
                    .with_child(
                        SavePosition::new(
                            dialog_button(
                                hidden,
                                if picker.hidden {
                                    "✓ Show hidden"
                                } else {
                                    "Show hidden"
                                }
                                .into(),
                                Action::Hidden,
                                if picker.hidden {
                                    ButtonStyle::Selected
                                } else {
                                    ButtonStyle::Secondary
                                },
                            ),
                            "picker_hidden",
                        )
                        .for_single_frame()
                        .finish(),
                    );
            } else {
                footer = footer.with_main_axis_alignment(MainAxisAlignment::End);
            }
            body.add_child(footer.with_child(actions.finish()).finish());
        }
        ConstrainedBox::new(
            crate::sidebar::floating_panel(colors, body.finish())
                .with_uniform_padding(18.)
                .finish(),
        )
        .with_width(460.)
        .finish()
    }
}

fn transfer_percent(progress: Progress) -> Option<u8> {
    let total = progress.total;
    (total > 0).then(|| (u128::from(progress.copied.min(total)) * 100 / u128::from(total)) as u8)
}

fn progress_track(colors: Colors, percent: u8) -> Box<dyn Element> {
    let radius = CornerRadius::with_all(Radius::Pixels(3.));
    let mut track = Flex::row().with_main_axis_size(MainAxisSize::Max);
    if percent > 0 {
        track.add_child(
            Expanded::new(
                f32::from(percent),
                Rect::new()
                    .with_background(Fill::Solid(colors.accent))
                    .with_corner_radius(radius)
                    .finish(),
            )
            .finish(),
        );
    }
    if percent < 100 {
        track.add_child(Expanded::new(f32::from(100 - percent), Empty::new().finish()).finish());
    }
    ConstrainedBox::new(
        Container::new(track.finish())
            .with_background_color(colors.overlay(22))
            .with_corner_radius(radius)
            .finish(),
    )
    .with_height(5.)
    .finish()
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
    fn transfer_percentage_handles_empty_and_large_transfers() {
        assert_eq!(
            transfer_percent(Progress {
                copied: 0,
                total: 0
            }),
            None
        );
        assert_eq!(
            transfer_percent(Progress {
                copied: u64::MAX - 1,
                total: u64::MAX
            }),
            Some(99),
        );
        assert_eq!(
            transfer_percent(Progress {
                copied: u64::MAX,
                total: u64::MAX
            }),
            Some(100),
        );
    }

    #[test]
    fn drop_destination_supports_renames_and_directories() {
        let local = Path::new("/local/dropped 'file'.bin");
        for (path, expected) in [
            ("/remote/new name.bin", "/remote/new name.bin"),
            (
                "/remote/another folder/",
                "/remote/another folder/dropped 'file'.bin",
            ),
            ("~/uploads/", "~/uploads/dropped 'file'.bin"),
            ("~", "~/dropped 'file'.bin"),
            ("/", "/dropped 'file'.bin"),
        ] {
            assert_eq!(drop_destination(path, local).unwrap(), expected);
        }
    }

    #[test]
    fn drop_destination_rejects_ambiguous_remote_paths() {
        let local = Path::new("/local/file.bin");
        for path in [
            "",
            "relative/name",
            "~other/file",
            "/remote/..",
            "/remote/line\nbreak",
        ] {
            assert!(drop_destination(path, local).is_err(), "{path:?}");
        }
    }

    #[test]
    fn drop_folder_picker_keeps_the_edited_name_or_directory_intent() {
        assert_eq!(
            split_drop_path("~/old folder/renamed file").unwrap(),
            ("~/old folder", Some("renamed file")),
        );
        assert_eq!(split_drop_path("/renamed file").unwrap().0, "/");
        for (path, folder, expected) in [
            (
                "~/old folder/renamed file",
                "/target",
                "/target/renamed file",
            ),
            ("/before/", "/target", "/target/"),
            ("", "/target", "/target/"),
            ("/before/renamed file", "/", "/renamed file"),
        ] {
            assert_eq!(drop_path_in_folder(path, folder), expected);
        }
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
            Listing {
                path: folder.to_string_lossy().into_owned(),
                selected: None,
                entries: vec![
                    Entry::Folder("..hidden".into()),
                    Entry::Folder(".config".into())
                ],
            }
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
        let listing = block_on(list_remote(
            command,
            &format!("~/{name}"),
            RemoteMode::Folders,
        ))
        .unwrap();
        assert_eq!(Path::new(&listing.path), folder);
        assert_eq!(listing.selected, None);
        assert_eq!(
            listing.entries,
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
                RemoteMode::Folders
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
        assert_eq!(list_local(folder, true).unwrap().entries, expected);
        assert_eq!(
            block_on(list_remote(shell(), folder, RemoteMode::Files))
                .unwrap()
                .entries,
            expected
        );
        drop(special);
    }

    #[test]
    fn remote_upload_resolves_home_relative_directory_without_listing() {
        let home = tempfile::tempdir().unwrap();
        let name = "drop '(work)' $HOME";
        let target = home.path().canonicalize().unwrap().join(name);
        fs::create_dir_all(target.join("child")).unwrap();
        let mut command = shell();
        command.env("HOME", home.path());
        let resolved = block_on(list_remote(
            command,
            &format!("~/{name}"),
            RemoteMode::Resolve,
        ))
        .unwrap();
        assert_eq!(Path::new(&resolved.path), target);
        assert!(resolved.entries.is_empty());
    }

    #[test]
    fn pasted_file_path_opens_its_parent_and_selects_its_literal_name() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().canonicalize().unwrap();
        let name = ".release ' [1] $HOME.bin";
        let path = folder.join(name);
        fs::write(&path, b"").unwrap();
        let mut command = shell();
        command.env("HOME", &folder);
        let expected = Listing {
            path: folder.to_str().unwrap().into(),
            selected: Some(name.into()),
            entries: vec![Entry::File(name.into())],
        };
        assert_eq!(list_local(path.to_str().unwrap(), true).unwrap(), expected);
        assert_eq!(
            block_on(list_remote(
                command,
                &format!("~/{name}"),
                RemoteMode::Files
            ))
            .unwrap(),
            expected
        );
        assert!(list_local(path.to_str().unwrap(), false).is_err());
    }

    #[test]
    fn arrow_selection_skips_hidden_rows_and_return_opens_folders() {
        let mut picker = Picker::new("/source".into(), None, None);
        picker.state = State::Ready(
            [
                Entry::Folder(".hidden".into()),
                Entry::Folder("build".into()),
                Entry::File("notes.txt".into()),
            ]
            .into_iter()
            .map(|entry| (entry, Default::default()))
            .collect(),
        );
        picker.move_selection(true);
        assert!(matches!(picker.return_action(), Action::Open(path) if path == "/source/build"));
        picker.move_selection(true);
        assert_eq!(picker.selected_file(), Some("notes.txt"));
        assert!(matches!(picker.return_action(), Action::Select));
        picker.move_selection(false);
        assert!(matches!(picker.return_action(), Action::Open(path) if path == "/source/build"));
    }
}
