//! The mosaic: tiles painted on a canvas, labels shaped straight into it.
//!
//! Tiles are painted rather than composed from elements. A treemap can put
//! thousands of rectangles on screen, and an element per rectangle would spend
//! the frame in layout. Painting also means the marked hatch, the selection
//! ring and the hover outline are drawn in one place, in one order.
//!
//! Text is shaped here too. GPUI caches shaped lines, so re-shaping the visible
//! labels every frame costs a lookup, and it lets a label clip exactly to its
//! own tile instead of bleeding into the neighbour.

use std::rc::Rc;

use disktree_core::treemap::Rect;
use gpui_kit::{
    App, Bounds, ContentMask, Context, Corners, Edges, Font, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point,
    ScrollWheelEvent, ShapedLine, SharedString, Size,
    StatefulInteractiveElement as _, Styled, TextAlign, TextRun, TruncateFrom,
    Window, WrappedLine, canvas, div, pattern_slash, px, quad,
};
use gpui_omarchy::{ActiveTheme, Theme};

use crate::palette::{self, ColorKey, Tone};
use crate::state::{Disktree, Filtered, Label, View};

/// How one tile should be drawn, resolved before the paint callback runs so
/// that painting never has to look anything up.
#[derive(Clone, Debug)]
pub struct TileDeco {
    /// Base-space rectangle: the view transform is applied while painting.
    pub rect: Rect,
    /// Nesting depth in this view; `0` is the first level.
    pub depth: u32,
    /// What its colour says: file type or age bucket.
    pub color: ColorKey,
    /// The colour's tone for this frame: base, focused, or stepped back while
    /// another legend type is focused.
    pub tone: Tone,
    /// Its space can be had back: hatched.
    pub reclaimable: bool,
    /// How it stands against the find text.
    pub filtered: Filtered,
    /// Part of it could not be read: flagged in its corner.
    pub unreadable: bool,
    pub marked: bool,
    /// Inside another marked directory, so it goes with its parent.
    pub covered: bool,
    pub hovered: bool,
    pub selected: bool,
}

/// Everything the mosaic needs for one frame.
#[derive(Clone, Debug, Default)]
pub struct Mosaic {
    pub tiles: Vec<TileDeco>,
    pub labels: Vec<Label>,
    pub view: View,
}

/// Build the treemap viewport: canvas, input, and the cursor tooltip.
pub fn mosaic(
    mosaic: Mosaic,
    app: &Disktree,
    window: &Window,
    cx: &Context<'_, Disktree>,
) -> impl IntoElement {
    let theme = cx.omarchy().clone();
    let rem = window.rem_size();
    let origin = Rc::clone(&app.treemap_origin);
    let measured = Rc::clone(&app.treemap_size);

    let colors = Colors::new(&theme);
    let font = theme.font.clone();

    let Mosaic {
        tiles,
        labels,
        view,
    } = mosaic;
    let canvas_origin = Rc::clone(&origin);
    let canvas_measured = Rc::clone(&measured);

    div()
        .id("disktree-treemap")
        .debug_selector(|| "treemap".into())
        .relative()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .overflow_hidden()
        .bg(theme.inset)
        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
            if !hovered {
                this.on_mouse_leave(cx);
            }
        }))
        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
            this.on_mouse_move(event, cx);
        }))
        // One listener for every button, because the interesting ones are not
        // the three the platform names: buttons 8 and 9 arrive as
        // `MouseButton::Navigate`, and a per-button registration would have
        // to be repeated for each.
        .on_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, cx| {
            // The mosaic owns its presses (selection and empty-ground
            // reset); they must not reach the explore frame's blank-click
            // handler as well.
            cx.stop_propagation();
            this.on_mouse_down(event, cx);
        }))
        // The middle button is both a pan (held and moved) and a mark (tapped),
        // so which one it was is only known when it comes back up.
        .on_mouse_up(MouseButton::Middle, cx.listener(
            |this, event: &MouseUpEvent, _, cx| {
                this.on_mouse_up(event, cx);
            },
        ))
        .on_scroll_wheel(cx.listener(
            |this, event: &ScrollWheelEvent, _, cx| {
                this.on_scroll_wheel(event, cx);
            },
        ))
        .child(
            canvas(
                move |bounds, window, _| {
                    canvas_origin.set(bounds.origin);
                    // The layout was computed from the previous frame's size. Ask
                    // for one more frame whenever the area is not what we assumed,
                    // which is what makes the first paint and a resize settle.
                    if canvas_measured.get() != bounds.size {
                        canvas_measured.set(bounds.size);
                        window.request_animation_frame();
                    }
                    bounds.size
                },
                move |bounds, _, window, cx| {
                    paint_tiles(&tiles, bounds, view, &colors, window);
                    paint_labels(
                        &labels, bounds, view, &colors, &font, rem, window, cx,
                    );
                },
            )
            .absolute()
            .inset_0(),
        )
}

/// Theme colours resolved once per frame.
struct Colors {
    label: [Hsla; 2],
    label_dim: Hsla,
    hover_border: Hsla,
    selected_border: Hsla,
    marked_border: Hsla,
    marked_label: Hsla,
    warning: Hsla,
    hatch: Hsla,
    /// Fills per colour ladder slot, then per tone, then per depth.
    fill: Vec<[[Hsla; DEPTHS]; 3]>,
    /// The strip over a top-level tile, per colour ladder slot and tone.
    strip: Vec<[Hsla; 3]>,
    marked_fill: Hsla,
    /// The surface a filtered-out fill steps back toward.
    inset: Hsla,
}

/// Depth steps a fill distinguishes; deeper clamps.
const DEPTHS: usize = 5;

impl Colors {
    fn new(theme: &Theme) -> Self {
        let ladder = |fill: &dyn Fn(u32) -> Hsla| {
            std::array::from_fn(|depth| fill(depth as u32))
        };
        Self {
            label: [
                palette::label_color(theme, 0),
                palette::label_color(theme, 1),
            ],
            label_dim: palette::label_color(theme, 1).opacity(0.5),
            hover_border: theme.bright.opacity(0.55),
            selected_border: palette::highlight(theme),
            marked_border: theme.danger,
            marked_label: theme.danger,
            warning: theme.warning,
            hatch: palette::hatch(theme),
            fill: (0..ColorKey::SLOTS)
                .map(|slot| {
                    Tone::ALL.map(|tone| {
                        ladder(&|depth| {
                            palette::color_fill_slot_toned(
                                theme, slot, tone, depth,
                            )
                        })
                    })
                })
                .collect(),
            strip: (0..ColorKey::SLOTS)
                .map(|slot| {
                    Tone::ALL.map(|tone| {
                        palette::color_accent_slot_toned(theme, slot, tone)
                    })
                })
                .collect(),
            marked_fill: palette::mix(theme.inset, theme.danger, 0.16),
            inset: theme.inset,
        }
    }

    fn fill(&self, tile: &TileDeco) -> Hsla {
        // Marked, or inside something marked: it all goes together.
        if tile.marked || tile.covered {
            return self.marked_fill;
        }
        let depth = (tile.depth as usize).min(DEPTHS - 1);
        let fill = self.fill[tile.color.slot()][tile.tone.index()][depth];
        // Only what matches keeps its colour; a directory holding matches
        // steps back less, so the way to them stays readable.
        match tile.filtered {
            Filtered::Shown => fill,
            Filtered::Holds => palette::mix(fill, self.inset, 0.55),
            Filtered::Out => palette::mix(fill, self.inset, 0.82),
        }
    }

    const fn label(&self, depth: u32) -> Hsla {
        self.label[if depth == 0 { 0 } else { 1 }]
    }
}

fn paint_tiles(
    tiles: &[TileDeco],
    bounds: Bounds<Pixels>,
    view: View,
    colors: &Colors,
    window: &mut Window,
) {
    let none = Edges::all(px(0.));
    let solid = gpui_kit::BorderStyle::Solid;
    let scale = window.scale_factor();
    // Outlines are drawn after every fill: a directory's children paint over
    // its body, and would otherwise cover its selection ring, leaving only
    // slivers of it showing in the gaps between them.
    let mut outlines: Vec<(u8, Bounds<Pixels>, f32, Hsla)> = Vec::new();
    for tile in tiles {
        let rect = view.project(tile.rect);
        if rect.w <= 0.5 || rect.h <= 0.5 {
            continue;
        }
        let quad_bounds = snap(to_window(&rect, bounds), scale);

        // No border by default: the gaps between tiles, wider between the
        // top-level directories, are what separate them.
        window.paint_quad(quad(
            quad_bounds,
            Corners::default(),
            colors.fill(tile),
            none,
            colors.hover_border,
            solid,
        ));

        // Reclaimable space is hatched, over any hue: the hatch answers
        // "can it go", the colour "what is it". Everything inside a
        // reclaimable directory is reclaimable too, so only the outermost
        // one needs painting; its children repaint their own fill and hatch.
        if tile.reclaimable
            && !tile.marked
            && !tile.covered
            && tile.filtered == Filtered::Shown
        {
            window.paint_quad(quad(
                quad_bounds,
                Corners::default(),
                pattern_slash(colors.hatch, 1.0, 6.0),
                none,
                colors.hatch,
                solid,
            ));
        }

        // A top-level tile carries a thin strip of its colour, so the first
        // level of structure reads before any detail.
        if tile.depth == 0 && tile.filtered != Filtered::Out {
            let strip = Bounds::new(
                quad_bounds.origin,
                Size::new(
                    quad_bounds.size.width,
                    px(2.0_f32.min(quad_bounds.size.height.as_f32())),
                ),
            );
            window.paint_quad(quad(
                strip,
                Corners::default(),
                colors.strip[tile.color.slot()][tile.tone.index()],
                none,
                colors.hover_border,
                solid,
            ));
        }

        if tile.unreadable && rect.w > 12.0 && rect.h > 12.0 {
            // A small warning corner: part of this was never measured.
            let mark = Bounds::new(
                Point::new(
                    quad_bounds.origin.x + quad_bounds.size.width - px(6.),
                    quad_bounds.origin.y + px(2.),
                ),
                Size::new(px(4.), px(4.)),
            );
            window.paint_quad(quad(
                mark,
                Corners::default(),
                colors.warning,
                none,
                colors.warning,
                solid,
            ));
        }

        // Ranked so the most important ring is painted last, on top.
        let outline = if tile.selected {
            Some((3, 2.0, colors.selected_border))
        } else if tile.hovered {
            Some((2, 1.0, colors.hover_border))
        } else if tile.marked {
            Some((1, 2.0, colors.marked_border))
        } else {
            None
        };
        if let Some((rank, width, color)) = outline {
            outlines.push((rank, quad_bounds, width, color));
        }
    }
    outlines.sort_by_key(|(rank, ..)| *rank);
    for (_, ring, width, color) in outlines {
        window.paint_quad(quad(
            ring,
            Corners::default(),
            gpui_kit::transparent_black(),
            Edges::all(px(width)),
            color,
            solid,
        ));
    }
}

/// Round a rectangle's edges to device pixels. Tiles land on fractional
/// positions, and a 2 px strip or ring there smears across a pixel row and
/// leaves a seam; rounding each edge, not the size, keeps neighbours flush.
fn snap(bounds: Bounds<Pixels>, scale: f32) -> Bounds<Pixels> {
    let round = |value: Pixels| px((value.as_f32() * scale).round() / scale);
    let left = round(bounds.origin.x);
    let top = round(bounds.origin.y);
    let right = round(bounds.origin.x + bounds.size.width);
    let bottom = round(bounds.origin.y + bounds.size.height);
    Bounds::new(
        Point::new(left, top),
        Size::new((right - left).max(px(0.)), (bottom - top).max(px(0.))),
    )
}

/// Type stops growing past this zoom so higher magnification reveals more
/// text inside a tile instead of only enlarging a single truncated line.
const MAX_LABEL_ZOOM: f32 = 3.0;

/// Type sizes and spacing for tile text at one view zoom step.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LabelMetrics {
    name: Pixels,
    size: Pixels,
    name_line: Pixels,
    size_line: Pixels,
    pad: Pixels,
    edge: Pixels,
    gap: Pixels,
}

fn label_metrics(rem: Pixels, scale: f32) -> LabelMetrics {
    let zoom = scale.clamp(1.0, MAX_LABEL_ZOOM);
    let name = rem_px(0.75, rem) * zoom;
    let size = rem_px(0.6875, rem) * zoom;
    LabelMetrics {
        name,
        size,
        name_line: name * 1.35,
        size_line: size * 1.35,
        pad: name * 0.42,
        edge: name * 0.25,
        gap: name * 0.55,
    }
}

const fn centred(container: f32, content: f32) -> f32 {
    (container - content) * 0.5
}

fn max_name_lines(avail: f32, name_line: f32, size_line: Option<f32>) -> usize {
    let room = avail - size_line.unwrap_or(0.0);
    if room < name_line {
        1
    } else {
        ((room / name_line).floor() as usize).max(1)
    }
}

struct LabelStyle {
    metrics: LabelMetrics,
    name_run: TextRun,
    size_run: TextRun,
}

fn shape_fitted_line(
    text: &str,
    font_size: Pixels,
    run: &TextRun,
    max_width: Pixels,
    window: &Window,
    cx: &App,
) -> ShapedLine {
    let runs = std::slice::from_ref(run);
    let (fitted, fitted_runs) = cx
        .text_system()
        .line_wrapper(run.font.clone(), font_size)
        .truncate_wrapped_line(
            SharedString::from(text.to_string()),
            max_width,
            1,
            "…",
            runs,
            TruncateFrom::End,
        );
    window
        .text_system()
        .shape_line(fitted, font_size, &fitted_runs, None)
}

fn shape_fitted_wrapped(
    text: &str,
    style: &LabelStyle,
    max_width: Pixels,
    max_lines: usize,
    window: &Window,
    cx: &App,
) -> Option<WrappedLine> {
    let runs = std::slice::from_ref(&style.name_run);
    let (fitted, fitted_runs) = cx
        .text_system()
        .line_wrapper(style.name_run.font.clone(), style.metrics.name)
        .truncate_wrapped_line(
            SharedString::from(text.to_string()),
            max_width,
            max_lines,
            "…",
            runs,
            TruncateFrom::End,
        );
    window
        .text_system()
        .shape_text(
            fitted,
            style.metrics.name,
            &fitted_runs,
            Some(max_width),
            None,
        )
        .ok()?
        .into_iter()
        .next()
}

fn paint_header_label(
    label: &Label,
    mask: Bounds<Pixels>,
    style: &LabelStyle,
    window: &mut Window,
    cx: &mut App,
) {
    let metrics = style.metrics;
    let inner_w = (mask.size.width - metrics.pad * 2.0).max(px(0.));
    if inner_w <= px(0.) {
        return;
    }
    let inner_x = mask.origin.x + metrics.pad;
    let name = shape_fitted_line(
        &label.text,
        metrics.name,
        &style.name_run,
        inner_w,
        window,
        cx,
    );
    let mut group_w = name.width();
    let mut size = None;
    if !label.size_text.is_empty() {
        let room = inner_w - group_w - metrics.gap;
        if room >= metrics.size * 3.0 {
            let line = shape_fitted_line(
                &label.size_text,
                metrics.size,
                &style.size_run,
                room,
                window,
                cx,
            );
            group_w = group_w + metrics.gap + line.width();
            size = Some(line);
        }
    }
    let left =
        inner_x + px(centred(inner_w.as_f32(), group_w.as_f32()).max(0.0));
    let top = mask.origin.y
        + px(
            centred(mask.size.height.as_f32(), metrics.name_line.as_f32())
                .max(0.0),
        );
    let _ = name.paint(
        Point::new(left, top),
        metrics.name_line,
        TextAlign::Left,
        None,
        window,
        cx,
    );
    if let Some(size) = size {
        let size_x = left + name.width() + metrics.gap;
        let baseline = top
            + ((name.ascent - name.descent) - (size.ascent - size.descent))
                * 0.5;
        let _ = size.paint(
            Point::new(size_x, baseline),
            metrics.name_line,
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}

fn paint_tile_label(
    label: &Label,
    mask: Bounds<Pixels>,
    style: &LabelStyle,
    window: &mut Window,
    cx: &mut App,
) {
    let metrics = style.metrics;
    let inner_x = mask.origin.x + metrics.pad;
    let inner_w = (mask.size.width - metrics.pad * 2.0).max(px(0.));
    let inner_y = mask.origin.y + metrics.edge;
    let inner_h = (mask.size.height - metrics.edge * 2.0).max(px(0.));
    if inner_w <= px(0.) || inner_h <= px(0.) {
        return;
    }
    let has_size = !label.size_text.is_empty();
    let stack_size = has_size
        && inner_h.as_f32()
            >= metrics.name_line.as_f32() + metrics.size_line.as_f32();
    if stack_size {
        let max_lines = max_name_lines(
            inner_h.as_f32(),
            metrics.name_line.as_f32(),
            Some(metrics.size_line.as_f32()),
        );
        let Some(name) = shape_fitted_wrapped(
            &label.text,
            style,
            inner_w,
            max_lines,
            window,
            cx,
        ) else {
            return;
        };
        let lines = name.wrap_boundaries().len() + 1;
        let name_h = metrics.name_line * lines as f32;
        let total_h = name_h + metrics.size_line;
        let top =
            inner_y + px(centred(inner_h.as_f32(), total_h.as_f32()).max(0.0));
        let _ = name.paint(
            Point::new(inner_x, top),
            metrics.name_line,
            TextAlign::Center,
            Some(Bounds::new(
                Point::new(inner_x, top),
                Size::new(inner_w, name_h),
            )),
            window,
            cx,
        );
        let size = shape_fitted_line(
            &label.size_text,
            metrics.size,
            &style.size_run,
            inner_w,
            window,
            cx,
        );
        let _ = size.paint(
            Point::new(inner_x, top + name_h),
            metrics.size_line,
            TextAlign::Center,
            Some(inner_w),
            window,
            cx,
        );
        return;
    }

    let name = shape_fitted_line(
        &label.text,
        metrics.name,
        &style.name_run,
        inner_w,
        window,
        cx,
    );
    if has_size {
        let size = shape_fitted_line(
            &label.size_text,
            metrics.size,
            &style.size_run,
            inner_w,
            window,
            cx,
        );
        let row_w = name.width() + metrics.gap + size.width();
        if row_w <= inner_w {
            let left = inner_x
                + px(centred(inner_w.as_f32(), row_w.as_f32()).max(0.0));
            let top = inner_y
                + px(centred(inner_h.as_f32(), metrics.name_line.as_f32())
                    .max(0.0));
            let _ = name.paint(
                Point::new(left, top),
                metrics.name_line,
                TextAlign::Left,
                None,
                window,
                cx,
            );
            let size_x = left + name.width() + metrics.gap;
            let baseline = top
                + ((name.ascent - name.descent) - (size.ascent - size.descent))
                    * 0.5;
            let _ = size.paint(
                Point::new(size_x, baseline),
                metrics.name_line,
                TextAlign::Left,
                None,
                window,
                cx,
            );
            return;
        }
    }
    let top = inner_y
        + px(centred(inner_h.as_f32(), metrics.name_line.as_f32()).max(0.0));
    let left =
        inner_x + px(centred(inner_w.as_f32(), name.width().as_f32()).max(0.0));
    let _ = name.paint(
        Point::new(left, top),
        metrics.name_line,
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "the paint pass threads window state; a struct would only move
              these fields somewhere else"
)]
fn paint_labels(
    labels: &[Label],
    bounds: Bounds<Pixels>,
    view: View,
    colors: &Colors,
    font: &SharedString,
    rem: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    let metrics = label_metrics(rem, view.scale);
    let font = Font {
        family: font.clone(),
        ..Font::default()
    };
    let min_width = metrics.name * 3.3;

    for label in labels {
        // A subdivided directory's name lives in the band it reserved; a leaf's
        // fills its own tile. Either way the mask is the region the label owns,
        // so no label can reach into another tile.
        let owned = label.header.unwrap_or(label.rect);
        let rect = view.project(owned);
        if px(rect.w) < min_width || px(rect.h) < metrics.name {
            continue;
        }
        let mask = to_window(&rect, bounds);
        let color = if label.marked {
            colors.marked_label
        } else if label.dim {
            colors.label_dim
        } else {
            colors.label(label.depth)
        };
        // The first level is set in bold in its band: it names a region.
        let weight = if label.depth == 0 && label.header.is_some() {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        };
        let style = LabelStyle {
            metrics,
            name_run: TextRun {
                len: label.text.len(),
                font: Font {
                    weight,
                    ..font.clone()
                },
                color,
                ..TextRun::default()
            },
            size_run: TextRun {
                len: label.size_text.len(),
                font: font.clone(),
                color: colors.label_dim,
                ..TextRun::default()
            },
        };

        window.with_content_mask(
            Some(ContentMask { bounds: mask }),
            |window| {
                if label.header.is_some() {
                    paint_header_label(label, mask, &style, window, cx);
                } else {
                    paint_tile_label(label, mask, &style, window, cx);
                }
            },
        );
    }
}

fn to_window(rect: &Rect, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        Point::new(bounds.origin.x + px(rect.x), bounds.origin.y + px(rect.y)),
        Size::new(px(rect.w), px(rect.h)),
    )
}

fn rem_px(rems: f32, rem_size: Pixels) -> Pixels {
    px(rems * rem_size.as_f32())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_metrics_follow_the_view_zoom() {
        let one = label_metrics(px(16.0), 1.0);
        let two = label_metrics(px(16.0), 2.0);
        assert!((one.name.as_f32() - 12.0).abs() < 0.001);
        assert!((two.name.as_f32() - 24.0).abs() < 0.001);
        let size = one.size.as_f32() * 2.0;
        let name_line = one.name_line.as_f32() * 2.0;
        let pad = one.pad.as_f32() * 2.0;
        assert!((two.size.as_f32() - size).abs() < 0.001);
        assert!((two.name_line.as_f32() - name_line).abs() < 0.001);
        assert!((two.pad.as_f32() - pad).abs() < 0.001);
        // Past the cap, extra zoom goes to the tile, not the type.
        let three = label_metrics(px(16.0), 3.0);
        let eight = label_metrics(px(16.0), 8.0);
        assert!((eight.name.as_f32() - three.name.as_f32()).abs() < 0.001);
        assert!((three.name.as_f32() - 36.0).abs() < 0.001);
    }

    #[test]
    fn text_is_centred_on_both_axes() {
        assert!((centred(120.0, 40.0) - 40.0).abs() < 0.001);
        assert!((centred(40.0, 120.0) + 40.0).abs() < 0.001);
    }

    #[test]
    fn wrapping_uses_the_room_above_the_size_line() {
        assert_eq!(max_name_lines(100.0, 16.0, Some(15.0)), 5);
        assert_eq!(max_name_lines(100.0, 16.0, None), 6);
        assert_eq!(max_name_lines(20.0, 16.0, Some(15.0)), 1);
    }
}
