//! The screens: explore, review, running and done.
//!
//! Each function is a pure reading of [`Disktree`], so what a screen shows is
//! always exactly what the state says — there is no second copy of anything to
//! keep in sync.

use disktree_core::classify::Category;
use disktree_core::insights::{Candidate, Finding, STALE_DAYS};
use disktree_core::removal::{Plan, RemovalMode, Target};
use disktree_core::size::human_bytes;
use disktree_core::tree::Metric;
use gpui_kit::base::{CheckboxState, Scrollbar, ScrollbarAxis, ScrollbarMode};
use gpui_kit::{
    App, AppContext as _, ClickEvent, Context, Div, DragMoveEvent, ElementId,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseDownEvent, ParentElement, Pixels, Rems, ScrollHandle, SharedString,
    Size, Stateful, StatefulInteractiveElement as _, Styled, Window, anchored,
    deferred, div, pattern_slash, px, relative,
};
use gpui_omarchy::{
    ActiveTheme, ButtonVariant, ChoiceItem, Theme, alert_dialog, button,
    button_group, checkbox, dialog_button, dialog_description, dialog_popup,
    dialog_title, separator, with_tooltip,
};

use gpui_kit::prelude::FluentBuilder as _;

use crate::file_times::FileTimes;
use crate::palette::{self, ColorKey, Tone};
use crate::state::{ColorMode, Crumb, Disktree, Screen, SortKey, panel_width};
use crate::treemap_view::{self, Mosaic};
use crate::ui::{icon, size, space, text};
use crate::widgets;

/// How many marks the review screen lists. Everything above the cap is still
/// removed; the list only stops being exhaustive, which it says out loud.
const LIST_LIMIT: usize = 1200;

/// Legend labels sit one step above captions so file types stay readable
/// without making the mosaic give up much height.
const LEGEND_TEXT: Rems = Rems(0.8125);

/// The whole window.
pub fn root(
    app: &mut Disktree,
    window: &mut Window,
    cx: &mut Context<'_, Disktree>,
) -> Stateful<Div> {
    let theme = cx.omarchy().clone();
    let body = match app.screen {
        Screen::Explore => explore(app, window, cx),
        Screen::Review => review(app, window, cx),
        Screen::Running => running(app, cx),
        Screen::Done => done(app, cx),
    };

    let mut root = div()
        .id("disktree-root")
        .debug_selector(|| "disktree-root".into())
        .track_focus(&app.focus)
        .key_context("Disktree")
        .on_action(cx.listener(|this, _: &crate::app_menu::Rescan, _, cx| {
            // Where `r` would: not behind the confirmation, and not under
            // the review list or a removal that is still running.
            if this.can_start_over() {
                this.start_scan(cx);
            }
        }))
        .on_action(cx.listener(
            |this, _: &crate::app_menu::OpenFolder, _, cx| {
                if this.can_start_over() {
                    Disktree::open_folder(cx);
                }
            },
        ))
        .on_action(cx.listener(
            |this, _: &crate::app_menu::ShowInFinder, _, cx| {
                this.reveal_target(cx);
            },
        ))
        // Only where the history buttons are: the review screen has none.
        .on_action(cx.listener(|this, _: &crate::app_menu::GoBack, _, cx| {
            if this.screen == Screen::Explore {
                this.go_back(cx);
            }
        }))
        .on_action(cx.listener(
            |this, _: &crate::app_menu::GoForward, _, cx| {
                if this.screen == Screen::Explore {
                    this.go_forward(cx);
                }
            },
        ))
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if this.zoom_interface(event, window) {
                cx.notify();
                return;
            }
            this.on_key_down(event, cx);
            this.apply_focus(window, cx);
        }))
        .relative()
        .flex()
        .flex_col()
        .size_full()
        .bg(theme.background)
        .text_color(theme.foreground)
        .font_family(theme.font)
        .text_size(text::BODY)
        .child(body);
    if let Some(tip) = cursor_tooltip(app, window, cx) {
        root = root.child(tip);
    }
    if app.show_help {
        root = root.child(help_overlay(app, cx, window.viewport_size()));
    }
    if app.volumes_open {
        root = root.child(volumes_dialog(app, cx));
    }
    if app.recent_open {
        root = root.child(recent_dialog(app, cx));
    }
    if app.confirm_open {
        root = root.child(delete_dialog(app, cx));
    }
    root
}

/// Picking another volume scans it from scratch: the picker lists every
/// volume with its free space, and the choice is the new root.
fn volumes_dialog(
    app: &Disktree,
    cx: &mut Context<'_, Disktree>,
) -> impl IntoElement {
    let theme = cx.omarchy().clone();
    let cancel = cx.entity().downgrade();
    let mut rows = div()
        .id("volume-rows")
        .debug_selector(|| "volume-rows".into())
        .flex()
        .flex_col()
        .gap(space::XS);
    if app.volumes_loading {
        rows = rows.child(dialog_description("正在查找卷\u{2026}", cx));
    } else if app.volumes.is_empty() {
        rows = rows.child(dialog_description("没有其他可读取的卷。", cx));
    }
    for (index, volume) in app.volumes.iter().enumerate() {
        let highlighted = index == app.volume_highlight;
        let free = volume.space.map_or_else(
            || "可用空间未知".to_string(),
            |space| format!("{} 可用", human_bytes(space.available)),
        );
        let label = match &volume.device {
            Some(device) => format!(
                "{}  \u{00b7}  {device}  \u{00b7}  {free}",
                volume.point.display()
            ),
            None => format!("{}  \u{00b7}  {free}", volume.point.display()),
        };
        rows = rows.child(
            div()
                .id(ElementId::Name(format!("volume-{index}").into()))
                .px(space::MD)
                .py(space::SM)
                .text_size(text::BODY)
                .text_color(if highlighted {
                    theme.bright
                } else {
                    theme.foreground
                })
                // Only the row the keys are on is tinted: a second highlight
                // would read as a second selection.
                .when(highlighted, |row| row.bg(theme.accent.opacity(0.18)))
                .hover(|row| row.bg(theme.accent.opacity(0.1)))
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.volume_highlight = index;
                    this.choose_volume(cx);
                    window.focus(&this.focus, cx);
                })),
        );
    }
    let popup = dialog_popup(cx)
        .child(dialog_title("扫描卷", cx))
        .child(dialog_description(
            "上下键移动，Enter 扫描该卷，Escape 留在此处。",
            cx,
        ))
        .child(rows);
    let centred = centred_popup(popup, {
        let close = cancel.clone();
        move |_, window, cx| {
            let _ = close.update(cx, |this, cx| {
                this.close_volumes(cx);
                this.apply_focus(window, cx);
            });
        }
    });
    let accept = cx.entity().downgrade();
    alert_dialog(&app.confirm_focus, cx)
        .open(true)
        .on_ok(move |_, window, cx| {
            let _ = accept.update(cx, |this, cx| {
                this.choose_volume(cx);
                this.apply_focus(window, cx);
            });
            false
        })
        .on_cancel(move |_, window, cx| {
            let _ = cancel.update(cx, |this, cx| {
                this.close_volumes(cx);
                this.apply_focus(window, cx);
            });
            false
        })
        .popup(centred)
}

/// The roots scanned before, newest first: picking one scans it again from
/// scratch, so going back to yesterday's folder does not mean navigating to
/// it again.
fn recent_dialog(
    app: &Disktree,
    cx: &mut Context<'_, Disktree>,
) -> impl IntoElement {
    let theme = cx.omarchy().clone();
    let cancel = cx.entity().downgrade();
    let mut rows = div()
        .id("recent-rows")
        .debug_selector(|| "recent-rows".into())
        .flex()
        .flex_col()
        .gap(space::XS);
    if app.recent_last.is_none() && app.recent.is_empty() {
        rows = rows.child(dialog_description(
            "还没有记录：打开过的目录会出现在这里。",
            cx,
        ));
    }
    for (index, root) in
        app.recent_last.iter().chain(app.recent.iter()).enumerate()
    {
        let highlighted = index == app.recent_highlight;
        let from_last_run = app.recent_is_last(index);
        // The full path is what the row cannot show once it is folded, so it
        // goes on the hover tooltip: the row stays one line, the whole path is
        // still one hover away.
        let full = root.display().to_string();
        let tip = full.clone();
        rows = rows.child(
            div()
                .id(ElementId::Name(format!("recent-{index}").into()))
                .flex()
                .items_center()
                .gap(space::SM)
                .px(space::MD)
                .py(space::SM)
                .text_size(text::BODY)
                .text_color(if highlighted {
                    theme.bright
                } else {
                    theme.foreground
                })
                .when(highlighted, |row| row.bg(theme.accent.opacity(0.18)))
                .hover(|row| row.bg(theme.accent.opacity(0.1)))
                .child(with_tooltip(
                    div()
                        .id(ElementId::Name(
                            format!("recent-path-{index}").into(),
                        ))
                        .flex_1()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(shortened_path_columns(&full, RECENT_COLUMNS)),
                    tip,
                ))
                .when(from_last_run, |row| {
                    row.child(
                        div()
                            .text_size(text::CAPTION)
                            .text_color(theme.foreground.opacity(0.55))
                            .child("上次关闭时"),
                    )
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.recent_highlight = index;
                    this.choose_recent(cx);
                    window.focus(&this.focus, cx);
                })),
        );
    }
    let popup = dialog_popup(cx)
        .child(dialog_title("最近打开的目录", cx))
        .child(dialog_description(
            "上下键移动，Enter 重新扫描，Escape 留在此处；标着“上次关闭时”的一行是上次退出时停留的目录。",
            cx,
        ))
        .child(rows);
    let centred = centred_popup(popup, {
        let close = cancel.clone();
        move |_, window, cx| {
            let _ = close.update(cx, |this, cx| {
                this.close_recent(cx);
                this.apply_focus(window, cx);
            });
        }
    });
    let accept = cx.entity().downgrade();
    alert_dialog(&app.confirm_focus, cx)
        .open(true)
        .on_ok(move |_, window, cx| {
            let _ = accept.update(cx, |this, cx| {
                this.choose_recent(cx);
                this.apply_focus(window, cx);
            });
            false
        })
        .on_cancel(move |_, window, cx| {
            let _ = cancel.update(cx, |this, cx| {
                this.close_recent(cx);
                this.apply_focus(window, cx);
            });
            false
        })
        .popup(centred)
}

/// Put a dialog's popup in the middle of the window, and close it when a
/// click lands outside it.
///
/// The base dialog hosts its popup as an ordinary child of a full-window box,
/// so a popup lands in the top-left corner unless something centres it. That
/// something ends up in front of the backdrop, which is what used to receive
/// the click that dismisses a dialog, so the click is taken here instead. The
/// card stops a mouse-down from reaching this wrapper, so a click on the
/// dialog itself stays the dialog's own.
fn centred_popup(
    card: impl IntoElement,
    on_outside: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id("dialog-outside")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        // Any button, as the backdrop took them: a right-click outside closes
        // the dialog too.
        .on_any_mouse_down(move |event, window, cx| {
            cx.stop_propagation();
            on_outside(event, window, cx);
        })
        .child(
            div()
                .id("dialog-card")
                .on_any_mouse_down(
                    |_: &MouseDownEvent, _: &mut Window, cx: &mut App| {
                        cx.stop_propagation();
                    },
                )
                .child(card),
        )
}

/// The one question disktree asks: a permanent deletion cannot be undone, so
/// it is an alert dialog that names what goes and what comes back. The trash is
/// reversible and needs no dialog.
fn delete_dialog(
    app: &Disktree,
    cx: &mut Context<'_, Disktree>,
) -> impl IntoElement {
    let plan = app.plan();
    let title = match plan.targets.as_slice() {
        [only] => format!("永久删除「{}」？", short_name(&only.path)),
        targets => format!("永久删除 {} 项？", targets.len()),
    };
    let body = format!(
        "将释放 {}。已删除的文件无法恢复；如果以后可能还要用，请先移到回收站。",
        human_bytes(plan.bytes())
    );
    let confirm = cx.entity().downgrade();
    let cancel = confirm.clone();
    let actions = div()
        .flex()
        .flex_row()
        .justify_end()
        .gap(space::SM)
        .child(
            dialog_button(
                "delete-cancel",
                "取消",
                ButtonVariant::Secondary,
                cx,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.cancel_delete(cx);
                this.apply_focus(window, cx);
            })),
        )
        .child(
            dialog_button("delete-confirm", "删除", ButtonVariant::Danger, cx)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.confirm_delete(cx);
                    this.apply_focus(window, cx);
                })),
        );
    let popup = dialog_popup(cx)
        .child(dialog_title(title, cx))
        .child(dialog_description(body, cx))
        .child(actions);
    // Built before the chain below, which moves `cancel` into its own
    // handler for Escape.
    let centred = centred_popup(popup, {
        let close = cancel.clone();
        move |_, window, cx| {
            let _ = close.update(cx, |this, cx| {
                this.cancel_delete(cx);
                this.apply_focus(window, cx);
            });
        }
    });
    alert_dialog(&app.confirm_focus, cx)
        .open(true)
        .on_ok(move |_, window, cx| {
            let _ = confirm.update(cx, |this, cx| {
                this.confirm_delete(cx);
                this.apply_focus(window, cx);
            });
            false
        })
        .on_cancel(move |_, window, cx| {
            let _ = cancel.update(cx, |this, cx| {
                this.cancel_delete(cx);
                this.apply_focus(window, cx);
            });
            false
        })
        .popup(centred)
}

// ── explore ─────────────────────────────────────────────────────────────

fn explore(
    app: &mut Disktree,
    window: &mut Window,
    cx: &mut Context<'_, Disktree>,
) -> Div {
    let theme = cx.omarchy().clone();
    let mosaic: Mosaic = app.prepare();
    let width_rems = window.viewport_size().width.as_f32() / app.rem;
    // The panel is where the selection, the marks and the disk live; it
    // only gives way when the mosaic would be too narrow to read.
    let panel = app.show_selection && width_rems >= PANEL_SHOWN_REMS;
    if panel && let Some(path) = selection_checkout(app) {
        app.ensure_git(&path, cx);
    }

    let viewport = if app.tree().is_none() {
        // The first walk of a home directory takes long enough that an
        // empty viewport would look broken; count the work instead.
        scanning_panel(app, &theme, cx).into_any_element()
    } else {
        treemap_view::mosaic(mosaic, app, window, cx).into_any_element()
    };

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        // A press on any chrome around the mosaic drops a focused legend
        // type. The mosaic and legend entries stop propagation themselves.
        .on_any_mouse_down(cx.listener(
            |this, _: &MouseDownEvent, _, cx| {
                this.clear_legend_focus(cx);
            },
        ))
        .child(top_bar(app, &theme, window, cx))
        .child(
            div()
                .id("explore-body")
                .flex()
                .flex_row()
                .flex_1()
                .min_h_0()
                // The panel's handle starts the drag; the width follows the
                // pointer from here, wherever it goes in the window.
                .on_drag_move(cx.listener(
                    |this, event: &DragMoveEvent<PanelDrag>, window, cx| {
                        let width = panel_width(
                            event.event.position.x.as_f32(),
                            window.viewport_size().width.as_f32(),
                            this.rem,
                        );
                        if (width - this.panel_rems).abs() > 1e-4 {
                            this.drag_panel_to(width);
                            cx.notify();
                        }
                    },
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .child(trail_and_legend(app, &theme, cx))
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_h_0()
                                .px(space::LG)
                                .pb(space::SM)
                                .child(viewport),
                        ),
                )
                .children(panel.then(|| {
                    // A short window gives the panel's lists less room than
                    // the selection block wants; it steps down a size rather
                    // than squeezing them to a single row.
                    let compact =
                        window.viewport_size().height < px(720.);
                    side_panel(app, &theme, compact, cx)
                })),
        )
        .child(key_bar(app, &theme, cx))
}

/// The selection, when it is a checkout git can say something about.
fn selection_checkout(app: &Disktree) -> Option<std::path::PathBuf> {
    let target = app.action_target()?;
    let node = app.node_at(&target)?;
    if !node.is_dir() {
        return None;
    }
    let path = app.path_at(&target)?;
    crate::git::is_checkout(&path).then_some(path)
}

/// Width, in rem, below which the side panel gives the mosaic its room.
const PANEL_SHOWN_REMS: f32 = 52.0;

/// What the panel handle drags. The width itself lives in the app state.
#[derive(Clone, Copy, Debug)]
struct PanelDrag;

/// A drag needs a view to draw under the pointer; resizing draws nothing.
struct NoGhost;

impl gpui_kit::Render for NoGhost {
    fn render(
        &mut self,
        _: &mut Window,
        _: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        div()
    }
}

// ── top bar ─────────────────────────────────────────────────────────────

/// The app, what the whole scan found, and the controls that decide what
/// is measured, on the edge they own.
fn top_bar(
    app: &Disktree,
    theme: &Theme,
    window: &mut Window,
    cx: &mut Context<'_, Disktree>,
) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(space::LG)
        .px(space::LG)
        .py(space::MD)
        .border_b_1()
        .border_color(theme.divider())
        .child(logo(theme))
        // Where you are is navigation, and it belongs to the whole window.
        .child(trail(app, theme, cx))
        .child(div().flex_1())
        .child(view_settings(app, window, cx))
}

/// The trail, from `/`. Above the scanned root, a crumb widens the scan;
/// in the tree, it goes there, and its ▾ lists its siblings to jump to.
/// A deep trail keeps its first two steps and its last four.
fn trail(app: &Disktree, theme: &Theme, cx: &Context<'_, Disktree>) -> Div {
    let steps = app.breadcrumbs();
    let last = steps.len().saturating_sub(1);
    let widening = app.scan.is_some() && app.scan_root != app.root_path;
    let hidden = if steps.len() > TRAIL_STEPS {
        2..steps.len() - (TRAIL_STEPS - 3)
    } else {
        0..0
    };
    // Short of room, the trail gives up its start, never the crumb you are
    // in and its menu: content packed to the end overflows to the left.
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_end()
        .gap(space::XXS)
        .min_w_0()
        .overflow_hidden();
    for (index, (label, step)) in steps.into_iter().enumerate() {
        if hidden.contains(&index) {
            if index == hidden.start {
                row = row.child(separator_glyph(theme)).child(
                    div()
                        .px(space::XS)
                        .text_color(theme.secondary.opacity(0.6))
                        .child("…"),
                );
            }
            continue;
        }
        // A long folder name keeps its head and its tail, the way Explorer
        // shortens a path, rather than losing its end to the clip.
        let label = shortened_crumb(&label);
        // The root is its own separator: "/" then "home", not "/ / home".
        if index > 1 {
            row = row.child(separator_glyph(theme));
        }
        let id = ElementId::Name(SharedString::from(format!("crumb-{index}")));
        let crumb = match step {
            Crumb::Above(path) => {
                let pending = widening && app.scan_root == path;
                with_tooltip(
                    widgets::crumb(id, label, false, cx)
                        .text_color(if pending {
                            palette::highlight(theme)
                        } else {
                            theme.secondary.opacity(0.7)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.widen_to(path.clone(), cx);
                        })),
                    "从这里扫描 \u{00b7} 下方内容会被复用",
                )
                .into_any_element()
            }
            Crumb::Tree(path) => {
                tree_crumb(app, theme, &id, label, path, index == last, cx)
            }
        };
        row = row.child(crumb);
    }
    // The trail's own menu: the roots scanned before, one click away. A mouse
    // route matters here — those folders may be on another drive, pages back.
    let recent = with_tooltip(
        widgets::crumb(ElementId::Name("crumb-recent".into()), "…", false, cx)
            .text_color(theme.secondary.opacity(0.7))
            .on_click(cx.listener(|this, _, _, cx| {
                this.open_recent(cx);
            })),
        "最近打开的目录（含上次关闭时的那一层）",
    );
    row = row.child(separator_glyph(theme)).child(recent);
    row
}

/// Steps a trail shows before it folds its middle into an ellipsis.
const TRAIL_STEPS: usize = 7;

/// Characters a crumb shows before it is shortened, and how many it keeps at
/// each end. Wide enough for an ordinary folder name, narrow enough that four
/// of them still fit beside the quick actions.
const CRUMB_CHARS: usize = 16;
const CRUMB_HEAD: usize = 10;
const CRUMB_TAIL: usize = 5;

/// `label`, shortened in the middle if it is too long for a crumb.
fn shortened_crumb(label: &str) -> String {
    let count = label.chars().count();
    if count <= CRUMB_CHARS {
        return label.to_string();
    }
    let head: String = label.chars().take(CRUMB_HEAD).collect();
    let tail: String = label
        .chars()
        .skip(count.saturating_sub(CRUMB_TAIL))
        .collect();
    format!("{head}…{tail}")
}

/// The platform's path separator, so the trail reads like the paths shown
/// elsewhere: `/` here, `\` on Windows.
fn separator_glyph(theme: &Theme) -> Div {
    div()
        .text_color(theme.secondary.opacity(0.5))
        .text_size(text::BODY)
        .child(std::path::MAIN_SEPARATOR_STR)
}

/// A crumb in the tree. Its label goes there (the current one opens the
/// menu instead, being there already); its ▾ opens the sibling menu.
fn tree_crumb(
    app: &Disktree,
    theme: &Theme,
    id: &ElementId,
    label: String,
    path: Vec<usize>,
    current: bool,
    cx: &Context<'_, Disktree>,
) -> gpui_kit::AnyElement {
    let Some((&index, parent)) = path.split_last() else {
        // The scanned root: no siblings in the tree to offer.
        return root_crumb(app, theme, id, label, current, cx);
    };
    let parent = parent.to_vec();
    let open = app
        .crumb_menu
        .as_ref()
        .is_some_and(|menu| menu.parent == parent && menu.current == index);
    let chevron_path = path.clone();
    let label_path = path;
    let chip = div()
        .flex()
        .flex_row()
        .items_center()
        .when(current || open, |this| this.bg(theme.hover_fill()))
        .child(widgets::crumb(id.clone(), label, current, cx).on_click(
            cx.listener(move |this, _, _, cx| {
                if current {
                    this.open_crumb_menu(&label_path, cx);
                } else {
                    this.go_to(label_path.clone(), cx);
                }
            }),
        ))
        .child(
            div()
                .id(ElementId::Name(format!("{id}-menu").into()))
                .debug_selector({
                    let name = format!("{id}-menu");
                    move || name
                })
                .px(space::XS)
                .py(space::XXS)
                .text_size(text::CAPTION)
                .text_color(theme.secondary)
                .hover(|style| {
                    style.bg(theme.hover_fill()).text_color(theme.bright)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.crumb_menu.is_some() {
                        this.crumb_menu = None;
                        cx.notify();
                    } else {
                        this.open_crumb_menu(&chevron_path, cx);
                    }
                }))
                .child("▾"),
        );
    div()
        .flex()
        .flex_col()
        .child(chip)
        .when(open, |this| {
            this.child(
                deferred(
                    anchored()
                        .snap_to_window_with_margin(px(8.))
                        .offset(gpui_kit::point(px(0.), px(4.)))
                        .child(sibling_menu(app, theme, &parent, cx)),
                )
                .with_priority(2),
            )
        })
        .into_any_element()
}

/// The scanned root's crumb. The scan begins here, so the tree holds none of
/// its siblings; when a directory does hold it, its ▾ lists the folders beside
/// it, read from disk as the menu opens.
fn root_crumb(
    app: &Disktree,
    theme: &Theme,
    id: &ElementId,
    label: String,
    current: bool,
    cx: &Context<'_, Disktree>,
) -> gpui_kit::AnyElement {
    let open = app.root_menu.is_some();
    let mut chip = div()
        .flex()
        .flex_row()
        .items_center()
        .when(current || open, |this| this.bg(theme.hover_fill()))
        .child(widgets::crumb(id.clone(), label, current, cx).on_click(
            cx.listener(|this, _, _, cx| this.go_to(Vec::new(), cx)),
        ));
    if app.root_parent().is_some() {
        chip = chip.child(
            div()
                .id(ElementId::Name(format!("{id}-menu").into()))
                .debug_selector({
                    let name = format!("{id}-menu");
                    move || name
                })
                .px(space::XS)
                .py(space::XXS)
                .text_size(text::CAPTION)
                .text_color(theme.secondary)
                .hover(|style| {
                    style.bg(theme.hover_fill()).text_color(theme.bright)
                })
                .on_click(cx.listener(|this, _, _, cx| this.open_root_menu(cx)))
                .child("▾"),
        );
    }
    div()
        .flex()
        .flex_col()
        .child(chip)
        .when(open, |this| {
            this.child(
                deferred(
                    anchored()
                        .snap_to_window_with_margin(px(8.))
                        .offset(gpui_kit::point(px(0.), px(4.)))
                        .child(root_sibling_menu(app, theme, cx)),
                )
                .with_priority(2),
            )
        })
        .into_any_element()
}

/// The folders beside the scanned root, by name. The scan never measured
/// them, so no size is shown; picking one makes it the root.
fn root_sibling_menu(
    app: &Disktree,
    theme: &Theme,
    cx: &Context<'_, Disktree>,
) -> impl IntoElement {
    let menu = app.root_menu.as_ref();
    let entries = menu.map_or(&[][..], |menu| menu.entries.as_slice());
    let current = menu.map_or(0, |menu| menu.current);
    let highlighted = menu.map_or(0, |menu| menu.highlighted);
    let parent_name = app
        .root_parent()
        .and_then(std::path::Path::file_name)
        .map_or_else(String::new, |name| name.to_string_lossy().to_string());
    let mut panel = div()
        .id("root-sibling-menu")
        .debug_selector(|| "root-sibling-menu".into())
        .occlude()
        .flex()
        .flex_col()
        .w(size::SIBLING_MENU)
        .max_h(size::SIBLING_MENU_HEIGHT)
        .overflow_y_scroll()
        .p(space::XS)
        .bg(theme.surface)
        .border_1()
        .border_color(theme.control_border())
        .shadow_lg()
        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
            this.root_menu = None;
            cx.notify();
        }))
        .child(
            div()
                .px(space::SM)
                .py(space::XS)
                .text_size(text::CAPTION)
                .text_color(theme.secondary.opacity(0.8))
                .child(format!("「{parent_name}」中的同级目录")),
        );
    for (row_index, entry) in entries.iter().enumerate() {
        let is_current = row_index == current;
        let is_highlighted = row_index == highlighted;
        let name = entry.name.clone();
        panel = panel.child(
            div()
                .id(ElementId::Name(format!("root-sibling-{row_index}").into()))
                .flex()
                .flex_row()
                .items_center()
                .gap(space::MD)
                .px(space::SM)
                .py(space::XS)
                .when(is_highlighted, |this| this.bg(theme.hover_fill()))
                .hover(|style| style.bg(theme.hover_fill()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.choose_root(row_index, cx);
                    window.focus(&this.focus, cx);
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(text::BODY)
                        .text_color(theme.bright)
                        .when(is_current, |this| {
                            this.font_weight(FontWeight::BOLD)
                        })
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(name),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(text::CAPTION)
                        .text_color(theme.secondary.opacity(0.7))
                        .child("未扫描"),
                ),
        );
    }
    if entries.is_empty() {
        panel = panel.child(
            div()
                .px(space::SM)
                .py(space::XS)
                .text_size(text::BODY)
                .text_color(theme.secondary)
                .child("这一层没有别的文件夹"),
        );
    }
    panel
}

/// The siblings of a crumb, largest first, with a share bar in each one's
/// colour and its size: a sideways jump without going up first.
fn sibling_menu(
    app: &Disktree,
    theme: &Theme,
    parent: &[usize],
    cx: &Context<'_, Disktree>,
) -> impl IntoElement {
    let (rows, more) = app.siblings(parent);
    let menu = app.crumb_menu.clone();
    let largest = rows.first().map_or(1, |row| row.value.max(1));
    let parent_name = app.node_at(parent).map_or_else(String::new, |node| {
        if parent.is_empty() {
            crate::marks::display_path(&app.root_path, app.home.as_deref())
        } else {
            node.name.to_string()
        }
    });
    let metric = app.options.metric;
    let mut panel = div()
        .id("sibling-menu")
        .debug_selector(|| "sibling-menu".into())
        .occlude()
        .flex()
        .flex_col()
        .w(size::SIBLING_MENU)
        .max_h(size::SIBLING_MENU_HEIGHT)
        .overflow_y_scroll()
        .p(space::XS)
        .bg(theme.surface)
        .border_1()
        .border_color(theme.control_border())
        .shadow_lg()
        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
            this.crumb_menu = None;
            cx.notify();
        }))
        .child(
            div()
                .px(space::SM)
                .py(space::XS)
                .text_size(text::CAPTION)
                .text_color(theme.secondary.opacity(0.8))
                .child(format!("「{parent_name}」中的同级项")),
        );
    for (row_index, row) in rows.into_iter().enumerate() {
        let current =
            menu.as_ref().is_some_and(|menu| menu.current == row.index);
        let highlighted = menu
            .as_ref()
            .is_some_and(|menu| menu.highlighted == row_index);
        let parent = parent.to_vec();
        let accent = palette::category_accent(theme, row.category);
        let value = match metric {
            Metric::Bytes => human_bytes(row.value),
            Metric::Files => widgets::human_count(row.value),
        };
        panel = panel.child(
            div()
                .id(ElementId::Name(format!("sibling-{row_index}").into()))
                .flex()
                .flex_row()
                .items_center()
                .gap(space::MD)
                .px(space::SM)
                .py(space::XS)
                .when(highlighted, |this| this.bg(theme.hover_fill()))
                .hover(|style| style.bg(theme.hover_fill()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.choose_sibling(&parent, row.index, cx);
                    window.focus(&this.focus, cx);
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(text::BODY)
                        .text_color(if row.is_dir {
                            theme.bright
                        } else {
                            theme.foreground
                        })
                        .when(current, |this| {
                            this.font_weight(FontWeight::BOLD)
                        })
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(row.name),
                )
                .child(div().flex_shrink_0().w(size::ROW_BAR).child(
                    widgets::bar(row.value as f32 / largest as f32, accent, cx),
                ))
                .child(
                    div()
                        .flex_shrink_0()
                        .w(size::SIZE_LANE)
                        .flex()
                        .justify_end()
                        .text_size(text::BODY)
                        .text_color(theme.secondary)
                        .child(value),
                ),
        );
    }
    if more > 0 {
        panel = panel.child(
            div()
                .px(space::SM)
                .py(space::XS)
                .text_size(text::CAPTION)
                .text_color(theme.secondary.opacity(0.7))
                .child(format!("另有 {more} 项未列出")),
        );
    }
    panel
}

/// Four tiles in category colours, and the name.
fn logo(theme: &Theme) -> Div {
    let tile = |category| {
        div()
            .size(space::SM)
            .bg(palette::category_accent(theme, category))
    };
    let column = |top, bottom| {
        div()
            .flex()
            .flex_col()
            .gap(space::XXS)
            .child(tile(top))
            .child(tile(bottom))
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(space::SM)
        .flex_shrink_0()
        .child(
            div()
                .flex()
                .flex_row()
                .gap(space::XXS)
                .child(column(Category::Code, Category::Synced))
                .child(column(Category::AgentScratch, Category::Toolchain)),
        )
        .child(
            div()
                .text_size(text::HEADING)
                .font_weight(FontWeight::BOLD)
                .text_color(theme.bright)
                .child("disktree"),
        )
}

/// How the mosaic is measured and drawn, as real controls with visible state.
///
/// Every control hands the keyboard straight back to the treemap: arrows,
/// Space and Enter belong to the tiles, and a settings click must not quietly
/// capture them.
fn view_settings(
    app: &Disktree,
    _window: &mut Window,
    cx: &mut Context<'_, Disktree>,
) -> Div {
    let focus = app.focus.clone();
    let entity = cx.entity().downgrade();

    // Name | Size | Files | Age: one control for what the tiles are ordered
    // by, what areas measure and what colour says. The segment on carries an
    // arrow for the end it sorts from; clicking it again turns the arrow
    // round, and another segment takes its usual end. Plain buttons rather
    // than a RadioGroup: a group ignores a click on the choice already on,
    // and that click is the one that flips the order. Like every other
    // setting, a click hands the keyboard straight back to the treemap.
    let mode = {
        let theme = cx.omarchy().clone();
        let mut group = div()
            .id("mode-group")
            .debug_selector(|| "mode-group".into())
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .gap(space::XS)
            .p(space::XXS)
            .border_1()
            .border_color(theme.divider());
        for (index, key) in SortKey::ALL.into_iter().enumerate() {
            let label = key.label();
            let active = app.mode_index() == index;
            let arrow = if app.sort.desc {
                "\u{2193}"
            } else {
                "\u{2191}"
            };
            let mut segment =
                button(key.id(), "", ButtonVariant::Secondary, cx)
                    .debug_selector(move || key.id().into())
                    .accessibility_label(if active {
                        format!("{label} {arrow}")
                    } else {
                        label.to_owned()
                    })
                    .selected(active)
                    .tab_stop(false)
                    .child(
                        div()
                            .text_size(text::BODY)
                            .text_color(if active {
                                theme.bright
                            } else {
                                theme.foreground
                            })
                            .when(active, |this| {
                                this.font_weight(FontWeight::BOLD)
                            })
                            .child(label),
                    );
            // The arrow slot is on every segment, not only the active one,
            // so the segments keep their width and nothing shifts when the
            // arrow moves.
            segment = segment.child(
                div()
                    .w(icon::SM)
                    .flex()
                    .justify_center()
                    .text_size(text::CAPTION)
                    .text_color(theme.accent)
                    .when(active, |this| this.child(arrow)),
            );
            group = group.child(segment.on_click(cx.listener(
                move |this, _, window, cx| {
                    this.pick_sort(index, cx);
                    window.focus(&this.focus, cx);
                },
            )));
        }
        with_tooltip(
            group,
            "名称、时间：等面积铺；大小、文件数：按数值定面积。\
             颜色：名称、大小、文件数按文件类型，时间按时间档。\
             再点当前项切换正序 / 倒序",
        )
    };

    let check = |on: bool| {
        if on {
            CheckboxState::Checked
        } else {
            CheckboxState::Unchecked
        }
    };
    let hidden = {
        let entity = entity.clone();
        let focus = focus.clone();
        checkbox("hidden", "隐藏文件", check(app.options.include_hidden), cx)
            .tab_stop(false)
            .on_change(move |_, _, window, cx| {
                let _ = entity.update(cx, |this, cx| {
                    this.options.include_hidden = !this.options.include_hidden;
                    this.start_scan(cx);
                });
                window.focus(&focus, cx);
            })
    };
    let apparent = {
        checkbox("apparent", "表观大小", check(app.options.apparent_size), cx)
            .tab_stop(false)
            .on_change(move |_, _, window, cx| {
                let _ = entity.update(cx, |this, cx| {
                    this.options.apparent_size = !this.options.apparent_size;
                    this.start_scan(cx);
                });
                window.focus(&focus, cx);
            })
    };

    let theme = cx.omarchy().clone();
    // Back and forward through the directories visited, beside the choices
    // that change how the one on screen is drawn.
    let travel = |id: &'static str,
                  label: &'static str,
                  enabled: bool,
                  back: bool,
                  go: fn(&mut Disktree, &mut Context<'_, Disktree>),
                  cx: &mut Context<'_, Disktree>| {
        let shown = app.history_hover == Some(back);
        div()
            .id(ElementId::Name(format!("{id}-hover").into()))
            .debug_selector(move || id.into())
            .relative()
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                // Leaving one button can be reported after entering the
                // other; only the button that owns the card takes it away.
                if *hovered {
                    this.history_hover = Some(back);
                } else if this.history_hover == Some(back) {
                    this.history_hover = None;
                }
                cx.notify();
            }))
            .child(
                button(id, label, ButtonVariant::Secondary, cx)
                    .tab_stop(false)
                    .disabled(!enabled)
                    // Borderless: glyphs on the bar, not controls in a
                    // frame. Hover keeps the fill but not the outline it
                    // would add.
                    .hover(|style| {
                        style
                            .bg(theme.hover_fill())
                            .border_color(theme.foreground.opacity(0.))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        go(this, cx);
                        window.focus(&this.focus, cx);
                    })),
            )
            .when(shown, |this| {
                // Anchored to a holder pinned at the button's bottom edge, so
                // the card hangs below it and never covers it; deferred so it
                // paints over the mosaic.
                this.child(
                    div().absolute().top_full().left_0().child(
                        deferred(
                            anchored()
                                .snap_to_window_with_margin(px(8.))
                                .offset(gpui_kit::point(px(0.), px(4.)))
                                .child(history_card(app, back, cx)),
                        )
                        .with_priority(2),
                    ),
                )
            })
    };
    let history = div()
        .flex()
        .flex_row()
        .items_center()
        .child(travel(
            "history-back",
            "<",
            app.can_go_back(),
            true,
            Disktree::go_back,
            cx,
        ))
        .child(travel(
            "history-forward",
            ">",
            app.can_go_forward(),
            false,
            Disktree::go_forward,
            cx,
        ));

    let depth = app.layout_options.max_depth;
    let stepper = |id: &'static str,
                   label: &'static str,
                   step: i32,
                   cx: &mut Context<'_, Disktree>| {
        button(id, label, ButtonVariant::Secondary, cx)
            .tab_stop(false)
            .disabled(if step < 0 { depth <= 1 } else { depth >= 6 })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.adjust_depth(step, cx);
                window.focus(&this.focus, cx);
            }))
    };
    let depth_control = with_tooltip(
        div()
            .id("depth")
            .flex()
            .flex_row()
            .items_center()
            .border_1()
            .border_color(theme.control_border())
            .child(
                div()
                    .px(space::SM)
                    .text_size(text::BODY)
                    .text_color(theme.foreground)
                    .child(format!("深度 {depth}")),
            )
            .child(stepper("depth-less", "\u{2212}", -1, cx))
            .child(stepper("depth-more", "+", 1, cx)),
        "一次绘制的层数 \u{00b7} [ 和 ]",
    );

    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(space::SM)
        .flex_shrink_0()
        .child(history)
        .child(mode)
        .child(hidden)
        .child(apparent)
        .child(depth_control)
        .child(power_efficiency(app, cx))
}

/// What the tooltip says the choice will do, where the gauge alone cannot.
/// Measured on an 18-core Apple silicon Mac scanning its whole Data volume
/// (medians of three): 4 workers 209 s and 433 CPU-seconds, 8 workers 133 s
/// and 580, 18 workers 137 s and 1,314. Elsewhere the shape is expected, not
/// measured, so it gives no numbers.
const POWER_TRADEOFF: &str = if cfg!(target_os = "macos") {
    "大约到 8 个线程为止，扫描会更快：整盘扫描用 8 个线程比「均衡」少用 \
     三分之一时间。再往上不会更快，却要多花一倍多的 CPU，风扇会满速转。"
} else {
    "线程越多，扫描只在一定范围内更快。超过之后只多耗 CPU 而没有收益，\
     风扇还会满速转。"
};

/// How hard a scan may work, as a signal gauge framed like Depth; the
/// presets are in a menu built like the sibling menu, so the control costs
/// the bar no more than one button. Like the other settings, focus returns
/// to the treemap.
fn power_efficiency(app: &Disktree, cx: &Context<'_, Disktree>) -> Div {
    use crate::power::{self, PowerEfficiency};

    let theme = cx.omarchy().clone();
    let cpus = app.cpu_threads;
    let threads = app.options.threads.max_threads.min(cpus);
    let name = app.power_choice.map_or("自定义", PowerEfficiency::name);
    let open = app.power_menu.is_some();
    let trigger = div()
        .id("power-efficiency")
        .debug_selector(|| "power-efficiency".into())
        .flex()
        .flex_row()
        .items_center()
        .border_1()
        .border_color(theme.control_border())
        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
            this.power_hover = *hovered;
            cx.notify();
        }))
        .child(
            button("power-toggle", "", ButtonVariant::Secondary, cx)
                .accessibility_label(format!("电源效率：{name}"))
                .selected(open)
                .tab_stop(false)
                .child(widgets::signal(
                    PowerEfficiency::signal(threads, cpus),
                    cx,
                ))
                .child(
                    div()
                        .text_size(text::CAPTION)
                        .text_color(theme.secondary)
                        .child("\u{25be}"),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_power_menu(cx);
                    window.focus(&this.focus, cx);
                })),
        );
    // An open menu says it all; the tooltip would only cover it.
    let trigger = if open {
        trigger
    } else {
        with_tooltip(
            trigger,
            format!(
                "电源效率：{name} \u{00b7} {cpus} 核中启用 {}\n\
                 {POWER_TRADEOFF}\n下次扫描起生效，并会被记住。",
                power::workers(threads)
            ),
        )
    };
    let mut control = div().relative().child(trigger);
    let Some(highlighted) = app.power_menu else {
        return control;
    };

    let mut menu = div()
        .id("power-menu")
        .debug_selector(|| "power-menu".into())
        .occlude()
        .flex()
        .flex_col()
        .w(size::POWER_MENU)
        .p(space::XS)
        .bg(theme.surface)
        .border_1()
        .border_color(theme.control_border())
        .shadow_lg()
        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
            if !this.power_hover {
                this.power_menu = None;
                cx.notify();
            }
        }))
        .child(
            div()
                .flex()
                .flex_row()
                .justify_between()
                .px(space::SM)
                .py(space::XS)
                .text_size(text::CAPTION)
                .text_color(theme.secondary.opacity(0.8))
                .child("扫描线程数")
                .child(format!("{cpus} 核")),
        );
    for (index, preset) in PowerEfficiency::ALL.into_iter().enumerate() {
        let offered = preset.available(cpus);
        let current = app.power_choice == Some(preset);
        let count = preset.threads(cpus);
        let row = div()
            .id(preset.key())
            .debug_selector(move || preset.key().into())
            .flex()
            .flex_row()
            .items_center()
            .gap(space::MD)
            .px(space::SM)
            .py(space::XS)
            .when(index == highlighted && offered, |this| {
                this.bg(theme.hover_fill())
            })
            // The saved preset keeps its check wherever the highlight goes;
            // bold alone read as losing to the fill under the pointer.
            .child(div().flex_shrink_0().w(icon::SM).when(current, |this| {
                this.debug_selector(|| "power-check".into()).child(
                    gpui_omarchy::icon(gpui_omarchy::IconName::Check)
                        .size(icon::SM)
                        .text_color(theme.accent),
                )
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(text::BODY)
                    .text_color(theme.bright)
                    .when(current, |this| this.font_weight(FontWeight::BOLD))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(preset.name()),
            )
            .child(div().flex_shrink_0().w(size::ROW_BAR).child(widgets::bar(
                count as f32 / cpus as f32,
                theme.accent,
                cx,
            )))
            .child(
                div()
                    .flex_shrink_0()
                    .w(size::SIZE_LANE)
                    .flex()
                    .justify_end()
                    .text_size(text::BODY)
                    .text_color(theme.secondary)
                    .child(power::workers(count)),
            );
        // A preset this machine cannot tell apart from the one below it is
        // shown, so the scale stays the same everywhere, but not offered.
        let row = if offered {
            // The pointer moves the one highlight the arrows move, so two
            // filled rows never compete with the check.
            row.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered && this.power_menu.is_some() {
                    this.power_menu = Some(index);
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.set_power_efficiency(preset, cx);
                window.focus(&this.focus, cx);
            }))
        } else {
            let below = PowerEfficiency::ALL[index - 1].name();
            with_tooltip(
                row.opacity(0.45),
                format!("与「{below}」相同（{cpus} 核，无法再细分）"),
            )
        };
        menu = menu.child(row);
    }
    control = control.child(
        div().absolute().top_full().right_0().child(
            deferred(
                // Hung from the gauge's right edge: the bar's last control,
                // so the menu opens inward rather than off the window.
                anchored()
                    .anchor(gpui_kit::Anchor::TopRight)
                    .snap_to_window_with_margin(px(8.))
                    .offset(gpui_kit::point(px(0.), px(4.)))
                    .child(menu),
            )
            .with_priority(2),
        ),
    );
    control
}

// ── trail and legend ────────────────────────────────────────────────────

/// Where you are, as a clickable trail, and what the colours mean, on one
/// row over the mosaic.
fn trail_and_legend(
    app: &Disktree,
    theme: &Theme,
    cx: &Context<'_, Disktree>,
) -> Div {
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(space::LG)
        .px(space::LG)
        .py(space::SM)
        .child(scan_totals(app, theme));
    if app.find_open || !app.find.is_empty() {
        row = row.child(find_field(app, theme));
    }
    row.child(legend(app, theme, cx))
}

/// What the directory on screen holds, as one quiet line: which directory it
/// is, then the totals the treemap below is drawn from. At the scanned root
/// those totals are the whole scan.
fn scan_totals(app: &Disktree, theme: &Theme) -> Div {
    let (bytes, files, dirs) = app.totals();
    let errors = app.progress.errors;
    let here = shortened_path(&crate::marks::display_path(
        &app.current_path(),
        app.home.as_deref(),
    ));
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(space::SM)
        .flex_shrink_0()
        .text_size(text::CAPTION)
        .text_color(theme.secondary)
        .child(
            div()
                .max_w(px(420.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(theme.secondary.opacity(0.8))
                .child(format!("{here} \u{00b7}")),
        )
        .child(div().text_color(theme.foreground).child(human_bytes(bytes)))
        .child(format!(
            "· {} 个文件 · {} 个目录",
            widgets::human_count(files),
            widgets::human_count(dirs)
        ))
        // Unreadable paths are a property of the walk, not of the directory
        // being looked at: said once, at the root.
        .when(errors > 0 && app.crumbs.is_empty(), |this| {
            this.child(div().text_color(theme.warning).child(format!(
                "· {} 项不可读取",
                widgets::human_count(errors)
            )))
        })
}

/// Characters a path on the totals line shows before it is shortened, and how
/// many it keeps at each end: enough for a folder or two, and the end that
/// says which one it is.
const PATH_CHARS: usize = 42;
const PATH_HEAD: usize = 26;
const PATH_TAIL: usize = 14;

/// The same for a path in the recent-roots dialog: that card is narrower than
/// the totals line and the row has to share it with the「上次关闭时」caption,
/// so it folds sooner. Counted in display columns rather than characters so
/// the fold lands in the middle of the line even when the names are Chinese.
const RECENT_COLUMNS: usize = 38;

/// `path`, shortened in the middle to fit the totals line.
fn shortened_path(path: &str) -> String {
    shortened_path_to(path, PATH_CHARS, PATH_HEAD, PATH_TAIL)
}

/// `path` folded in the middle to `chars` characters, keeping `head` at the
/// front and `tail` at the end: the middle is what a narrow line can spare,
/// and the two ends are what says which directory this is.
fn shortened_path_to(
    path: &str,
    chars: usize,
    head: usize,
    tail: usize,
) -> String {
    let count = path.chars().count();
    if count <= chars {
        return path.to_string();
    }
    let front: String = path.chars().take(head).collect();
    let back: String = path.chars().skip(count.saturating_sub(tail)).collect();
    format!("{front}…{back}")
}

/// How many columns a glyph takes on a line: wide glyphs (CJK, fullwidth
/// forms, the emoji planes) take two, everything else one.
const fn glyph_columns(ch: char) -> usize {
    match ch as u32 {
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE6F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

/// `path` measured the way a line sees it: glyphs, not characters.
fn path_columns(path: &str) -> usize {
    path.chars().map(glyph_columns).sum()
}

/// `path` folded to `columns` display columns, keeping half of the room at
/// each end: the ellipsis sits in the middle of the line, so the eye reads
/// both ends instead of only the tail.
fn shortened_path_columns(path: &str, columns: usize) -> String {
    if path_columns(path) <= columns {
        return path.to_string();
    }
    let budget = columns.saturating_sub(1);
    let head_budget = budget / 2;
    let tail_budget = budget - head_budget;
    let mut front = String::new();
    let mut used = 0;
    for ch in path.chars() {
        let wide = glyph_columns(ch);
        if used + wide > head_budget {
            break;
        }
        front.push(ch);
        used += wide;
    }
    let mut back_glyphs = Vec::new();
    let mut used_back = 0;
    for ch in path.chars().rev() {
        let wide = glyph_columns(ch);
        if used_back + wide > tail_budget {
            break;
        }
        back_glyphs.push(ch);
        used_back += wide;
    }
    back_glyphs.reverse();
    let back: String = back_glyphs.into_iter().collect();
    format!("{front}…{back}")
}

/// The key to the colours: whatever the current view actually shows — the
/// file types present or the age buckets. Wraps onto a second line rather
/// than losing its trailing entries when the row runs out of room.
fn legend(app: &Disktree, theme: &Theme, cx: &Context<'_, Disktree>) -> Div {
    let focus = app.legend_focus;
    let focus_active = app.color_mode == ColorMode::Type && focus.is_some();
    let ground = palette::color_fill(theme, ColorKey::Other, 0);
    let hatch = cx.omarchy().bright.opacity(0.5);
    let mut items = vec![
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(space::XS)
            .flex_shrink_0()
            .child(widgets::hatch_swatch(hatch, ground))
            .child(
                div()
                    .text_size(LEGEND_TEXT)
                    .text_color(if focus_active {
                        theme.secondary.opacity(0.55)
                    } else {
                        theme.secondary
                    })
                    .child("可回收"),
            )
            .into_any_element(),
    ];
    for entry in &app.legend {
        let key = entry.color;
        let selected = focus == Some(key);
        let swatch_tone = if focus_active {
            if selected { Tone::Vivid } else { Tone::Deep }
        } else {
            Tone::Normal
        };
        let swatch_color = palette::color_accent_toned(theme, key, swatch_tone);
        let label_color = if selected {
            theme.bright
        } else if focus_active {
            theme.secondary.opacity(0.55)
        } else {
            theme.secondary
        };
        let tint =
            palette::color_accent_toned(theme, key, Tone::Normal).opacity(0.20);
        let slot = key.slot();
        let clickable = app.color_mode == ColorMode::Type;
        let item = div()
            .id(ElementId::Name(format!("legend-{slot}").into()))
            .debug_selector(move || format!("legend-{slot}"))
            .flex()
            .flex_row()
            .items_center()
            .gap(space::XS)
            .flex_shrink_0()
            .px(space::XS)
            .py(px(2.))
            .rounded(px(5.))
            .when(selected, |this| this.bg(tint))
            .when(clickable, |this| {
                this.cursor_pointer()
                    .hover(|style| style.bg(theme.hover_fill()))
            })
            .child(widgets::swatch(swatch_color))
            .child(
                div()
                    .text_size(LEGEND_TEXT)
                    .text_color(label_color)
                    .child(entry.label.clone()),
            );
        items.push(if clickable {
            with_tooltip(
                item
                    // Keep the press from reaching the explore frame, which
                    // would clear the focus before this entry toggles it.
                    .on_any_mouse_down(cx.listener(
                        |_, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                        },
                    ))
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.toggle_legend_focus(key, cx);
                            window.focus(&this.focus, cx);
                        },
                    )),
                "点击只看这一类 · 再点一次或点空白处恢复",
            )
            .into_any_element()
        } else {
            item.into_any_element()
        });
    }
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap(space::SM)
        .flex_1()
        .min_w_0()
        .children(items)
}

// ── side panel ──────────────────────────────────────────────────────────

/// Selection, worth a look, marked, and the disk: everything a decision
/// needs, next to the mosaic rather than under it.
/// One device pixel of rule.
///
/// A rule written as `px(1.)` is 1.25 device pixels at the 125% scale most
/// Windows laptops run, so it antialiases: the same line reads light on one
/// row and heavy on the next. 0.8 resolves to exactly one device pixel there
/// and rounds to one at 100%, which is what makes the panel's rules even.
const fn hairline() -> Pixels {
    px(0.8)
}

fn side_panel(
    app: &Disktree,
    theme: &Theme,
    compact: bool,
    cx: &Context<'_, Disktree>,
) -> Div {
    let rule = || div().h(hairline()).bg(theme.divider());
    // A hairline to look at, a wider strip to grab; double-click resets.
    let handle = div()
        .id("panel-handle")
        .debug_selector(|| "panel-handle".into())
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(-3.))
        .w(px(6.))
        .cursor_col_resize()
        .hover(|style| style.bg(theme.accent.opacity(0.35)))
        .on_drag(PanelDrag, |_, _, _, cx| cx.new(|_| NoGhost))
        .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
            if event.click_count() >= 2 {
                this.reset_panel_width();
                cx.notify();
            }
        }));
    div()
        .relative()
        .flex()
        .flex_col()
        .gap(if compact { space::MD } else { space::LG })
        .w(Rems(app.panel_rems))
        .flex_shrink_0()
        .min_h_0()
        .px(space::LG)
        .py(if compact { space::MD } else { space::LG })
        .border_l(hairline())
        .border_color(theme.divider())
        .bg(theme.surface)
        .child(handle)
        .child(selection_section(app, theme, compact, cx))
        .child(rule())
        // The lists scroll; the selection above and the disk below stay put,
        // so the two numbers that matter never leave the screen. The bar on
        // their right is always drawn, so it is obvious the list goes on.
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .id("panel-lists")
                        .flex()
                        .flex_col()
                        .gap(space::LG)
                        .flex_1()
                        .min_h_0()
                        .pr(px(12.))
                        .overflow_y_scroll()
                        .track_scroll(&app.panel_scroll)
                        .child(worth_section(app, theme, cx))
                        .child(rule())
                        .child(marked_section(app, theme, cx)),
                )
                .child(scrollbar(&app.panel_scroll, theme, "panel-scrollbar")),
        )
        .children(notice_line(app, theme, cx))
        .children(privacy_line(app, theme, cx))
        .children(administrator_line(app, theme, cx))
        .child(disk_section(app, theme, cx))
}

/// What the keys act on: its name and place, its size set large with its
/// share of the scan, when it was last written, what git says, and the two
/// things to do with it.
fn selection_section(
    app: &Disktree,
    theme: &Theme,
    compact: bool,
    cx: &Context<'_, Disktree>,
) -> Div {
    let section = div()
        .flex()
        .flex_col()
        .gap(if compact { space::SM } else { space::MD })
        .child(widgets::eyebrow("选中项", cx));
    let target = app.action_target().unwrap_or_else(|| app.crumbs.clone());
    let Some(node) = app.node_at(&target) else {
        return section.child(
            div()
                .text_color(theme.secondary)
                .child("指向一个色块，或用方向键选中"),
        );
    };
    let path = app.path_at(&target);
    let root_value = app.tree().map_or(0, |tree| tree.bytes);
    let marked = path.as_deref().is_some_and(|path| app.marks.contains(path));
    let covered_by = marks_ancestor(app, path.as_deref());
    let is_current_root = target == app.crumbs;
    let highlight = palette::highlight(theme);
    let identity_color = app.tile_colors.get(&target).map_or_else(
        || palette::category_accent(theme, node.category),
        |&key| palette::color_accent(theme, key),
    );
    let type_label =
        app.tile_types.get(&target).cloned().unwrap_or_else(|| {
            if node.is_dir() {
                "文件夹".to_string()
            } else {
                crate::file_kinds::describe(&node.name)
            }
        });

    let identity = div()
        .flex()
        .flex_col()
        .gap(space::XS)
        .min_w_0()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(space::SM)
                .min_w_0()
                .child(
                    div()
                        .flex_shrink_0()
                        .w(space::XS)
                        .h(text::HEADING)
                        .bg(identity_color),
                )
                .child(
                    div()
                        .text_size(if compact {
                            text::TITLE
                        } else {
                            text::HEADING
                        })
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.bright)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(node.name.to_string()),
                ),
        )
        .child(
            div()
                .text_size(text::CAPTION)
                .text_color(theme.secondary)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(path.as_deref().map_or_else(String::new, |path| {
                    crate::marks::display_path(path, app.home.as_deref())
                })),
        );

    let (number, unit) = match app.options.metric {
        Metric::Bytes => widgets::split_size(&human_bytes(node.bytes)),
        Metric::Files => (widgets::human_count(node.files), "个文件".into()),
    };
    let share = node.bytes as f32 / root_value.max(1) as f32;
    let measure = div()
        .flex()
        .flex_col()
        .gap(space::SM)
        .child(widgets::measure(
            number,
            if compact { text::FIGURE } else { text::DISPLAY },
            unit,
            if compact { text::BODY } else { text::TITLE },
            cx,
        ))
        .child(widgets::bar(share, highlight, cx));

    let fourth = if node.is_dir()
        && let Some(path) = &path
        && crate::git::is_checkout(path)
    {
        let value = match app.git.get(path) {
            Some(Some(state)) => state.summary(),
            Some(None) => "无法读取".to_string(),
            None => "查询中\u{2026}".to_string(),
        };
        let clean =
            matches!(app.git.get(path), Some(Some(state)) if state.is_clean());
        widgets::figure(
            "Git",
            value,
            if clean { theme.success } else { theme.bright },
            cx,
        )
    } else {
        let kind = {
            let base = if node.is_dir() {
                if type_label == "文件夹" {
                    type_label
                } else {
                    format!("文件夹 · {type_label}")
                }
            } else {
                type_label
            };
            if let Some(reason) = node.reclaim {
                format!("{base} \u{00b7} {}", reason.label())
            } else {
                base
            }
        };
        widgets::figure("类别", kind, theme.bright, cx)
    };
    let grid = div()
        .flex()
        .flex_col()
        .gap(space::MD)
        .child(
            div()
                .flex()
                .flex_row()
                .child(div().flex_1().min_w_0().child(widgets::figure(
                    "占扫描",
                    widgets::percent(node.bytes, root_value),
                    theme.bright,
                    cx,
                )))
                .child(div().flex_1().min_w_0().child(widgets::figure(
                    "文件数",
                    widgets::human_count(node.files),
                    theme.bright,
                    cx,
                ))),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .child(div().flex_1().min_w_0().child(widgets::figure(
                    "最后写入",
                    widgets::ago(crate::state::now_seconds(), node.modified),
                    theme.bright,
                    cx,
                )))
                .child(div().flex_1().min_w_0().child(fourth)),
        );

    // Only states that change the decision earn a badge.
    let mut chips = Vec::new();
    if marked {
        chips.push(widgets::chip("已标记", theme.danger, cx));
    }
    if let Some(ancestor) = &covered_by {
        chips.push(widgets::chip(
            format!("随 {ancestor} 一起"),
            theme.danger,
            cx,
        ));
    }
    if node.read_error {
        chips.push(widgets::chip("部分不可读", theme.warning, cx));
    }
    let badges = (!chips.is_empty()).then(|| {
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(space::XS)
            .children(chips)
    });

    // Open is secondary: Enter already does it. Marking is the action this
    // tool exists for, so it takes the highlight.
    let mut actions = div().flex().flex_row().gap(space::SM);
    if !is_current_root {
        if node.is_dir() {
            let crumbs = target.clone();
            actions = actions.child(
                button("open", "打开", ButtonVariant::Outline, cx)
                    .tab_stop(false)
                    .flex_1()
                    .justify_center()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.go_to(crumbs.clone(), cx);
                        window.focus(&this.focus, cx);
                    })),
            );
        }
        // Inside a marked directory there is nothing to mark on its own: it
        // goes with that directory, so the button offers to keep it by
        // unmarking the directory instead.
        let ancestor =
            path.as_deref().and_then(|path| app.marked_ancestor(path));
        let crumbs = target;
        let label = match &ancestor {
            Some(ancestor) if !marked => {
                format!("取消标记 {}", short_name(ancestor))
            }
            _ if marked => "取消标记".to_string(),
            _ => "标记为待删除".to_string(),
        };
        let mark = button("mark", label, ButtonVariant::Primary, cx)
            .tab_stop(false)
            .flex_1()
            .justify_center()
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(ancestor) = ancestor.as_deref().filter(|_| !marked)
                {
                    this.unmark(ancestor, cx);
                } else {
                    this.toggle_mark(&crumbs.clone(), cx);
                }
                window.focus(&this.focus, cx);
            }));
        let filled = !marked && covered_by.is_none();
        actions = actions.child(if filled {
            let on = palette::on_highlight(theme);
            mark.bg(highlight)
                .border_color(highlight)
                .text_color(on)
                .font_weight(FontWeight::SEMIBOLD)
                .hover(move |style| {
                    style.bg(highlight.opacity(0.85)).border_color(highlight)
                })
        } else {
            mark
        });
    }

    section
        .child(identity)
        .child(measure)
        .child(grid)
        .children(badges)
        .child(actions)
}

/// The biggest things that could plausibly go, with their total.
fn worth_section(
    app: &Disktree,
    theme: &Theme,
    cx: &Context<'_, Disktree>,
) -> Div {
    let total: u64 = app.insights.iter().map(|candidate| candidate.bytes).sum();
    let largest = app.insights.first().map_or(1, |candidate| candidate.bytes);
    let highlight = palette::highlight(theme);
    let mut section = div().flex().flex_col().gap(space::XS).child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .pb(space::XS)
            .child(widgets::eyebrow("值得一看", cx))
            .when(total > 0, |this| {
                this.child(
                    div()
                        .text_size(text::CAPTION)
                        .text_color(highlight)
                        .child(human_bytes(total)),
                )
            }),
    );
    if app.insights.is_empty() {
        return section.child(
            div()
                .text_size(text::CAPTION)
                .text_color(theme.secondary)
                .child(if app.tree().is_some() {
                    "没有明显可清理的项"
                } else {
                    "等待扫描完成"
                }),
        );
    }
    let selected = app.action_target();
    for (index, candidate) in app.insights.iter().enumerate() {
        let Some(node) = app.node_at(&candidate.crumbs) else {
            continue;
        };
        let (title, detail) = insight_text(app, candidate);
        let accent = palette::category_accent(theme, node.category);
        let active = selected.as_deref() == Some(candidate.crumbs.as_slice());
        let crumbs = candidate.crumbs.clone();
        section = section.child(
            div()
                .id(ElementId::Name(format!("insight-{index}").into()))
                .flex()
                .flex_row()
                .items_center()
                .gap(space::SM)
                .px(space::SM)
                .py(space::XS)
                .when(active, |this| this.bg(theme.hover_fill()))
                .hover(|style| style.bg(theme.hover_fill()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.reveal(crumbs.clone(), cx);
                    window.focus(&this.focus, cx);
                }))
                .child(div().flex_shrink_0().w(px(2.)).h(space::XL).bg(accent))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(text::BODY)
                                .text_color(theme.bright)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(text::CAPTION)
                                .text_color(theme.secondary.opacity(0.8))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(detail),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap(space::XS)
                        .flex_shrink_0()
                        .w(size::ROW_BAR)
                        .child(
                            div()
                                .text_size(text::BODY)
                                .text_color(theme.bright)
                                .child(human_bytes(candidate.bytes)),
                        )
                        .child(widgets::bar(
                            candidate.bytes as f32 / largest.max(1) as f32,
                            accent,
                            cx,
                        )),
                ),
        );
    }
    section
}

/// A finding's title, as the last two parts of its path, and why it is on
/// the list.
fn insight_text(app: &Disktree, candidate: &Candidate) -> (String, String) {
    let tree = app.tree();
    let chain = tree
        .map_or_else(Vec::new, |tree| tree.resolve_chain(&candidate.crumbs));
    let names: Vec<&str> =
        chain.iter().skip(1).map(|node| &*node.name).collect();
    let tail = names[names.len().saturating_sub(2)..].join("/");
    match &candidate.finding {
        Finding::Reclaimable(reason) => (tail, reason.label().to_string()),
        Finding::Worktrees { count, oldest_days } => (
            tail,
            format!("{count} 个 worktree \u{00b7} 最旧 {oldest_days} 天"),
        ),
        Finding::StaleExperiments { count } => (
            format!("{tail} > {STALE_DAYS} 天"),
            format!("{count} 个实验目录未动"),
        ),
    }
}

/// What is queued for removal, each with a way off the list.
fn marked_section(
    app: &Disktree,
    theme: &Theme,
    cx: &Context<'_, Disktree>,
) -> Div {
    let plan = app.plan();
    let count = app.marks.len();
    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(widgets::eyebrow(
            if count == 0 {
                "已标记".to_string()
            } else {
                format!("已标记 · {count}")
            },
            cx,
        ))
        .when(count > 0, |this| {
            this.child(
                div()
                    .text_size(text::CAPTION)
                    .text_color(theme.secondary)
                    .child(human_bytes(plan.bytes())),
            )
        });
    let mut section = div().flex().flex_col().gap(space::XS).child(header);
    if count == 0 {
        return section.child(
            div()
                .text_size(text::CAPTION)
                .text_color(theme.secondary)
                .child("space 标记指向的色块"),
        );
    }
    for (index, item) in app.marks.items().iter().take(MARKED_ROWS).enumerate()
    {
        let category = app
            .crumbs_for_path(&item.path)
            .and_then(|crumbs| app.node_at(&crumbs))
            .map_or(Category::Other, |node| node.category);
        let path = item.path.clone();
        section = section.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(space::SM)
                .text_size(text::CAPTION)
                .child(
                    div()
                        .flex_shrink_0()
                        .size(space::SM)
                        .rounded_full()
                        .bg(palette::category_accent(theme, category)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(theme.foreground)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(crate::marks::display_path(
                            &item.path,
                            app.home.as_deref(),
                        )),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(theme.secondary)
                        .child(human_bytes(item.bytes)),
                )
                .child(
                    div()
                        .id(ElementId::Name(format!("unmark-{index}").into()))
                        .flex_shrink_0()
                        .px(space::XS)
                        .text_color(theme.secondary.opacity(0.7))
                        .hover(|style| style.text_color(theme.danger))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.unmark(&path, cx);
                            window.focus(&this.focus, cx);
                        }))
                        .child("\u{00d7}"),
                ),
        );
    }
    if count > MARKED_ROWS {
        section = section.child(
            div()
                .text_size(text::CAPTION)
                .text_color(theme.secondary)
                .child(format!("另有 {} 项在复查页", count - MARKED_ROWS)),
        );
    }
    if !plan.covered.is_empty() || !plan.blocked.is_empty() {
        section = section.child(
            div()
                .text_size(text::CAPTION)
                .text_color(theme.secondary)
                .child(format!(
                    "{} 项嵌套 \u{00b7} {} 项保留",
                    plan.covered.len(),
                    plan.blocked.len()
                )),
        );
    }
    section
}

/// Marked rows the panel lists before pointing at the review screen.
const MARKED_ROWS: usize = 6;

/// The last thing that happened, or a scan error, above the disk.
fn notice_line(app: &Disktree, theme: &Theme, cx: &App) -> Option<Div> {
    let (message, color) = if let Some(error) = &app.scan_error {
        (error.clone(), theme.danger)
    } else {
        let (message, status) = app.notice.as_ref()?;
        (message.clone(), widgets::alert_color(*status, cx))
    };
    Some(
        div()
            .px(space::SM)
            .py(space::XS)
            .border_1()
            .border_color(color.opacity(0.5))
            .text_color(color)
            .text_size(text::CAPTION)
            .child(message),
    )
}

/// Why folders were unreadable on macOS, and the one place to fix it.
///
/// Only once the scan has hit something it could not read and the process is
/// known to lack Full Disk Access: an unreadable folder has other causes, and
/// the hint must not nag when it would not help. A grant needs a relaunch, and
/// started from a terminal it is the terminal that needs it.
fn privacy_line(
    app: &Disktree,
    theme: &Theme,
    cx: &Context<'_, Disktree>,
) -> Option<Div> {
    if app.progress.errors == 0 || app.full_disk_access != Some(false) {
        return None;
    }
    let color = theme.warning;
    let errors = app.progress.errors;
    Some(
        div()
            .flex()
            .flex_col()
            .gap(space::SM)
            .px(space::SM)
            .py(space::SM)
            .border_1()
            .border_color(color.opacity(0.5))
            .text_size(text::CAPTION)
            .child(div().text_color(color).child(format!(
                "macOS 有 {} 项无法读取。请给 disktree 授予「完全磁盘访问权限」\
                 （若从终端启动，则给终端授权），然后重新打开。",
                widgets::human_count(errors)
            )))
            .child(
                button("privacy", "打开隐私设置", ButtonVariant::Outline, cx)
                    .tab_stop(false)
                    .justify_center()
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.open_url(
                            disktree_core::access::FULL_DISK_ACCESS_SETTINGS,
                        );
                        window.focus(&this.focus, cx);
                    })),
            ),
    )
}

/// The faster, fuller scan an administrator gets on Windows, and the way to
/// it. Only where it would help: on a whole NTFS drive walked without `-l`,
/// which is then read from its file table instead, or once the walk was
/// refused something. Hidden once asked, and while a removal runs, which a
/// restart would cut short.
fn administrator_line(
    app: &Disktree,
    theme: &Theme,
    cx: &Context<'_, Disktree>,
) -> Option<Div> {
    if app.administrator != Some(false) || app.restarting || app.run.is_some() {
        return None;
    }
    let errors = app.progress.errors;
    let message = if errors > 0 {
        // With `-l` the elevated copy walks too: only the reading is gained.
        let faster = if app.options.follow_links {
            ""
        } else {
            "，且全盘扫描速度快数倍"
        };
        format!(
            "Windows 有 {} 项无法读取。以管理员身份运行即可读取{faster}。",
            widgets::human_count(errors)
        )
    } else if app.file_table && !app.options.follow_links {
        "以管理员身份运行，可从文件表读取整个磁盘：比当前遍历快数倍。"
            .to_owned()
    } else {
        return None;
    };
    // Marks live only in this process; the new one starts without them.
    let message = if app.marks.is_empty() {
        message
    } else {
        format!("{message} 重启会丢弃标记。")
    };
    let color = theme.warning;
    Some(
        div()
            .flex()
            .flex_col()
            .gap(space::SM)
            .px(space::SM)
            .py(space::SM)
            .border_1()
            .border_color(color.opacity(0.5))
            .text_size(text::CAPTION)
            .child(div().text_color(color).child(message))
            .child(
                button(
                    "administrator",
                    "以管理员身份重启",
                    ButtonVariant::Outline,
                    cx,
                )
                .tab_stop(false)
                .justify_center()
                .on_click(cx.listener(
                    |this, _, window, cx| {
                        window.focus(&this.focus, cx);
                        this.restart_as_administrator(cx);
                    },
                )),
            ),
    )
}

/// Free space on the volume now, and after the marks go.
fn disk_section(
    app: &Disktree,
    theme: &Theme,
    cx: &Context<'_, Disktree>,
) -> Div {
    let device = app.device.clone().unwrap_or_default();
    // The disk header doubles as the way to another volume: it opens the
    // picker, like `V` does. A plain label would hide that the scan can move.
    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(space::SM)
        .child(widgets::eyebrow("磁盘", cx))
        .child(
            div()
                .text_size(text::CAPTION)
                .text_color(theme.secondary.opacity(0.6))
                .child(device),
        )
        .child(div().flex_1())
        .child(
            button("volumes", "卷", ButtonVariant::Secondary, cx)
                .tab_stop(false)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_volumes(cx);
                    this.apply_focus(window, cx);
                })),
        );
    let mut section = div().flex().flex_col().gap(space::SM).child(header);
    let Some(space_info) = app.space else {
        return section.child(
            div()
                .text_size(text::CAPTION)
                .text_color(theme.secondary)
                .child("此处无法获取可用空间"),
        );
    };
    let plan = app.plan();
    // The meter measures this volume, so it projects only the marks whose
    // bytes come back to it; the rest is said, never added.
    let reclaiming = plan.reclaim();
    let after = space_info.after_removing(reclaiming);
    let highlight = palette::highlight(theme);
    let (number, unit) =
        widgets::split_size(&human_bytes(space_info.available));
    let total = space_info.total.max(1) as f32;
    let used_now = (space_info.used() as f32 / total).clamp(0.0, 1.0);
    let used_after = (after.used() as f32 / total).clamp(0.0, used_now);

    section = section.child(
        div()
            .flex()
            .flex_row()
            .items_end()
            .child(widgets::measure(
                number,
                text::FIGURE,
                format!("{unit} 可用"),
                text::BODY,
                cx,
            ))
            .child(div().flex_1())
            .when(reclaiming > 0, |this| {
                // Lifted like the unit beside the figure, onto its baseline.
                this.child(
                    div()
                        .text_size(text::TITLE)
                        .line_height(text::TITLE)
                        .pb(gpui_kit::Rems(
                            (text::FIGURE.0 - text::TITLE.0) * 0.2,
                        ))
                        .text_color(highlight)
                        .child(format!(
                            "\u{2192} {} 可用",
                            human_bytes(after.available)
                        )),
                )
            }),
    );
    // Used space from the left; the slice the marks give back is the hatched
    // end of it, so the gap it leaves is exactly what comes back.
    section = section.child(
        div()
            .relative()
            .w_full()
            .h(space::SM)
            .bg(theme.foreground.opacity(0.08))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .h_full()
                    .w(relative(used_after))
                    .bg(theme.foreground.opacity(0.28)),
            )
            .child(
                div()
                    .absolute()
                    .left(relative(used_after))
                    .top_0()
                    .h_full()
                    .w(relative(used_now - used_after))
                    .bg(highlight.opacity(0.25))
                    .child(
                        div()
                            .size_full()
                            .bg(pattern_slash(highlight, 1.0, 3.0)),
                    ),
            ),
    );
    if let Some(left_out) = not_counted(&plan) {
        section = section.child(
            div()
                .text_size(text::CAPTION)
                .text_color(theme.secondary)
                .child(format!("此处不计入：{left_out}")),
        );
    }
    section
        .child(
            div()
                .flex()
                .flex_row()
                .text_size(text::CAPTION)
                .text_color(theme.secondary)
                .child(format!("{} 已用", human_bytes(space_info.used())))
                .child(div().flex_1())
                .child(format!("{} 合计", human_bytes(space_info.total))),
        )
        .children(
            (!app.marks.is_empty())
                .then(|| review_button(app, reclaiming, theme, cx)),
        )
}

/// What the volume meter leaves out, and why, when it leaves anything out:
/// bytes marked on another volume come back there, and bytes no volume can
/// be found for are not claimed at all. `None` when every marked byte is
/// this volume's, which is the usual case.
fn not_counted(plan: &Plan) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if plan.foreign() > 0 {
        parts.push(format!("{} 在其他卷上", human_bytes(plan.foreign())));
    }
    if plan.unattributed() > 0 {
        parts.push(format!("{} 无法归位", human_bytes(plan.unattributed())));
    }
    (!parts.is_empty()).then(|| parts.join("，"))
}

/// The way to the review screen, where the saving is: it says what is
/// marked and what it frees, so the number that matters is the thing to
/// press. Outlined in the highlight, so it does not compete with the filled
/// "Mark for removal" above it.
fn review_button(
    app: &Disktree,
    reclaiming: u64,
    theme: &Theme,
    cx: &Context<'_, Disktree>,
) -> impl IntoElement {
    let highlight = palette::highlight(theme);
    let count = app.marks.len();
    div()
        .id("review")
        .flex()
        .flex_row()
        .items_center()
        .gap(space::SM)
        .mt(space::XS)
        .px(space::MD)
        .py(space::SM)
        .border_1()
        .border_color(highlight)
        .bg(highlight.opacity(0.1))
        .hover(move |style| style.bg(highlight.opacity(0.18)))
        .active(move |style| style.bg(highlight.opacity(0.26)))
        .on_click(cx.listener(|this, _, window, cx| {
            this.screen = Screen::Review;
            cx.notify();
            window.focus(&this.focus, cx);
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(text::BODY)
                .text_color(highlight)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(format!(
                    "复查 {count} 项已标记 · 可释放 {}…",
                    human_bytes(reclaiming)
                )),
        )
        .child(gpui_omarchy::keycap("c", cx))
}

/// A scrollbar that stays on screen: a thin track down the right of a
/// scrolling area with a thumb you can see and drag, so it is plain the list
/// goes on below the fold. Render it beside the scroll area, inside the same
/// relative parent.
fn scrollbar(
    handle: &ScrollHandle,
    theme: &Theme,
    id: &'static str,
) -> Scrollbar {
    let thumb = move |color: Hsla| {
        move |style: gpui_kit::base::ScrollbarThumbStyle| {
            style.width(px(6.)).radius(px(3.)).inset(px(2.)).bg(color)
        }
    };
    Scrollbar::new(handle)
        .id(id)
        .axis(ScrollbarAxis::Vertical)
        .mode(ScrollbarMode::Always)
        .styles(|styles| {
            styles
                .track(|track| track.width(px(10.)).bg(theme.divider()))
                .thumb(thumb(theme.secondary.opacity(0.45)))
                .thumb_hover(thumb(theme.secondary.opacity(0.7)))
                .thumb_active(thumb(theme.accent))
        })
}

// ── key bar ─────────────────────────────────────────────────────────────

/// The keys, quietly: outlines and light labels, there when needed. The key
/// to every other key and the scan's own numbers hold the trailing edge.
/// When the row runs out of room the keys wrap onto a second line instead of
/// crowding the numbers.
fn key_bar(app: &Disktree, theme: &Theme, cx: &App) -> Div {
    // Most useful first, so a narrow window wraps the least useful.
    let hints: [(&str, &str); 13] = [
        ("space", "标记"),
        ("enter", "进入"),
        ("ctrl+滚轮", "进出"),
        ("\u{232b}", "上一级"),
        ("c", "复查"),
        ("hjkl", "移动"),
        ("/", "过滤"),
        ("[ ]", "层数"),
        ("t", "排序"),
        ("0", "重置"),
        ("v", "磁盘"),
        ("r", "重扫当前"),
        ("shift+r", "整盘重扫"),
    ];
    let mut lane = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(space::LG)
        .flex_1()
        .min_w_0();
    for (keys, label) in hints {
        lane = lane.child(widgets::hint(keys, label, cx).flex_shrink_0());
    }

    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(space::LG)
        .px(space::LG)
        .py(space::XS)
        .border_t_1()
        .border_color(theme.divider())
        .child(lane);
    if (app.view.scale - 1.0).abs() > 0.01 {
        row = row.child(
            div()
                .flex_shrink_0()
                .text_size(text::CAPTION)
                .text_color(theme.secondary)
                .child(format!("{:.1}\u{00d7}", app.view.scale)),
        );
    }
    let scan = if app.scan.is_some() && !app.silent {
        format!(
            "扫描中 \u{00b7} {} 项 \u{00b7} {}",
            widgets::human_count(app.progress.files),
            human_bytes(app.progress.bytes)
        )
    } else if app.progress.cancelled {
        format!(
            "扫描已取消 \u{00b7} {} 项 \u{00b7} r 重新扫描",
            widgets::human_count(app.progress.files)
        )
    } else {
        let elapsed = app.scan_elapsed.map_or_else(String::new, |time| {
            format!(" \u{00b7} {:.1} 秒", time.as_secs_f32())
        });
        format!(
            "已扫描 {} 项{elapsed}",
            widgets::human_count(app.progress.files)
        )
    };
    row.child(widgets::hint("?", "全部按键", cx).flex_shrink_0())
        .child(
            div()
                .flex_shrink_1()
                .min_w_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .text_size(text::CAPTION)
                .text_color(theme.secondary.opacity(0.7))
                .child(scan),
        )
}

/// What the viewport shows while the first scan is running.
fn scanning_panel(
    app: &Disktree,
    theme: &Theme,
    cx: &Context<'_, Disktree>,
) -> Div {
    let progress = &app.progress;
    let cancelled = app.scan.is_none() && progress.cancelled;
    let mut panel = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .items_center()
        .justify_center()
        .gap(space::LG)
        .bg(theme.inset)
        .when(!cancelled, |panel| {
            panel.child(
                gpui_omarchy::icon(gpui_omarchy::IconName::Loader)
                    .size(icon::LG)
                    .text_color(theme.accent),
            )
        })
        .child(
            div()
                .text_size(text::TITLE)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.bright)
                .child(if cancelled {
                    format!("已停止读取 {}", widgets::display_root(app))
                } else {
                    format!("正在读取 {}", widgets::display_root(app))
                }),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(space::XL)
                .child(widgets::stat(
                    "文件",
                    widgets::human_count(progress.files),
                    cx,
                ))
                .child(widgets::stat("目录", widgets::human_count(progress.dirs), cx))
                .child(widgets::stat("已测大小", human_bytes(progress.bytes), cx))
                .child(widgets::stat_colored(
                    "不可读取",
                    widgets::human_count(progress.errors),
                    if progress.errors > 0 {
                        theme.warning
                    } else {
                        theme.secondary
                    },
                    cx,
                )),
        )
        .when(!cancelled, |panel| {
            panel.child(
                div()
                    .w(size::SCANNING_METER)
                    .child(widgets::meter_row(
                        "",
                        "",
                        progress_estimate(progress.files),
                        theme.accent,
                        cx,
                    )),
            )
        })
        .child(
            div()
                .text_size(text::BODY)
                .text_color(theme.secondary)
                .child(if cancelled {
                    "未完成的扫描不会显示任何内容。"
                } else {
                    "扫描一落地，标记、缩放和可用空间表就都能用了。"
                }),
        )
        // A failed scan has nothing left to cancel either.
        .child(if app.scan.is_none() {
            button("scan-again", "重新扫描", ButtonVariant::Outline, cx)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.start_scan(cx);
                    window.focus(&this.focus, cx);
                }))
        } else {
            button("cancel-scan", "取消", ButtonVariant::Outline, cx)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.cancel_scan(cx);
                    window.focus(&this.focus, cx);
                }))
        });

    if let Some(error) = &app.scan_error {
        panel = panel.child(
            div()
                .max_w(size::HELP)
                .p(space::MD)
                .border_1()
                .border_color(theme.danger)
                .text_color(theme.danger)
                .text_size(text::BODY)
                .child(error.clone()),
        );
    }
    panel
}

fn find_field(app: &Disktree, theme: &Theme) -> Div {
    // What the text matches, said beside it as it is typed, and what Enter
    // and Escape will do with it.
    let (summary, hint) = match app.matches.as_deref() {
        _ if app.finding && app.matches.is_none() => {
            ("搜索中…".to_string(), "")
        }
        None => (String::new(), "输入以过滤"),
        Some(matches) if matches.count == 0 => {
            ("无匹配".to_string(), "esc 清除")
        }
        Some(matches) => (
            format!(
                "{} 项匹配 \u{00b7} {}",
                widgets::human_count(matches.count as u64),
                human_bytes(matches.bytes)
            ),
            if app.filter_applied {
                "esc 清除"
            } else {
                "enter 仅显示这些"
            },
        ),
    };
    let highlight = palette::highlight(theme);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(space::SM)
        .px(space::SM)
        .py(space::XS)
        .min_w_0()
        .border_1()
        .border_color(if app.find_open {
            theme.accent
        } else if app.filter_applied {
            highlight
        } else {
            theme.control_border()
        })
        .bg(theme.normal_fill())
        .text_size(text::BODY)
        .child(
            gpui_omarchy::icon(gpui_omarchy::IconName::Search)
                .size(icon::SM)
                .text_color(if app.filter_applied {
                    highlight
                } else {
                    theme.secondary
                }),
        )
        .child(if app.find.is_empty() {
            div()
                .text_color(theme.secondary.opacity(0.7))
                .child("按名称过滤")
        } else {
            div().text_color(theme.bright).child(app.find.clone())
        })
        .when(!summary.is_empty(), |this| {
            this.child(
                div()
                    .text_size(text::CAPTION)
                    .text_color(if app.filter_applied {
                        highlight
                    } else {
                        theme.secondary
                    })
                    .whitespace_nowrap()
                    .child(summary),
            )
        })
        .child(
            div()
                .text_size(text::CAPTION)
                .text_color(theme.secondary.opacity(0.6))
                .whitespace_nowrap()
                .child(hint),
        )
}

fn short_name(path: &std::path::Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The marked ancestor of a path, if any, so the UI can explain nesting.
fn marks_ancestor(
    app: &Disktree,
    path: Option<&std::path::Path>,
) -> Option<String> {
    let path = path?;
    app.marks
        .items()
        .iter()
        .filter(|item| item.path != path && path.starts_with(&item.path))
        .map(|item| short_name(&item.path))
        .next()
}

/// A scan has no total to measure against, so the meter shows the work done
/// rather than pretending to know how far along it is.
fn progress_estimate(files: u64) -> f32 {
    if files == 0 {
        0.06
    } else {
        // Asymptotic: the bar keeps moving while the walk continues.
        let scaled = files as f32 / (files as f32 + 20_000.0);
        (0.1 + scaled * 0.85).min(0.99)
    }
}

// ── review ──────────────────────────────────────────────────────────────

fn review(
    app: &Disktree,
    window: &mut Window,
    cx: &mut Context<'_, Disktree>,
) -> Div {
    let theme = cx.omarchy().clone();
    let plan = app.plan();
    let items: Vec<Target> = app.marks.items().to_vec();
    let covered: Vec<Target> = plan.covered.clone();
    let blocked = plan.blocked.clone();

    let mut list = div()
        .id("marked-list")
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .overflow_y_scroll()
        .border_1()
        .border_color(theme.border)
        .bg(theme.inset);

    if items.is_empty() {
        list = list.child(
            div()
                .p(space::XXL)
                .text_color(theme.secondary)
                .child("没有标记任何项。返回去标记要删除的内容。"),
        );
    }

    for (index, item) in items.iter().take(LIST_LIMIT).enumerate() {
        let is_covered =
            covered.iter().any(|covered| covered.path == item.path);
        let blocked_reason = blocked
            .iter()
            .find(|blocked| blocked.path == item.path)
            .map(|blocked| blocked.reason.clone());
        list = list.child(mark_row(
            index,
            item,
            is_covered,
            blocked_reason,
            app,
            &theme,
            cx,
        ));
    }
    if items.len() > LIST_LIMIT {
        list = list.child(
            div()
                .px(space::MD)
                .py(space::SM)
                .text_size(text::CAPTION)
                .text_color(theme.secondary)
                .child(format!(
                    "另有 {} 项已标记，也会一并删除。请到树图里取消标记。",
                    items.len() - LIST_LIMIT
                )),
        );
    }

    let summary = review_summary(app, &plan, &theme, window, cx);
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(screen_header(
            "复查",
            &format!(
                "{} 项已标记 \u{00b7} 可释放 {}",
                app.marks.len(),
                human_bytes(plan.bytes())
            ),
            &theme,
            cx,
        ))
        .child(
            div()
                .flex()
                .flex_row()
                .gap(space::LG)
                .p(space::LG)
                .flex_1()
                .min_h_0()
                .child(list)
                .child(summary),
        )
        .child(review_footer(app, &theme, cx))
}

/// One marked path. Lanes are fixed, so names, bars and sizes line up down
/// the list and sizes can be compared by eye.
fn mark_row(
    index: usize,
    item: &Target,
    covered: bool,
    blocked: Option<String>,
    app: &Disktree,
    theme: &Theme,
    cx: &Context<'_, Disktree>,
) -> Div {
    let root_value = app.tree().map_or(0, |tree| tree.bytes);
    let path_text = crate::marks::display_path(&item.path, app.home.as_deref());
    let color = if blocked.is_some() || covered {
        theme.secondary
    } else {
        theme.foreground
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(space::MD)
        .px(space::MD)
        .py(space::SM)
        .border_b_1()
        .border_color(theme.divider())
        .child(
            gpui_omarchy::icon(if item.is_dir {
                gpui_omarchy::IconName::FolderOpen
            } else {
                gpui_omarchy::IconName::File
            })
            .size(icon::SM)
            .flex_shrink_0()
            .text_color(theme.secondary),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(space::XXS)
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .min_w_0()
                        .text_color(color)
                        .child(short_name(&item.path)),
                )
                .child(
                    div()
                        .text_size(text::CAPTION)
                        .text_color(theme.secondary)
                        .child(path_text),
                ),
        )
        .children(
            covered.then(|| {
                widgets::chip("位于已标记目录内", theme.secondary, cx)
            }),
        )
        .children(
            blocked.map(|reason| widgets::chip(reason, theme.warning, cx)),
        )
        .child(div().w(size::SHARE_LANE).flex_shrink_0().child(
            widgets::glyph_bar(
                item.bytes,
                root_value.max(1),
                8,
                theme.secondary,
                cx,
            ),
        ))
        .child(
            // Comparable numbers right-align.
            div()
                .w(size::SIZE_LANE)
                .flex_shrink_0()
                .flex()
                .justify_end()
                .text_color(theme.bright)
                .child(human_bytes(item.bytes)),
        )
        .child(
            button(
                ElementId::Name(SharedString::from(format!("unmark-{index}"))),
                "取消标记",
                ButtonVariant::Outline,
                cx,
            )
            .on_click(cx.listener({
                let path = item.path.clone();
                move |this, _, _, cx| this.unmark(&path.clone(), cx)
            })),
        )
}

fn review_summary(
    app: &Disktree,
    plan: &disktree_core::removal::Plan,
    theme: &Theme,
    window: &mut Window,
    cx: &mut Context<'_, Disktree>,
) -> Div {
    // What comes back to the volume on screen, which is all its meter can
    // project; the totals below say what the removal does in full.
    let reclaiming = plan.reclaim();
    // The part of the saving that lands elsewhere, said rather than added to
    // this volume's projection, so the two numbers cannot be confused.
    let left_out = not_counted(plan)
        .map(|left_out| widgets::row("此处不计入", left_out, cx));
    let trash = app.trash_backend.is_available();

    // One silhouette for one either-or choice, reversible option first.
    let entity = cx.entity().downgrade();
    let mode = button_group(
        "removal-mode",
        vec![
            ChoiceItem::new("trash", "移到回收站").disabled(!trash),
            ChoiceItem::new("permanent", "永久删除"),
        ],
        Some(usize::from(app.removal_mode == RemovalMode::Permanent)),
        move |index, _, cx| {
            let _ = entity.update(cx, |this, cx| {
                this.removal_mode = if index == 0 {
                    RemovalMode::Trash
                } else {
                    RemovalMode::Permanent
                };
                cx.notify();
            });
        },
        window,
        cx,
    );

    let explanation = match app.removal_mode {
        RemovalMode::Trash => format!(
            "回收站清空前可恢复。所用方式：{}。",
            app.trash_backend.label()
        ),
        RemovalMode::Permanent => {
            "立即删除，等同 rm -rf。不可恢复。".to_string()
        }
    };

    let mut panel = div()
        .flex()
        .flex_col()
        .gap(space::XL)
        .w(size::REVIEW_SUMMARY)
        .flex_shrink_0()
        .p(space::LG)
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(space::SM)
                .child(widgets::section("执行内容", cx))
                .child(mode)
                .child(
                    div()
                        .text_size(text::CAPTION)
                        .text_color(theme.secondary)
                        .child(explanation),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(space::SM)
                .child(widgets::section("合计明细", cx))
                .child(widgets::row(
                    "已标记",
                    format!("{}", app.marks.len()),
                    cx,
                ))
                .child(widgets::row(
                    "实际处理",
                    format!("{}", plan.targets.len()),
                    cx,
                ))
                .child(widgets::row(
                    "嵌套项，随父项处理",
                    format!("{}", plan.covered.len()),
                    cx,
                ))
                .child(widgets::row(
                    "保留项",
                    format!("{}", plan.blocked.len()),
                    cx,
                ))
                .child(widgets::row("释放空间", human_bytes(plan.bytes()), cx))
                .children(left_out),
        );

    if let Some(volume) = app.space {
        panel = panel.child(
            div()
                .flex()
                .flex_col()
                .gap(space::SM)
                .child(widgets::section("卷", cx))
                .child(widgets::space_meter(volume, reclaiming, cx)),
        );
    }

    if !plan.blocked.is_empty() {
        let mut blocked = div().flex().flex_col().gap(space::XS);
        for item in plan.blocked.iter().take(6) {
            blocked = blocked.child(
                div()
                    .text_size(text::CAPTION)
                    .text_color(theme.warning)
                    .child(format!(
                        "{}: {}",
                        short_name(&item.path),
                        item.reason
                    )),
            );
        }
        panel = panel.child(
            div()
                .flex()
                .flex_col()
                .gap(space::XS)
                .child(widgets::section("保留项", cx))
                .child(blocked),
        );
    }

    panel
        .child(div().flex_1())
        .children(notice_line(app, theme, cx))
        .child(export_controls(plan, cx))
        .child(commit_controls(app, plan, cx))
}

/// The list handed on instead of acted on: saved as paths, or copied as a
/// prompt for a coding agent to do the cleanup with care.
fn export_controls(
    plan: &disktree_core::removal::Plan,
    cx: &Context<'_, Disktree>,
) -> Div {
    div()
        .flex()
        .flex_row()
        .justify_end()
        .gap(space::SM)
        .child(
            button(
                "save-list",
                "保存清单\u{2026}",
                ButtonVariant::Secondary,
                cx,
            )
            .disabled(plan.is_empty())
            .on_click(cx.listener(|this, _, _, cx| {
                this.save_delete_list(cx);
            })),
        )
        .child(
            button("copy-prompt", "复制为提示词", ButtonVariant::Secondary, cx)
                .disabled(plan.is_empty())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.copy_agent_prompt(cx);
                })),
        )
}

/// The screen's one commitment. Moving to the trash is the default commit,
/// so it is the primary action; a permanent deletion is destructive, so it is
/// the danger action and asks first, which its ellipsis promises.
fn commit_controls(
    app: &Disktree,
    plan: &disktree_core::removal::Plan,
    cx: &Context<'_, Disktree>,
) -> Div {
    let count = plan.targets.len();
    let (label, variant) = match app.removal_mode {
        RemovalMode::Trash => {
            (format!("将 {count} 项移到回收站"), ButtonVariant::Primary)
        }
        RemovalMode::Permanent => (
            format!("永久删除 {count} 项\u{2026}"),
            ButtonVariant::Danger,
        ),
    };
    let unavailable = plan.is_empty()
        || (app.removal_mode == RemovalMode::Trash
            && !app.trash_backend.is_available());

    div()
        .flex()
        .flex_row()
        .justify_end()
        .gap(space::SM)
        .child(
            button("back", "返回", ButtonVariant::Secondary, cx).on_click(
                cx.listener(|this, _, window, cx| {
                    this.screen = Screen::Explore;
                    cx.notify();
                    window.focus(&this.focus, cx);
                }),
            ),
        )
        .child(
            button("commit", label, variant, cx)
                .disabled(unavailable)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.commit(cx);
                    this.apply_focus(window, cx);
                })),
        )
}

fn review_footer(app: &Disktree, theme: &Theme, cx: &App) -> Div {
    let commit = match app.removal_mode {
        RemovalMode::Trash => "移到回收站",
        RemovalMode::Permanent => "删除\u{2026}",
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(space::LG)
        .px(space::LG)
        .py(space::SM)
        .border_t_1()
        .border_color(theme.divider())
        .child(widgets::hint("enter", commit, cx))
        .child(widgets::hint("m", "回收站", cx))
        .child(widgets::hint("p", "永久删除", cx))
        .child(widgets::hint("!", "全部取消标记", cx))
        .child(widgets::hint("s", "保存清单", cx))
        .child(widgets::hint("a", "复制为提示词", cx))
        .child(widgets::hint("esc", "返回", cx))
        .child(div().flex_1())
        .child(
            div()
                .text_size(text::CAPTION)
                .text_color(theme.secondary)
                .child(format!(
                    "{} 可用",
                    app.space.map_or_else(
                        || "?".into(),
                        |space| human_bytes(space.available)
                    )
                )),
        )
}

// ── running ─────────────────────────────────────────────────────────────

fn running(app: &Disktree, cx: &gpui_kit::Context<'_, Disktree>) -> Div {
    let theme = cx.omarchy().clone();
    let summary = app.run_summary.clone();
    let done = summary.removed + summary.failed as u64;
    let progress = if summary.total == 0 {
        0.0
    } else {
        done as f32 / summary.total as f32
    };

    let mut log = div()
        .id("run-log")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .border_1()
        .border_color(theme.border)
        .bg(theme.inset);
    for (path, outcome) in app.run_log.iter().rev().take(200) {
        let ok = outcome.is_ok();
        log = log.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(space::SM)
                .px(space::MD)
                .py(space::XS)
                .text_size(text::CAPTION)
                .child(
                    gpui_omarchy::icon(if ok {
                        gpui_omarchy::IconName::Check
                    } else {
                        gpui_omarchy::IconName::X
                    })
                    .size(icon::SM)
                    .text_color(if ok {
                        theme.success
                    } else {
                        theme.danger
                    }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(if ok {
                            theme.foreground
                        } else {
                            theme.danger
                        })
                        .child(short_name(path)),
                )
                .children(outcome.as_ref().err().map(|error| {
                    div()
                        .text_size(text::CAPTION)
                        .text_color(theme.warning)
                        .child(error.clone())
                })),
        );
    }

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(screen_header(
            "删除中",
            &format!("{} / {} 已完成", done, summary.total),
            &theme,
            cx,
        ))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(space::MD)
                .p(space::LG)
                .flex_1()
                .min_h_0()
                .child(widgets::meter_row(
                    "进度",
                    format!(
                        "已删除 {} 项 \u{00b7} 可释放 {}",
                        summary.removed,
                        human_bytes(summary.bytes)
                    ),
                    progress,
                    if app.removal_mode == RemovalMode::Permanent {
                        theme.danger
                    } else {
                        theme.accent
                    },
                    cx,
                ))
                .children(
                    app.space.map(|space| widgets::space_meter(space, 0, cx)),
                )
                .child(log),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(space::LG)
                .px(space::LG)
                .py(space::SM)
                .border_t_1()
                .border_color(theme.divider())
                .child(widgets::hint("esc", "处理完当前项后停止", cx)),
        )
}

// ── done ────────────────────────────────────────────────────────────────

fn done(app: &Disktree, cx: &gpui_kit::Context<'_, Disktree>) -> Div {
    let theme = cx.omarchy().clone();
    let summary = app.run_summary.clone();
    let measured = match (app.space_baseline, app.space) {
        (Some(before), Some(after)) => Some(
            after
                .available
                .cast_signed()
                .saturating_sub(before.available.cast_signed()),
        ),
        _ => None,
    };

    let mut failures = div().flex().flex_col().gap(space::XXS);
    for (path, outcome) in app
        .run_log
        .iter()
        .filter(|(_, outcome)| outcome.is_err())
        .take(40)
    {
        failures = failures.child(
            div()
                .flex()
                .flex_row()
                .gap(space::SM)
                .text_size(text::CAPTION)
                .child(div().text_color(theme.danger).child(short_name(path)))
                .child(div().text_color(theme.secondary).child(
                    outcome.as_ref().err().cloned().unwrap_or_default(),
                )),
        );
    }

    let mut body = div()
        .flex()
        .flex_col()
        .gap(space::MD)
        .p(space::LG)
        .flex_1()
        .min_h_0()
        .child(
            div()
                .flex()
                .flex_row()
                .gap(space::XXL)
                .child(widgets::stat_colored(
                    "已删除",
                    format!("{} 项", summary.removed),
                    theme.success,
                    cx,
                ))
                .child(widgets::stat(
                    "已释放字节",
                    human_bytes(summary.bytes),
                    cx,
                ))
                .child(widgets::stat_colored(
                    "失败",
                    format!("{}", summary.failed),
                    if summary.failed > 0 {
                        theme.danger
                    } else {
                        theme.secondary
                    },
                    cx,
                ))
                .children(measured.map(|delta| {
                    widgets::stat_colored(
                        "卷可用变化",
                        if delta >= 0 {
                            format!("+{}", human_bytes(delta.unsigned_abs()))
                        } else {
                            format!("-{}", human_bytes(delta.unsigned_abs()))
                        },
                        if delta >= 0 {
                            theme.success
                        } else {
                            theme.warning
                        },
                        cx,
                    )
                })),
        )
        .child(
            div()
                .text_size(text::CAPTION)
                .text_color(theme.secondary)
                .child("正在重新扫描树图，让屏幕上的数字与磁盘重新对得上。"),
        );

    if let Some(space) = app.space {
        body = body.child(widgets::space_meter(space, 0, cx));
    }
    if app.scan.is_some() {
        body = body.child(widgets::meter_row(
            "重新扫描中",
            format!("{} 个文件", widgets::human_count(app.progress.files)),
            progress_estimate(app.progress.files),
            theme.accent,
            cx,
        ));
    }
    if summary.failed > 0 {
        body = body
            .child(separator(cx))
            .child(widgets::section("无法删除的内容", cx))
            .child(failures);
    }

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(screen_header("完成", "删除已完成", &theme, cx))
        .child(body)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(space::LG)
                .px(space::LG)
                .py(space::SM)
                .border_t_1()
                .border_color(theme.divider())
                .child(
                    // An acknowledgement: the result is already on screen.
                    button("continue", "完成", ButtonVariant::Primary, cx)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.screen = Screen::Explore;
                            cx.notify();
                            window.focus(&this.focus, cx);
                        })),
                )
                .child(widgets::hint("enter", "继续", cx)),
        )
}

// ── shared ──────────────────────────────────────────────────────────────

fn screen_header(
    title: &str,
    subtitle: &str,
    theme: &Theme,
    cx: &gpui_kit::App,
) -> Div {
    let _ = cx;
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(space::MD)
        .px(space::LG)
        .py(space::MD)
        .border_b_1()
        .border_color(theme.divider())
        .child(
            div()
                .text_size(text::TITLE)
                .font_weight(FontWeight::BOLD)
                .text_color(theme.bright)
                .child(title.to_string()),
        )
        .child(
            div()
                .text_size(text::CAPTION)
                .text_color(theme.secondary)
                .child(subtitle.to_string()),
        )
}

/// A tooltip that follows the cursor above everything else in the window.
///
/// It is a layer of the root view rather than a child of the treemap, so it is
/// never clipped at the edge of the mosaic, and it tracks the pointer the
/// hover logic already maintains, so it cannot lag behind the tile it
/// describes.
pub fn cursor_tooltip(
    app: &Disktree,
    window: &Window,
    cx: &gpui_kit::App,
) -> Option<Div> {
    // Placement is in pixels because the pointer is; the card's own size and
    // gaps come from the rem scale so they follow interface zoom.
    // Sized for the tallest card (counts plus four time rows), so flipping
    // above the pointer never leaves it hanging off the window.
    const HEIGHT_REMS: f32 = 12.0;
    let rem = window.rem_size().as_f32();
    let width = size::TOOLTIP.0 * rem;
    let height = HEIGHT_REMS * rem;
    let gap = space::MD.0 * rem;
    let edge = space::XS.0 * rem;

    // A dialog is in front of the mosaic: the card describes a tile the user
    // can no longer reach, and it would cover the dialog it floats above.
    if app.recent_open || app.volumes_open || app.confirm_open || app.show_help
    {
        return None;
    }

    let pointer = app.pointer?;
    let content = hover_tooltip(app, cx)?;
    let origin = app.treemap_origin.get();
    let window_size = window.bounds().size;

    // Flip to the other side of the pointer rather than overflow the window.
    let anchor_x = origin.x.as_f32() + pointer.x.as_f32();
    let anchor_y = origin.y.as_f32() + pointer.y.as_f32();
    let x = if anchor_x + gap + width > window_size.width.as_f32() {
        (anchor_x - gap - width).max(edge)
    } else {
        anchor_x + gap
    };
    let y = if anchor_y + gap + height > window_size.height.as_f32() {
        (anchor_y - gap - height).max(edge)
    } else {
        anchor_y + gap
    };

    Some(
        card_surface(cx)
            .absolute()
            .left(px(x))
            .top(px(y))
            .child(content),
    )
}

/// The same surface treatment as Omarchy's tooltip, square and bordered,
/// so an anchored surface of this app does not drift from the system's.
/// Translucent so the mosaic stays visible underneath it.
fn card_surface(cx: &gpui_kit::App) -> Div {
    let theme = cx.omarchy();
    div()
        .w(size::TOOLTIP)
        .flex()
        .flex_col()
        .gap(space::XS)
        .px(space::SM)
        .py(space::SM)
        .border_1()
        .border_color(theme.control_border())
        .bg(theme.background.opacity(0.93))
        .text_color(theme.foreground)
        .font_family(theme.font.clone())
        .text_size(text::CAPTION)
}

/// The card under `<` or `>` while it is hovered: what hovering a tile
/// shows, for the directory the button goes to, so where it leads is known
/// before going. Drawn by the app rather than as a tooltip, which GPUI puts
/// at the pointer, over the button itself.
fn history_card(app: &Disktree, back: bool, cx: &gpui_kit::App) -> Div {
    let (label, keys) = if back {
        ("返回", "alt \u{2190} \u{00b7} 鼠标侧键")
    } else {
        ("前进", "alt \u{2192} \u{00b7} 鼠标侧键")
    };
    let card = app
        .history_target(back)
        .and_then(|(_, crumbs)| node_card(app, &crumbs, keys, cx));
    card_surface(cx)
        .debug_selector(|| "history-tip".into())
        .map(|surface| match card {
            Some(card) => surface.child(card),
            // Nowhere to go: the button is disabled; say what it is for.
            None => surface.child(format!("{label} \u{00b7} {keys}")),
        })
}

/// The tooltip content for the hovered tile: everything the tile cannot show.
pub fn hover_tooltip(app: &Disktree, cx: &gpui_kit::App) -> Option<Div> {
    let crumbs = app.hovered.as_deref()?;
    // The merged tail is drawn in the parent's rectangle but stands for its
    // own children: a card about the parent would describe the directory the
    // reader is already looking at, and say nothing about what a double click
    // there opens.
    if let Some((count, first)) = &app.hovered_merged {
        let keys = format!(
            "合并块 \u{00b7} 共 {count} 项 \u{00b7} enter 打开列表第一项"
        );
        return node_card(app, first, &keys, cx);
    }
    let is_dir = app.node_at(crumbs)?.is_dir();
    let keys = if is_dir {
        "space 标记 \u{00b7} enter 进入"
    } else {
        "space 标记"
    };
    node_card(app, crumbs, keys, cx)
}

/// What is known about the node at `crumbs`, as a card: name, path, size and
/// share, counts, file times, and badges, with `keys` for what can be done
/// from there. A file has no directory counts, so that row is omitted for it.
fn node_card(
    app: &Disktree,
    crumbs: &[usize],
    keys: &str,
    cx: &gpui_kit::App,
) -> Option<Div> {
    let theme = cx.omarchy();
    let node = app.node_at(crumbs)?;
    let path = app.path_at(crumbs);
    let parent = crumbs[..crumbs.len().saturating_sub(1)].to_vec();
    let parent_value = app.node_at(&parent).map_or(0, |node| node.bytes);
    let marked = path.as_deref().is_some_and(|path| app.marks.contains(path));
    let hidden = node.name.starts_with('.');
    let covered = marks_ancestor(app, path.as_deref());
    let times = path
        .as_deref()
        .map_or_else(FileTimes::default, |path| app.file_times(path));
    let modified = times
        .modified
        .or_else(|| (node.modified > 0).then_some(node.modified));
    let counts = node.is_dir().then(|| {
        let subdirs = node.dirs.saturating_sub(1);
        let subdir_text = if subdirs == 0 {
            "无子目录".to_string()
        } else {
            format!("{} 个子目录", widgets::human_count(u64::from(subdirs)))
        };
        div()
            .text_size(text::CAPTION)
            .text_color(theme.secondary)
            .child(format!(
                "{} 个文件 \u{00b7} {} \u{00b7} {} 直属",
                widgets::human_count(node.files),
                subdir_text,
                human_bytes(node.own_bytes())
            ))
    });
    let time_row = |label: &str, value: String| {
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(space::MD)
            .child(
                div()
                    .text_size(text::CAPTION)
                    .text_color(theme.secondary)
                    .child(label.to_string()),
            )
            .child(
                div()
                    .text_size(text::CAPTION)
                    .text_color(theme.foreground)
                    .child(value),
            )
    };

    let mut tip = div()
        .flex()
        .flex_col()
        .gap(space::XS)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(space::XS)
                .child(
                    gpui_omarchy::icon(if node.is_dir() {
                        gpui_omarchy::IconName::FolderOpen
                    } else {
                        gpui_omarchy::IconName::File
                    })
                    .size(icon::SM)
                    .text_color(theme.secondary),
                )
                .child(
                    div()
                        .min_w_0()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.bright)
                        .child(node.name.to_string()),
                ),
        )
        .child(
            div()
                .text_size(text::CAPTION)
                .text_color(theme.secondary)
                .child(path.as_deref().map_or_else(String::new, |path| {
                    crate::marks::display_path(path, app.home.as_deref())
                })),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(space::SM)
                .child(
                    div()
                        .text_size(text::TITLE)
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.bright)
                        .child(human_bytes(node.bytes)),
                )
                .child(widgets::glyph_bar(
                    node.bytes,
                    parent_value.max(1),
                    10,
                    theme.secondary,
                    cx,
                ))
                .child(
                    div()
                        .text_size(text::CAPTION)
                        .text_color(theme.secondary)
                        .child(widgets::percent(node.bytes, parent_value)),
                ),
        )
        .children(counts)
        .child(time_row("创建时间", FileTimes::label(times.created)))
        .child(time_row("修改时间", FileTimes::label(modified)))
        .child(time_row("访问时间", FileTimes::label(times.accessed)));

    let mut badges = div().flex().flex_row().gap(space::XS).flex_wrap();
    if hidden {
        badges = badges.child(widgets::chip("隐藏", theme.secondary, cx));
    }
    if marked {
        badges = badges.child(widgets::chip("标记为待删除", theme.danger, cx));
    }
    if let Some(ancestor) = covered {
        badges = badges.child(widgets::chip(
            format!("位于已标记的 {ancestor} 内"),
            theme.secondary,
            cx,
        ));
    }
    tip = tip.child(badges);
    tip = tip.child(
        div()
            .text_size(text::CAPTION)
            .text_color(theme.secondary.opacity(0.7))
            .child(keys.to_string()),
    );
    Some(tip)
}

/// The modifier the help names for clicks and interface zoom. Both are
/// accepted everywhere; this is the one each platform's users reach for, and
/// on macOS ctrl-click is a right-click.
const MODIFIER_CLICK: &str = if cfg!(target_os = "macos") {
    "\u{2318}-单击"
} else {
    "ctrl-单击"
};
const MODIFIER_ZOOM: &str = if cfg!(target_os = "macos") {
    "\u{2318} = / - / 0"
} else {
    "ctrl = / - / 0"
};
const MODIFIER_OPEN: &str = if cfg!(target_os = "macos") {
    "\u{2318}O"
} else {
    "ctrl-o"
};

/// One column of the two-column keyboard overlay, in rem: half the wide card
/// once its padding and the two gaps are taken out.
const HELP_CELL_REMS: f32 = 29.0;

fn help_overlay(
    app: &Disktree,
    cx: &gpui_kit::App,
    viewport: Size<Pixels>,
) -> Div {
    let theme = cx.omarchy();
    // Sentence case, and the tile a key acts on is always the one under the
    // pointer if the pointer moved last, else the keyboard selection.
    let rows = [
        ("space / x", "标记或取消标记指向的色块"),
        (MODIFIER_CLICK, "标记但不移动选中项"),
        ("双击", "文件用默认程序打开；文件夹照常进入"),
        ("双击 +N 项", "合并块：打开它合并的第一项，文件夹则进入"),
        ("enter", "进入该目录（任意层级）"),
        ("esc", "有选中项时先取消选中，再按下则返回上一级"),
        ("\u{232b}", "返回上一级目录"),
        ("alt \u{2190} / \u{2192}", "后退或前进，鼠标侧键同样可用"),
        ("\u{2190} \u{2191} \u{2193} \u{2192}", "在本层色块之间移动"),
        ("tab", "按当前排序跳到下一个同级项"),
        ("scroll", "放大或缩小视图，不进门也不出门"),
        ("ctrl-scroll", "按指针所在目录进出，选中项不参与"),
        ("shift-scroll", "平移放大后的视图"),
        ("[ / ]", "减少或增加一次绘制的层数"),
        ("- / = / 0", "放大、缩小或重置视图"),
        (MODIFIER_ZOOM, "界面缩放"),
        ("/", "按名称过滤：仅匹配项保留颜色；enter 只显示它们"),
        ("c", "复查已标记清单"),
        ("t", "名称、大小、文件数或时间：切换排序与面积"),
        ("r", "重扫当前目录"),
        ("shift+r", "从扫描根重扫（整盘）"),
        ("esc", "停止进行中的扫描"),
        ("v", "扫描另一个卷"),
        ("shift+v", "最近打开的目录（含上次关闭时停留的那层）"),
        (MODIFIER_OPEN, "选择另一个要扫描的目录"),
        ("g", "整个磁盘；点击上方任一层级可扩大扫描范围"),
        ("d", "磁盘占用或表观大小"),
        ("i", "包含或跳过隐藏项"),
        ("p", "显示或隐藏选中框"),
        (
            "o",
            if cfg!(target_os = "macos") {
                "在访达中显示"
            } else if cfg!(windows) {
                "在文件资源管理器中显示"
            } else {
                "在文件管理器中显示"
            },
        ),
        ("q", "退出"),
        ("", ""),
        (
            "复查页",
            "m 回收站 \u{00b7} p 永久删除 \u{00b7} ! 全部取消标记",
        ),
        ("", "s 保存清单 \u{00b7} a 复制为提示词"),
        ("", "enter 执行 \u{00b7} esc 返回"),
        ("", "永久删除总会先确认"),
    ];

    let mut keys = div()
        .id("help-keys")
        .relative()
        .flex()
        .flex_row()
        .flex_1()
        .min_h_0()
        .gap(space::XL)
        .pr(px(10.))
        .track_scroll(&app.help_scroll)
        // Short windows scroll the list rather than cutting its last rows.
        .overflow_y_scroll();

    // A wide window shows the keys in two columns, which is the difference
    // between a list that scrolls and every key on screen at once. Both
    // columns are built as cells of one row each, so the key lanes line up
    // whatever the labels are: two independently sized columns drifted apart.
    let wide = viewport.width >= px(1_060.);
    let cell = |row: Option<&(&'static str, &'static str)>| {
        let mut cell = div()
            .flex()
            .flex_row()
            .gap(space::MD)
            .items_center()
            .w(Rems(HELP_CELL_REMS));
        if let Some((key, label)) = row {
            cell = cell
                .child(
                    div()
                        .w(size::KEY_LANE)
                        .min_w(size::KEY_LANE)
                        .flex_shrink_0()
                        .text_size(text::CAPTION)
                        .text_color(theme.accent)
                        .child((*key).to_string()),
                )
                .child(
                    div()
                        .text_size(text::BODY)
                        .text_color(theme.foreground)
                        .child((*label).to_string()),
                );
        }
        cell
    };
    if wide {
        let split = rows.len().div_ceil(2);
        let mut grid =
            div().flex().flex_col().gap(space::SM).flex_1().min_w_0();
        for index in 0..split {
            grid = grid.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(space::XL)
                    .child(cell(rows.get(index)))
                    .child(cell(rows.get(index + split))),
            );
        }
        keys = keys.child(grid);
    } else {
        let mut list =
            div().flex().flex_col().gap(space::SM).flex_1().min_w_0();
        for (key, label) in &rows {
            if key.is_empty() && label.is_empty() {
                continue;
            }
            list = list.child(cell(Some(&(key, label))));
        }
        keys = keys.child(list);
    }

    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.background.opacity(0.86))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(space::MD)
                .w(if wide { size::HELP_WIDE } else { size::HELP })
                .max_h(viewport.height - px(48.))
                .p(space::XL)
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(space::SM)
                        .child(
                            gpui_omarchy::icon(
                                gpui_omarchy::IconName::Keyboard,
                            )
                            .size(icon::MD)
                            .text_color(theme.accent),
                        )
                        .child(
                            div()
                                .text_size(text::TITLE)
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.bright)
                                .child("键盘与鼠标"),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .child(keys)
                        .child(scrollbar(
                            &app.help_scroll,
                            theme,
                            "help-scrollbar",
                        )),
                )
                .child(
                    div()
                        .text_size(text::CAPTION)
                        .text_color(theme.secondary)
                        .child(format!(
                            "? 或 esc 关闭 \u{00b7} {} \u{00b7} {}",
                            app.root_path.display(),
                            app.options.metric.label()
                        )),
                ),
        )
}

#[cfg(test)]
mod shorten_tests {
    use super::{path_columns, shortened_path_columns, shortened_path_to};

    #[test]
    fn a_short_path_is_left_whole() {
        let path = r"C:\dt\demo";
        assert_eq!(shortened_path_to(path, 38, 22, 14), path);
        assert_eq!(shortened_path_columns(path, 38), path);
    }

    #[test]
    fn a_long_path_keeps_both_ends_around_an_ellipsis() {
        let path =
            r"C:\Users\someone\Documents\project\disktree\05-GitHub-仓库";
        let shown = shortened_path_to(path, 20, 8, 6);
        assert_eq!(shown.chars().count(), 15);
        assert!(shown.starts_with(r"C:\Users"));
        assert!(shown.ends_with("Hub-仓库"));
        assert!(shown.contains('\u{2026}'));
    }

    #[test]
    fn the_fold_sits_in_the_middle_of_the_line() {
        let path =
            r"C:\Users\someone\Documents\project\disktree\05-GitHub-仓库";
        let shown = shortened_path_columns(path, 38);
        let (front, back) = shown.split_once('\u{2026}').expect("folded");
        let front = path_columns(front);
        let back = path_columns(back);
        assert!(front + back < 38, "{shown} is wider than the budget");
        assert!(
            front.abs_diff(back) <= 2,
            "{shown}: {front} columns before the fold, {back} after",
        );
    }

    #[test]
    fn a_chinese_path_folds_on_columns_not_characters() {
        let path = r"C:\dt\新建文件夹\新建文件夹\新建文件夹\新建文件夹";
        let shown = shortened_path_columns(path, 38);
        assert!(
            path_columns(&shown) <= 38,
            "{shown} is wider than the budget"
        );
        let (front, back) = shown.split_once('\u{2026}').expect("folded");
        assert!(path_columns(front).abs_diff(path_columns(back)) <= 3);
    }
}
