use crate::{Action, Source, Workspace, WorkspaceId};
use pathfinder_geometry::{
    rect::RectF,
    vector::{Vector2F, vec2f},
};
use std::{cell::RefCell, rc::Rc};
use warpui::{
    AfterLayoutContext, AppContext, Element, EventContext, LayoutContext, PaintContext,
    SizeConstraint,
    color::ColorU,
    elements::{Container, Point, SelectableElement, Text},
    event::DispatchedEvent,
    keymap::Keystroke,
    scene::{ClipBounds, CornerRadius, Radius},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Target {
    SidebarToggle,
    Workspace(WorkspaceId),
    Row(Source, crate::Target),
    TmuxSession(WorkspaceId, u64),
    Pane(Option<Source>, u64, u64),
}

impl Target {
    pub(super) fn action(self, workspace: &Workspace) -> Action {
        match self {
            Self::SidebarToggle => Action::Toggle,
            Self::Workspace(id) => workspace.workspace_title_action(id),
            Self::Row(source, target) => Action::Click(target).for_row(source, workspace.source),
            Self::TmuxSession(workspace, session) => Action::OpenTmux(workspace, session),
            Self::Pane(_, _, id) => Action::Focus(id),
        }
    }

    fn badge_size(self) -> Vector2F {
        vec2f(if self == Self::SidebarToggle { 24. } else { 30. }, 18.)
    }
}

pub(super) type Visible = Rc<RefCell<Vec<Target>>>;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "Keystroke")]
pub(super) struct Shortcut(Keystroke);

impl Default for Shortcut {
    fn default() -> Self {
        Self(Keystroke {
            cmd: cfg!(target_os = "macos"),
            ctrl: cfg!(target_os = "linux"),
            shift: true,
            key: "j".into(),
            ..Default::default()
        })
    }
}

impl TryFrom<Keystroke> for Shortcut {
    type Error = &'static str;

    fn try_from(mut key: Keystroke) -> Result<Self, Self::Error> {
        key.key.make_ascii_lowercase();
        let modified = (cfg!(target_os = "macos") && key.cmd)
            || (!key.cmd && key.ctrl && (key.shift || key.alt));
        if key.meta || !modified || !matches!(key.key.as_bytes(), [b'a'..=b'z']) {
            return Err("Use a letter with the modifiers shown above.");
        }
        if crate::is_app_shortcut(&key)
            && (matches!(
                key.key.as_str(),
                "q" | "n" | "t" | "d" | "w" | "c" | "v" | "f" | "g"
            ) || (key.shift && key.key == "b"))
        {
            return Err("This shortcut is already in use.");
        }
        Ok(Self(key))
    }
}

impl Shortcut {
    pub(super) fn matches(&self, key: &Keystroke) -> bool {
        self.0.key.eq_ignore_ascii_case(&key.key)
            && self.0.cmd == key.cmd
            && self.0.ctrl == key.ctrl
            && self.0.shift == key.shift
            && self.0.alt == key.alt
            && !key.meta
    }

    pub(super) fn displayed(&self) -> String {
        crate::shortcuts::key_label(&self.0)
    }
}

pub(super) struct Mode {
    labels: Vec<(Target, String)>,
    prefix: String,
}

impl Mode {
    pub(super) fn new(visible: &[Target]) -> Option<Self> {
        const LEN: usize = 26;
        if visible.is_empty() {
            return None;
        }
        let mut width = 1;
        let mut last = visible.len() - 1;
        while last >= LEN {
            width += 1;
            last /= LEN;
        }
        let labels = visible
            .iter()
            .enumerate()
            .map(|(mut index, &target)| {
                let mut label = vec!['A'; width];
                for letter in label.iter_mut().rev() {
                    *letter = char::from(b'A' + (index % LEN) as u8);
                    index /= LEN;
                }
                (target, label.into_iter().collect())
            })
            .collect();
        Some(Self {
            labels,
            prefix: String::new(),
        })
    }

    fn label(&self, target: Target) -> Option<&str> {
        self.labels.iter().find_map(|(id, label)| {
            (*id == target && label.starts_with(&self.prefix)).then_some(label.as_str())
        })
    }

    pub(super) fn key(&mut self, key: &Keystroke, visible: &[Target]) -> Option<Target> {
        if key.ctrl || key.cmd || key.alt || key.meta {
            return None;
        }
        if key.key == "backspace" {
            self.prefix.pop();
        } else if let [letter] = key.key.as_bytes()
            && letter.is_ascii_alphabetic()
        {
            self.prefix.push(char::from(letter.to_ascii_uppercase()));
            let mut matching = self.labels.iter().filter(|(target, label)| {
                label.starts_with(&self.prefix) && visible.contains(target)
            });
            if let Some((target, label)) = matching.next() {
                if label == &self.prefix {
                    return Some(*target);
                }
            } else {
                self.prefix.pop();
            }
        }
        None
    }
}

pub(super) fn anchor(
    workspace: &Workspace,
    child: Box<dyn Element>,
    target: Target,
) -> Box<dyn Element> {
    let badge = workspace
        .hints
        .as_ref()
        .filter(|_| workspace.can_hint())
        .and_then(|mode| mode.label(target))
        .map(|label| {
            Container::new(
                Text::new_inline(label.to_owned(), workspace.mono, 12.)
                    .with_color(ColorU::new(36, 27, 8, 255))
                    .finish(),
            )
            .with_horizontal_padding(if target == Target::SidebarToggle { 2. } else { 5. })
            .with_background_color(ColorU::new(255, 215, 106, 255))
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)))
            .finish()
        });
    Box::new(Anchor {
        child,
        target,
        visible: workspace.hint_targets.clone(),
        badge,
    })
}

struct Anchor {
    child: Box<dyn Element>,
    target: Target,
    visible: Visible,
    badge: Option<Box<dyn Element>>,
}

impl Element for Anchor {
    fn layout(
        &mut self,
        constraint: SizeConstraint,
        ctx: &mut LayoutContext,
        app: &AppContext,
    ) -> Vector2F {
        if let Some(badge) = &mut self.badge {
            badge.layout(SizeConstraint::strict(self.target.badge_size()), ctx, app);
        }
        self.child.layout(constraint, ctx, app)
    }

    fn after_layout(&mut self, ctx: &mut AfterLayoutContext, app: &AppContext) {
        self.child.after_layout(ctx, app);
        if let Some(badge) = &mut self.badge {
            badge.after_layout(ctx, app);
        }
    }

    fn paint(&mut self, origin: Vector2F, ctx: &mut PaintContext, app: &AppContext) {
        self.child.paint(origin, ctx, app);
        let Some(size) = self.size() else { return };
        let badge_size = self.target.badge_size();
        let space = size - badge_size;
        let offset = if self.target == Target::SidebarToggle {
            if space.x() < 0. || space.y() < 0. {
                return;
            }
            space * 0.5
        } else {
            if space.x() < 10. || space.y() < 8. {
                return;
            }
            let y = if matches!(self.target, Target::Pane(..)) {
                4.
            } else {
                space.y() / 2.
            };
            vec2f(space.x() - 5., y)
        };
        let at = origin + offset;
        let point = Point::from_vec2f(at, ctx.scene.z_index());
        if ctx.scene.visible_rect(point, badge_size) != Some(RectF::new(at, badge_size)) {
            return;
        }
        self.visible.borrow_mut().push(self.target);
        if let Some(badge) = &mut self.badge {
            ctx.scene.start_layer(ClipBounds::ActiveLayer);
            badge.paint(at, ctx, app);
            ctx.scene.stop_layer();
        }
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

    fn as_selectable_element(&self) -> Option<&dyn SelectableElement> {
        self.child.as_selectable_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: &str) -> Keystroke {
        Keystroke {
            key: key.into(),
            ..Default::default()
        }
    }

    #[test]
    fn hint_labels_are_unambiguous_and_stay_fixed_when_filtered() {
        let targets = (0..27)
            .map(|id| Target::Pane(None, 0, id))
            .collect::<Vec<_>>();
        let mut mode = Mode::new(&targets).unwrap();
        assert_eq!(mode.label(targets[25]), Some("AZ"));
        assert_eq!(mode.key(&key("a"), &targets), None);
        assert_eq!(mode.label(targets[26]), None);
        assert_eq!(mode.key(&key("z"), &targets[..25]), None);
        assert_eq!(mode.key(&key("z"), &targets), Some(targets[25]));
    }

    #[test]
    fn flattened_windows_keep_distinct_hints_when_tab_ids_overlap() {
        let workspace = WorkspaceId::LEGACY_TMUX;
        let plain = Source::local(workspace);
        let managed = Source {
            workspace,
            connection: 1,
        };
        let tab = crate::Target::Tab(7);
        let targets = [Target::Row(plain, tab), Target::Row(managed, tab)];
        let mut mode = Mode::new(&targets).unwrap();
        assert_eq!(mode.key(&key("b"), &targets[..1]), None);
        assert_eq!(mode.key(&key("b"), &targets), Some(targets[1]));
        let mut mode = Mode::new(&targets).unwrap();
        assert_eq!(mode.key(&key("a"), &targets), Some(targets[0]));
    }

    #[test]
    fn hint_shortcut_does_not_reserve_terminal_control_j() {
        let mut key = Keystroke {
            ctrl: true,
            ..key("j")
        };
        let default = Shortcut::default();
        assert!(!default.matches(&key));
        assert!(Shortcut::try_from(key.clone()).is_err());
        key.shift = true;
        key.ctrl = cfg!(target_os = "linux");
        key.cmd = cfg!(target_os = "macos");
        assert!(default.matches(&key));
        key.key = "T".into();
        assert!(Shortcut::try_from(key.clone()).is_err());
        key.key = "K".into();
        let custom = Shortcut::try_from(key.clone()).unwrap();
        assert!(custom.matches(&key));
        assert!(!default.matches(&key));
        assert_eq!(
            serde_json::from_value::<Shortcut>(serde_json::to_value(&custom).unwrap()).unwrap(),
            custom
        );
    }
}
