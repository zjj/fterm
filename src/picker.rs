use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, ensure};
use uuid::Uuid;
use warpui::{ViewContext, elements::*, text_layout::ClipConfig};

use crate::{Input, Workspace, sidebar::CopyableText, ssh};

#[derive(Clone, Debug)]
pub(crate) enum Action {
    Cancel,
    Open(String),
    Hidden,
    Retry,
    Select,
}

enum State {
    Loading,
    Ready(Vec<(String, MouseStateHandle)>),
    Error(String),
}

pub(crate) struct Picker {
    id: Uuid,
    config: Option<ssh::Config>,
    private: Option<ssh::Connection>,
    transport: Option<ssh::Transport>,
    path: String,
    hidden: bool,
    state: State,
    scroll: ClippedScrollStateHandle,
    breadcrumbs: ClippedScrollStateHandle,
    buttons: [MouseStateHandle; 5],
    ancestors: Vec<(PathBuf, MouseStateHandle)>,
}

fn initial_directory(value: &str) -> Result<PathBuf> {
    let home = std::env::home_dir().context("Cannot locate your home directory.")?;
    let path = match value.strip_prefix("~/") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(value),
    };
    Ok(if path.is_absolute() && path.is_dir() {
        path
    } else {
        home
    })
}

// Keep the command constant: the requested path is data on stdin, never shell source.
const LIST: &str = r#"sh -c '
IFS= read -r dir || exit 1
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
    if [ -d "$entry" ]; then printf "%s\000" "${entry#./}"; fi
done
'"#;

fn list(mut command: Command, path: &str) -> Result<(String, Vec<String>)> {
    ensure!(!path.chars().any(char::is_control), "Invalid folder name.");
    let mut child = command
        .arg(LIST)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let sent = writeln!(child.stdin.take().unwrap(), "{path}");
    let out = child.wait_with_output()?;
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
    let mut names: Vec<_> = fields
        .filter_map(|bytes| std::str::from_utf8(bytes).ok())
        .filter(|name| {
            !matches!(*name, "" | "." | "..")
                && !name.contains('/')
                && !name.chars().any(char::is_control)
        })
        .map(str::to_owned)
        .collect();
    names.sort();
    Ok((cwd.to_owned(), names))
}

fn list_local(path: &str) -> Result<(String, Vec<String>)> {
    let path = if path == "~" {
        std::env::home_dir().context("Cannot locate your home directory.")?
    } else if let Some(rest) = path.strip_prefix("~/") {
        std::env::home_dir()
            .context("Cannot locate your home directory.")?
            .join(rest)
    } else {
        PathBuf::from(path)
    };
    let path =
        fs::canonicalize(&path).with_context(|| format!("Cannot open {}.", path.display()))?;
    ensure!(path.is_dir(), "{} is not a folder.", path.display());
    let mut names = Vec::new();
    for entry in fs::read_dir(&path).with_context(|| format!("Cannot list {}.", path.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !matches!(name, "." | "..")
            && !name.chars().any(char::is_control)
            && entry.path().is_dir()
        {
            names.push(name.to_owned());
        }
    }
    names.sort();
    let path = path
        .to_str()
        .context("Folder path is not valid UTF-8.")?
        .to_owned();
    Ok((path, names))
}

impl Workspace {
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
        let id = Uuid::new_v4();
        let value = self.panel.directory.as_str().to_owned();
        let path = if config.is_some() {
            if value.starts_with('/') || value.starts_with("~/") {
                value.clone()
            } else {
                "~".into()
            }
        } else {
            match initial_directory(&value) {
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
        self.panel.picker = Some(Picker {
            id,
            config,
            private: None,
            transport,
            path,
            hidden: false,
            state: State::Loading,
            scroll: Default::default(),
            breadcrumbs: Default::default(),
            buttons: Default::default(),
            ancestors: Vec::new(),
        });
        self.load_directory(ctx);
        ctx.notify();
    }

    fn load_directory(&mut self, ctx: &mut ViewContext<Self>) {
        let picker = self.panel.picker.as_mut().unwrap();
        picker.state = State::Loading;
        let id = picker.id;
        if picker.config.is_none() {
            let path = picker.path.clone();
            ctx.spawn(
                async move { list_local(&path) },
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
            return;
        }
        let Some(transport) = picker.transport.clone() else {
            let (connection, events) = ssh::Connection::start(picker.config.clone().unwrap());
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
        };
        let path = picker.path.clone();
        ctx.spawn(
            async move {
                let mut ssh = Command::new("/usr/bin/ssh");
                ssh.args(transport.args(false));
                list(ssh, &path)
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
            Action::Cancel => self.panel.picker = None,
            _ if matches!(picker.state, State::Loading) => return,
            Action::Open(path) => {
                picker.path = path.clone();
                self.load_directory(ctx);
            }
            Action::Retry => {
                if picker.private.is_none() {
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
                    self.panel.directory = Input::from(picker.path.as_str());
                    if matches!(self.panel.menu, Some(crate::Menu::NewWorkspace))
                        && let (Some(config), Some(mut connection)) =
                            (picker.config.take(), picker.private.take())
                    {
                        connection.transport = picker.transport.take();
                        self.panel.preview = Some((config, connection));
                    }
                    self.panel.picker = None;
                }
            }
        }
        ctx.notify();
    }

    pub(crate) fn picker_key(&mut self, key: &str, ctx: &mut ViewContext<Self>) {
        match key {
            "escape" => self.picker_action(&Action::Cancel, ctx),
            "enter" | "numpadenter" => self.picker_action(&Action::Select, ctx),
            _ => {}
        }
    }

    pub(crate) fn picker_view(&self) -> Box<dyn Element> {
        let picker = self.panel.picker.as_ref().unwrap();
        let colors = self.colors;
        let ui = self.ui;
        let button = |mouse: &MouseStateHandle, label: String, action: Action| {
            let primary = matches!(action, Action::Select | Action::Retry);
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
        let [home, up, hidden, cancel, primary] = &picker.buttons;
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
        body.add_child(
            Text::new_inline(
                picker.config.as_ref().map_or_else(
                    || "Select Folder".into(),
                    |config| format!("Select Folder — {}", config.host),
                ),
                ui,
                16.,
            )
            .with_clip(ClipConfig::ellipsis())
            .with_color(colors.fg)
            .copyable(),
        );
        if !matches!(picker.state, State::Loading) {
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
                for (name, mouse) in entries {
                    if !picker.hidden && name.starts_with('.') {
                        continue;
                    }
                    empty = false;
                    let path = Path::new(&picker.path).join(name);
                    list.add_child(button(
                        mouse,
                        format!("{name}  ›"),
                        Action::Open(path.to_string_lossy().into_owned()),
                    ));
                }
                if empty {
                    list.add_child(message("No subfolders".into()));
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
        }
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
            Shrinkable::new(1., ConstrainedBox::new(scroll).with_height(208.).finish()).finish(),
        );
        footer.add_child(button(cancel, "Cancel".into(), Action::Cancel));
        match picker.state {
            State::Ready(_) => {
                footer.add_child(button(primary, "Select Folder".into(), Action::Select))
            }
            State::Error(_) => footer.add_child(button(primary, "Retry".into(), Action::Retry)),
            State::Loading => {}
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

#[cfg(test)]
mod tests {
    use super::*;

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
            list_local(folder.to_str().unwrap()).unwrap(),
            (
                folder.to_string_lossy().into_owned(),
                vec!["..hidden".into(), ".config".into()]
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
        let (cwd, names) = list(command, &format!("~/{name}")).unwrap();
        assert_eq!(Path::new(&cwd), folder);
        assert_eq!(names, [name, "..hidden", ".config"]);
        assert!(list(shell(), folder.join("file").to_str().unwrap()).is_err());
    }
}
