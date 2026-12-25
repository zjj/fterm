use crate::{Action, Tab, Workspace, grid::Grid, tmux};
use alacritty_terminal::command::CommandStatus;
use pathfinder_geometry::vector::Vector2F;
use std::eprintln as report_error;
use warpui::{EntityId, ViewContext, elements::*, platform::Cursor};

type PaneId = u64;
const DEFAULT_FLEX_VALUE: f32 = 1.;
const DEFAULT_FLEX_SIZE: PaneFlex = PaneFlex(DEFAULT_FLEX_VALUE);
include!("../vendor/warp/app/src/pane_group/split_tree.rs");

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

    pub fn render(
        &self,
        tab: &Tab,
        workspace: &Workspace,
        leading_gutter: f32,
    ) -> Box<dyn Element> {
        let content = match self {
            Self::Leaf(id) => {
                let pane = tab.pane(*id);
                let focused = *id == tab.focused;
                let terminal_input = workspace.find.is_none()
                    && workspace.panel.edit.is_none()
                    && workspace.panel.picker.is_none()
                    && workspace.panel.menu.is_none();
                let mut prefs = workspace.prefs.clone();
                if let Some((size, cell)) = pane.zoom {
                    prefs.font_size = size;
                    prefs.cell = cell;
                }
                let mut grid = Grid::new(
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
                let pane_id = *id;
                let decorations = workspace.prefs.command_decorations;
                grid.command_hover = decorations.then(|| pane.command_hover.clone());
                let bordered = workspace.tmux.is_none() && tab.panes.len() > 1;
                let split_padding = 5.;
                let split_border = 1.;
                grid.command_gutter = if bordered {
                    split_padding + split_border
                } else {
                    leading_gutter
                };
                let hit = workspace.link.hit.as_ref().filter(|h| {
                    h.pane == pane_id
                        && workspace.panel.menu.is_none()
                        && (h.is_openable() || h.unchanged(&pane.session))
                });
                grid.link = hit.cloned();
                let grid = Hoverable::new(pane.pointer.clone(), |_| {
                    if decorations {
                        grid.finish()
                    } else {
                        Clipped::new(grid.finish()).finish()
                    }
                })
                .on_hover(move |hovered, ctx, _, _| {
                    if !hovered {
                        ctx.reset_cursor();
                        ctx.dispatch_typed_action(Action::HoverLink(pane_id, None));
                    }
                })
                .with_propagate_drag()
                .finish();
                let command_tooltip = if decorations && workspace.panel.menu.is_none() {
                    pane.command_hover.get().and_then(|row| {
                        let status = pane.session.grid.lock().command_status(row)?;
                        let message = match status {
                            CommandStatus::Waiting => "Waiting for input".into(),
                            CommandStatus::Running => "Command running".into(),
                            CommandStatus::Unknown => "Exit status unavailable".into(),
                            CommandStatus::Exited(0) => "Succeeded (exit code 0)".into(),
                            CommandStatus::Exited(code) => format!("Failed (exit code {code})"),
                        };
                        let y = (row + 1) as f32 * f32::from(pane.session.size.get().2[1]);
                        Some((
                            "terminal_command_status",
                            message,
                            Vector2F::new(0., y + 3.),
                        ))
                    })
                } else {
                    None
                };
                let tooltip = command_tooltip.or_else(|| {
                    let hit = hit?;
                    Some((
                        if hit.valid {
                            "terminal_link"
                        } else {
                            "terminal_link_status"
                        },
                        workspace.link.tooltip()?.into(),
                        hit.position + Vector2F::new(0., f32::from(hit.size.2[1]) + 3.),
                    ))
                });
                let grid = if let Some((id, message, position)) = tooltip {
                    let tooltip = crate::sidebar::tooltip(workspace.colors, workspace.ui, message);
                    Stack::new()
                        .with_child(grid)
                        .with_positioned_overlay_child(
                            SavePosition::new(tooltip, id).for_single_frame().finish(),
                            OffsetPositioning::offset_from_parent(
                                position,
                                ParentOffsetBounds::WindowByPosition,
                                ParentAnchor::TopLeft,
                                ChildAnchor::TopLeft,
                            ),
                        )
                        .finish()
                } else {
                    grid
                };
                let pane = if !bordered {
                    grid
                } else {
                    let border = if focused {
                        Fill::Solid(workspace.colors.accent)
                    } else {
                        Fill::None
                    };
                    Container::new(grid)
                        .with_uniform_padding(split_padding)
                        .with_border(Border::all(split_border).with_border_fill(border))
                        .finish()
                };
                if tab.panes.len() > 1 {
                    crate::hints::anchor(
                        workspace,
                        pane,
                        crate::hints::Target::Pane(workspace.source, tab.id, *id),
                    )
                } else {
                    pane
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
                    let gutter = if i > 0 && branch.axis == SplitDirection::Horizontal {
                        divider
                    } else {
                        leading_gutter
                    };
                    flex.add_child(
                        Expanded::new(weight.0, child.render(tab, workspace, gutter)).finish(),
                    );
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
