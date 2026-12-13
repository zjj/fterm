use crate::{Action, Tab, Workspace, grid::Grid, tmux};
use pathfinder_geometry::vector::Vector2F;
use std::eprintln as report_error;
use warpui::{EntityId, ViewContext, elements::*, platform::Cursor};

type PaneId = u64;
const DEFAULT_FLEX_VALUE: f32 = 1.;
const DEFAULT_FLEX_SIZE: PaneFlex = PaneFlex(DEFAULT_FLEX_VALUE);
include!("../vendor/warp/app/src/pane_group/split_tree.rs");

#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
pub(super) enum Layout {
    Pane(Option<std::path::PathBuf>),
    Split {
        vertical: bool,
        children: Vec<(f32, Layout)>,
    },
}

impl Layout {
    pub fn capture(node: &PaneNode, tab: &Tab) -> Self {
        match node {
            PaneNode::Leaf(id) => {
                let pane = tab.pane(*id);
                Self::Pane(pane.session.directory().or_else(|| pane.directory.clone()))
            }
            PaneNode::Branch(b) => Self::Split {
                vertical: b.axis == SplitDirection::Vertical,
                children: b
                    .nodes
                    .iter()
                    .map(|(w, n)| (w.0, Self::capture(n, tab)))
                    .collect(),
            },
        }
    }

    pub fn count(&self) -> anyhow::Result<usize> {
        match self {
            Self::Pane(path) => {
                anyhow::ensure!(
                    path.as_ref().is_none_or(|p| p.is_absolute()),
                    "Invalid pane directory"
                );
                Ok(1)
            }
            Self::Split { children, .. } => {
                anyhow::ensure!(
                    children.len() >= 2
                        && children.iter().all(|(w, _)| *w > 0. && w.is_finite())
                        && children.iter().map(|(w, _)| *w).sum::<f32>().is_finite(),
                    "Invalid split weights"
                );
                children
                    .iter()
                    .try_fold(0, |n, (_, node)| Ok(n + node.count()?))
            }
        }
    }

    pub fn build(
        self,
        create: &mut impl FnMut(Option<std::path::PathBuf>) -> anyhow::Result<u64>,
    ) -> anyhow::Result<PaneNode> {
        Ok(match self {
            Self::Pane(path) => PaneNode::Leaf(create(path)?),
            Self::Split { vertical, children } => PaneNode::Branch(PaneBranch {
                axis: if vertical {
                    SplitDirection::Vertical
                } else {
                    SplitDirection::Horizontal
                },
                dividers: (1..children.len()).map(|_| Divider::new()).collect(),
                nodes: children
                    .into_iter()
                    .map(|(w, node)| Ok((PaneFlex(w), node.build(create)?)))
                    .collect::<anyhow::Result<_>>()?,
            }),
        })
    }
}

impl Tab {
    pub fn insert_pane(&mut self, pane: crate::Pane, direction: Direction) {
        assert!(self.root.split(self.focused, pane.id, direction));
        self.focused = pane.id;
        self.panes.push(pane);
    }

    pub fn remove_pane(&mut self, id: PaneId) {
        if self.focused == id {
            self.focused = self
                .root
                .neighbor(id)
                .expect("non-final pane has a sibling");
        }
        assert!(self.root.remove(id));
        self.panes.retain(|p| p.id != id);
    }

    pub fn pane_ids(&self) -> Vec<PaneId> {
        self.root.pane_ids()
    }
}

impl PaneNode {
    pub(super) fn from_tmux(layout: &tmux::Layout) -> Self {
        match &layout.kind {
            tmux::Node::Pane(id) => Self::Leaf(*id),
            tmux::Node::Split { axis, children } => Self::Branch(PaneBranch {
                axis: if *axis == 0 {
                    SplitDirection::Horizontal
                } else {
                    SplitDirection::Vertical
                },
                dividers: (1..children.len()).map(|_| Divider::new()).collect(),
                nodes: children
                    .iter()
                    .map(|child| (PaneFlex(child.size[*axis] as f32), Self::from_tmux(child)))
                    .collect(),
            }),
        }
    }

    pub(super) fn update_tmux(&mut self, layout: &tmux::Layout) {
        match (self, &layout.kind) {
            (Self::Leaf(current), tmux::Node::Pane(id)) => *current = *id,
            (Self::Branch(branch), tmux::Node::Split { axis, children })
                if branch.nodes.len() == children.len()
                    && (branch.axis == SplitDirection::Horizontal) == (*axis == 0) =>
            {
                for ((weight, node), child) in branch.nodes.iter_mut().zip(children) {
                    weight.0 = child.size[*axis] as f32;
                    node.update_tmux(child);
                }
            }
            (current, _) => *current = Self::from_tmux(layout),
        }
    }

    pub(super) fn tmux_divider(
        &self,
        divider: EntityId,
        position: Option<Vector2F>,
        cell: [u16; 2],
        ctx: &ViewContext<Workspace>,
        path: &mut Vec<usize>,
    ) -> Option<(usize, Option<f32>)> {
        let Self::Branch(branch) = self else {
            return None;
        };
        if let Some(i) = branch.dividers.iter().position(|d| d.id == divider) {
            return match position {
                None => Some((i, None)),
                Some(position) => {
                    let start = ctx.element_position_by_id(branch.nodes[i].1.key())?;
                    let end = ctx.element_position_by_id(branch.nodes[i + 1].1.key())?;
                    let horizontal = branch.axis == SplitDirection::Horizontal;
                    let along = |v: Vector2F| if horizontal { v.x() } else { v.y() };
                    let size = along(start.size() + end.size());
                    let gutter = f32::from(cell[usize::from(!horizontal)]);
                    (size > 0.).then(|| {
                        let fraction = (along(position - start.origin()) - gutter / 2.) / size;
                        (i, Some(fraction.clamp(0., 1.)))
                    })
                }
            };
        }
        for (i, (_, child)) in branch.nodes.iter().enumerate() {
            path.push(i);
            if let Some(found) = child.tmux_divider(divider, position, cell, ctx, path) {
                return Some(found);
            }
            path.pop();
        }
        None
    }

    fn neighbor(&self, id: PaneId) -> Option<PaneId> {
        let Self::Branch(branch) = self else {
            return None;
        };
        for (i, (_, child)) in branch.nodes.iter().enumerate() {
            if matches!(child, Self::Leaf(p) if *p == id) {
                return if let Some((_, next)) = branch.nodes.get(i + 1) {
                    next.pane_ids().first().copied()
                } else {
                    branch.nodes[i - 1].1.pane_ids().last().copied()
                };
            }
            if let Some(other) = child.neighbor(id) {
                return Some(other);
            }
        }
        None
    }

    fn key(&self) -> String {
        match self {
            Self::Leaf(id) => format!("pane_{id}"),
            Self::Branch(branch) => format!("branch_{:?}", branch.dividers[0].id),
        }
    }

    pub fn render(&self, tab: &Tab, workspace: &Workspace) -> Box<dyn Element> {
        let content = match self {
            Self::Leaf(id) => {
                let pane = tab.pane(*id);
                let focused = *id == tab.focused;
                let terminal_input = workspace.find.is_none()
                    && workspace.panel.edit.is_none()
                    && workspace.panel.menu.is_none();
                let mut prefs = workspace.prefs.clone();
                if let Some((size, cell)) = pane.zoom {
                    prefs.font_size = size;
                    prefs.cell = cell;
                }
                let grid = Grid::new(
                    prefs,
                    *id,
                    pane.session.clone(),
                    workspace.renderer.clone(),
                    focused.then(|| workspace.cursor.clone()),
                    terminal_input,
                    if focused && terminal_input {
                        (workspace.marked.clone(), workspace.marked_caret)
                    } else {
                        Default::default()
                    },
                );
                let grid = Clipped::new(grid.finish()).finish();
                if workspace.tmux.is_some() || tab.panes.len() == 1 {
                    grid
                } else {
                    let border = if focused {
                        Fill::Solid(workspace.colors.accent)
                    } else {
                        Fill::None
                    };
                    Container::new(grid)
                        .with_uniform_padding(5.)
                        .with_border(Border::all(1.).with_border_fill(border))
                        .finish()
                }
            }
            Self::Branch(branch) => {
                let divider = if workspace.tmux.is_some() {
                    f32::from(
                        workspace.prefs.cell[usize::from(branch.axis == SplitDirection::Vertical)],
                    )
                } else {
                    DIVIDER
                };
                let mut flex = match branch.axis {
                    SplitDirection::Horizontal => Flex::row(),
                    SplitDirection::Vertical => Flex::column(),
                }
                .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
                for (i, (weight, child)) in branch.nodes.iter().enumerate() {
                    if i > 0 {
                        flex.add_child(branch.dividers[i - 1].render(
                            branch.axis,
                            divider,
                            workspace.colors,
                        ));
                    }
                    flex.add_child(Expanded::new(weight.0, child.render(tab, workspace)).finish());
                }
                flex.finish()
            }
        };
        SavePosition::new(content, &self.key())
            .for_single_frame()
            .finish()
    }

    pub fn resize(
        &mut self,
        divider: EntityId,
        position: Option<Vector2F>,
        ctx: &ViewContext<Workspace>,
    ) -> bool {
        let Self::Branch(branch) = self else {
            return false;
        };
        let Some(i) = branch.dividers.iter().position(|d| d.id == divider) else {
            return branch
                .nodes
                .iter_mut()
                .any(|(_, child)| child.resize(divider, position, ctx));
        };
        let Some(position) = position else {
            for (weight, _) in &mut branch.nodes {
                *weight = DEFAULT_FLEX_SIZE;
            }
            return true;
        };
        let (left, right) = branch.nodes.split_at_mut(i + 1);
        let (a, first) = &mut left[i];
        let (b, second) = &mut right[0];
        if let (Some(start), Some(end)) = (
            ctx.element_position_by_id(first.key()),
            ctx.element_position_by_id(second.key()),
        ) {
            let axis = |v: Vector2F| match branch.axis {
                SplitDirection::Horizontal => v.x(),
                SplitDirection::Vertical => v.y(),
            };
            let size = axis(start.size() + end.size());
            if size > 0. {
                let minimum = (64. / size).min(0.5);
                let fraction = ((axis(position - start.origin()) - DIVIDER / 2.) / size)
                    .clamp(minimum, 1. - minimum);
                let total = a.0 + b.0;
                a.0 = total * fraction;
                b.0 = total - a.0;
            }
        }
        true
    }
}

const DIVIDER: f32 = 7.;
impl Divider {
    fn render(
        &self,
        direction: SplitDirection,
        width: f32,
        colors: crate::Colors,
    ) -> Box<dyn Element> {
        let id = self.id;
        let mouse = self.mouse_state.clone();
        let horizontal = direction == SplitDirection::Horizontal;
        Hoverable::new(self.mouse_state.clone(), move |state| {
            let color = if state.is_hovered() {
                colors.fg
            } else {
                colors.overlay(62)
            };
            let line =
                ConstrainedBox::new(Rect::new().with_background(Fill::Solid(color)).finish());
            if horizontal {
                Container::new(line.with_width(1.).finish())
                    .with_horizontal_padding((width - 1.) / 2.)
                    .finish()
            } else {
                Container::new(line.with_height(1.).finish())
                    .with_vertical_padding((width - 1.) / 2.)
                    .finish()
            }
        })
        .on_mouse_down(move |ctx, _, _| {
            let reset = mouse.lock().unwrap().click_count() == Some(2);
            ctx.dispatch_typed_action(Action::Divider(id, reset));
        })
        .with_cursor(if horizontal {
            Cursor::ResizeLeftRight
        } else {
            Cursor::ResizeUpDown
        })
        .with_propagate_drag()
        .finish()
    }
}
