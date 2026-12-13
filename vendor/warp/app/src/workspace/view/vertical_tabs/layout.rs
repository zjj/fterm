//! Warp vertical tabs: layout shared with the local terminal workspace.
use warpui::elements::{
    Border, Clipped, ClippedScrollStateHandle, ClippedScrollable, ConstrainedBox, Container,
    CornerRadius, CrossAxisAlignment, DispatchEventResult, DragBarSide, DropShadow, Element,
    EventHandler, Expanded, Fill, Flex, MainAxisSize, Padding, ParentElement, Radius, Resizable,
    ResizableStateHandle, ScrollbarWidth, Shrinkable,
};

pub(super) const PANEL_WIDTH: f32 = 248.;
const MIN_PANEL_WIDTH: f32 = 200.;
const MAX_PANEL_WIDTH_RATIO: f32 = 0.5;
pub(super) const ICON_WITH_STATUS_GAP: f32 = 8.;
pub(super) const ROW_CORNER_RADIUS: f32 = 4.;

pub(super) fn density_control(
    compact: Box<dyn Element>,
    expanded: Box<dyn Element>,
    background: Fill,
) -> Box<dyn Element> {
    Container::new(
        Flex::row()
            .with_main_axis_size(MainAxisSize::Max)
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(Expanded::new(1., compact).finish())
            .with_child(Expanded::new(1., expanded).finish())
            .finish(),
    )
    .with_uniform_padding(4.)
    .with_background(background)
    .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)))
    .finish()
}

pub(super) fn popup(content: Box<dyn Element>, background: Fill, border: Fill) -> Box<dyn Element> {
    EventHandler::new(
        ConstrainedBox::new(
            Container::new(content)
                .with_vertical_padding(8.)
                .with_background(background)
                .with_border(Border::all(1.).with_border_fill(border))
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)))
                .with_drop_shadow(DropShadow::default())
                .finish(),
        )
        .with_width(200.)
        .finish(),
    )
    .on_left_mouse_down(|_, _, _| DispatchEventResult::StopPropagation)
    .finish()
}

pub(super) fn pane_row(
    content: Box<dyn Element>,
    padding: Padding,
    resting_radius: CornerRadius,
    hovered: bool,
    selected: bool,
    background: Option<Fill>,
    selection_border: Fill,
) -> Box<dyn Element> {
    let corner_radius = if hovered || selected {
        CornerRadius::with_all(Radius::Pixels(ROW_CORNER_RADIUS))
    } else {
        resting_radius
    };
    let mut container = Container::new(Clipped::new(content).finish())
        .with_padding(padding)
        .with_corner_radius(corner_radius);
    if let Some(background) = background {
        container = container.with_background(background);
    }
    container
        .with_border(Border::all(1.).with_border_fill(if selected {
            selection_border
        } else {
            Fill::None
        }))
        .finish()
}

pub(super) fn panel_content(
    scroll: ClippedScrollStateHandle,
    groups: Box<dyn Element>,
    inactive: Fill,
    active: Fill,
    controls: Box<dyn Element>,
) -> Box<dyn Element> {
    let scrollable_groups = ClippedScrollable::vertical(
        scroll,
        groups,
        ScrollbarWidth::Custom(4.),
        inactive,
        active,
        Fill::None,
    )
    .with_overlayed_scrollbar()
    .finish();

    Flex::column()
        .with_main_axis_size(MainAxisSize::Max)
        .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
        .with_child(controls)
        .with_child(Shrinkable::new(1., scrollable_groups).finish())
        .finish()
}

pub(super) fn resizable_panel(
    state: ResizableStateHandle,
    inner: Box<dyn Element>,
    drag_side: DragBarSide,
) -> Box<dyn Element> {
    Resizable::new(state, inner)
        .with_dragbar_side(drag_side)
        .on_resize(|ctx, _| {
            ctx.notify();
        })
        .with_bounds_callback(Box::new(|window_size| {
            let max_width = window_size.x() * MAX_PANEL_WIDTH_RATIO;
            (MIN_PANEL_WIDTH, max_width.max(MIN_PANEL_WIDTH))
        }))
        .finish()
}

pub(super) fn compact_content(
    icon: Box<dyn Element>,
    title_row: Box<dyn Element>,
    subtitle_element: Option<Box<dyn Element>>,
) -> Box<dyn Element> {
    let icon_alignment = if subtitle_element.is_some() {
        CrossAxisAlignment::Start
    } else {
        CrossAxisAlignment::Center
    };
    let mut text_col = Flex::column()
        .with_main_axis_size(MainAxisSize::Min)
        .with_cross_axis_alignment(CrossAxisAlignment::Start)
        .with_spacing(1.);
    text_col.add_child(title_row);
    if let Some(subtitle) = subtitle_element {
        text_col.add_child(subtitle);
    }
    Flex::row()
        .with_main_axis_size(MainAxisSize::Max)
        .with_cross_axis_alignment(icon_alignment)
        .with_spacing(ICON_WITH_STATUS_GAP)
        .with_child(icon)
        .with_child(Shrinkable::new(1., text_col.finish()).finish())
        .finish()
}
