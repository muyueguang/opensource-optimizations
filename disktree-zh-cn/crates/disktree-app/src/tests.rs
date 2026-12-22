//! End-to-end tests through the real window harness.
//!
//! These drive the application the way a person does — draw a frame, press
//! keys, type — so they catch what unit tests on the state cannot: a screen
//! that panics while painting, a binding that never fires, a removal that
//! reports success without removing anything.

use std::path::{Path, PathBuf};

use disktree_core::removal::RemovalMode;
use disktree_core::scan::{ScanOptions, scan};
use disktree_core::space::{SpaceInfo, Volume};
use disktree_core::treemap::{Tile, TileKind};
use gpui_kit::{
    Bounds, Context, Entity, Pixels, Point, TestAppContext, VisualTestContext,
    px,
};
use gpui_omarchy::Theme;

use crate::file_kinds::FixedKind;
use crate::palette::{ColorKey, Tone};
use crate::state::{Disktree, Screen, Sort, SortKey, View};

/// A directory with more children than one level draws, where the first child
/// the merged tail swallowed is a directory: ninety-six files rank above
/// `deep`, ten rank below it, so `deep` lands exactly at the cut.
fn crowded(temp: &tempfile::TempDir) -> PathBuf {
    let many = temp.path().join("many");
    std::fs::create_dir_all(many.join("deep")).expect("mkdir");
    for index in 0..96 {
        let file = many.join(format!("big{index:03}.bin"));
        std::fs::write(file, vec![b'x'; 2_000]).expect("write");
    }
    std::fs::write(many.join("deep/leaf.bin"), vec![b'x'; 1_500])
        .expect("write");
    for index in 0..10 {
        let file = many.join(format!("mid{index:03}.bin"));
        std::fs::write(file, vec![b'x'; 1_000]).expect("write");
    }
    many
}

/// Where the merged tail of the level drawn inside `many` is on screen, and
/// what it stands for.
fn merged_tail(
    view: &Entity<Disktree>,
    cx: &mut Window,
) -> (Vec<usize>, usize, Point<Pixels>) {
    update(view, cx, |app, _| {
        let tiles = app.layout().map(<[Tile]>::to_vec).unwrap_or_default();
        let merged = tiles
            .iter()
            .find(|tile| matches!(&tile.kind, TileKind::Others { .. }))
            .expect("the merged tail is drawn");
        let TileKind::Others { first, count, .. } = &merged.kind else {
            unreachable!("found by kind")
        };
        let screen = app.view.project(merged.rect);
        let origin = app.treemap_origin.get();
        (
            first.clone(),
            *count,
            Point::new(
                origin.x + px(screen.x + screen.w / 2.0),
                origin.y + px(screen.y + screen.h / 2.0),
            ),
        )
    })
}

/// A small tree on disk: two directories, a nested file, and a hidden one.
///
/// The hidden directory holds the largest file, which is both the common case
/// in a home directory and the one the ranking has to get right.
fn fixture() -> tempfile::TempDir {
    let temp = tempfile::TempDir::new().expect("tempdir");
    let root = temp.path();
    for (path, bytes) in [
        ("keep/notes.txt", 1_000_usize),
        ("junk/blob.bin", 200_000),
        ("junk/deeper/more.bin", 100_000),
        (".cache/blob.bin", 300_000),
    ] {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
        std::fs::write(&file, vec![b'x'; bytes]).expect("write");
    }
    temp
}

/// Apparent sizes, so the assertions are about the tree and not about how the
/// filesystem rounds a small file up to a block.
fn options() -> ScanOptions {
    ScanOptions {
        apparent_size: true,
        ..ScanOptions::default()
    }
}

type Window = VisualTestContext;

/// Open a window over a real scan of `root`, without the background walk.
fn view_over<'a>(
    root: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<Disktree>, &'a mut Window) {
    view_over_with(root, options(), cx)
}

/// The same window over a walk made with `options`: the app's own defaults
/// where a test is about what the shipped build measures, not what the
/// fixture counts.
fn view_over_with<'a>(
    root: &Path,
    options: ScanOptions,
    cx: &'a mut TestAppContext,
) -> (Entity<Disktree>, &'a mut Window) {
    let tree = scan(root, options.clone()).expect("scan the fixture");
    let root_path = root.to_path_buf();
    let (view, cx) = cx.add_window_view(move |_, cx| {
        Disktree::with_tree(root_path.clone(), tree, options, 3, cx)
    });
    let focus = view.read_with(cx, |app, _| app.focus.clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    (view, cx)
}

fn draw(cx: &mut Window) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

fn press(cx: &mut Window, keys: &str) {
    cx.simulate_keystrokes(keys);
    draw(cx);
}

fn update<R>(
    view: &Entity<Disktree>,
    cx: &mut Window,
    f: impl FnOnce(&mut Disktree, &mut Context<'_, Disktree>) -> R,
) -> R {
    view.update(cx, f)
}

fn read<R>(
    view: &Entity<Disktree>,
    cx: &Window,
    f: impl FnOnce(&Disktree) -> R,
) -> R {
    view.read_with(cx, |app, _| f(app))
}

#[gpui_kit::test]
fn the_window_draws_a_treemap_with_tiles(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    let bounds: Bounds<Pixels> =
        cx.debug_bounds("disktree-root").expect("root element");
    assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.));

    let (size, tiles) = update(&view, cx, |app, _| {
        (
            app.treemap_size.get(),
            app.layout().map(<[Tile]>::len).unwrap_or_default(),
        )
    });
    assert!(size.width > px(0.), "treemap width {size:?}");
    assert!(size.height > px(0.), "treemap height {size:?}");
    assert!(tiles >= 3, "tiles laid out: {tiles}");
}

#[gpui_kit::test]
fn the_first_scan_shows_what_it_is_doing_then_the_treemap(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let root = temp.path().to_path_buf();
    // Through the real constructor, so this is the path every first run takes.
    let (view, cx) =
        cx.add_window_view(move |_, cx| Disktree::new(root, options(), 3, cx));
    draw(cx);

    // Nothing is known yet, so the viewport counts the walk instead of showing
    // an empty mosaic.
    assert!(read(&view, cx, |app| app.tree().is_none()));
    assert!(cx.debug_bounds("disktree-root").is_some());

    finish_scan(&view, cx);
    draw(cx);

    let (tiles, selected, hidden_present) = update(&view, cx, |app, _| {
        (
            app.layout().map(<[Tile]>::len).unwrap_or_default(),
            app.selected.is_some(),
            app.tree().is_some_and(|tree| {
                tree.children.iter().any(|c| c.name.starts_with('.'))
            }),
        )
    });
    assert!(tiles >= 3, "tiles after the scan: {tiles}");
    assert!(
        selected,
        "the largest entry is selected for the selection line"
    );
    assert!(hidden_present, "hidden directories are part of the tree");
}

#[gpui_kit::test]
fn keys_walk_the_tree_and_mark_what_is_selected(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    // Largest first: .cache holds the biggest file.
    let (selected, name) = read(&view, cx, |app| {
        (
            app.selected.clone(),
            app.node_at(&[0]).map(|node| node.name.to_string()),
        )
    });
    assert_eq!(selected, Some(vec![0]));
    assert_eq!(name.as_deref(), Some(".cache"));

    press(cx, "space");
    let (marks, bytes) =
        read(&view, cx, |app| (app.marks.len(), app.plan().bytes()));
    assert_eq!(marks, 1);
    assert_eq!(bytes, 300_000, "the whole hidden directory");

    // Enter descends, Escape comes back out.
    press(cx, "enter");
    assert!(!read(&view, cx, |app| app.crumbs.is_empty()));
    press(cx, "escape");
    press(cx, "escape");
    assert!(read(&view, cx, |app| app.crumbs.is_empty()));

    // Space twice more leaves the mark as it was.
    press(cx, "space");
    press(cx, "space");
    let marks = read(&view, cx, |app| app.marks.items().to_vec());
    assert_eq!(marks.len(), 1);
    assert_eq!(marks[0].bytes, 300_000);
}

#[gpui_kit::test]
fn a_permanent_deletion_asks_in_an_alert_dialog_then_removes(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    // Mark "junk" directly, which is what clicking its tile would do, and
    // choose the permanent path: the trash path would reach the real trash.
    update(&view, cx, |app, cx| {
        app.removal_mode = RemovalMode::Permanent;
        let junk = app
            .tree()
            .and_then(|tree| {
                tree.children
                    .iter()
                    .position(|child| &*child.name == "junk")
                    .map(|index| vec![index])
            })
            .expect("the junk directory");
        app.select(Some(junk.clone()), cx);
        app.toggle_mark(&junk, cx);
        assert_eq!(app.plan().bytes(), 300_000);
    });

    press(cx, "c");
    assert_eq!(read(&view, cx, |app| app.screen), Screen::Review);

    // Enter on the review screen opens the alert dialog; nothing is deleted.
    press(cx, "enter");
    assert!(read(&view, cx, |app| app.confirm_open));
    assert_eq!(read(&view, cx, |app| app.screen), Screen::Review);
    assert!(
        temp.path().join("junk").exists(),
        "nothing has happened yet"
    );

    // Enter in the dialog is its confirm action.
    press(cx, "enter");
    assert!(!read(&view, cx, |app| app.confirm_open));
    assert_eq!(read(&view, cx, |app| app.screen), Screen::Running);

    // The removal runs on a real worker thread, so the test drives the same
    // poll the UI's ticker drives rather than waiting on the test clock.
    let epoch = read(&view, cx, |app| app.run_epoch);
    let mut finished = false;
    for _ in 0..400 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        finished = update(&view, cx, |app, cx| {
            app.poll_removal_once(epoch, cx);
            app.screen == Screen::Done
        });
        if finished {
            break;
        }
    }
    assert!(finished, "the removal finished");
    draw(cx);

    let summary = read(&view, cx, |app| app.run_summary.clone());
    assert_eq!(summary.removed, 1, "{summary:?}");
    assert_eq!(summary.failed, 0, "{summary:?}");
    assert!(
        read(&view, cx, |app| app.marks.is_empty()),
        "the list clears after the run"
    );
    assert!(!temp.path().join("junk").exists(), "junk is gone");
    assert!(
        temp.path().join("keep/notes.txt").exists(),
        "an unmarked directory is untouched"
    );
    assert!(
        temp.path().join(".cache/blob.bin").exists(),
        "an unmarked hidden directory is untouched"
    );
}

/// A removal inside a directory leaves the reader in that directory: the
/// walk that follows covers that one directory, not the whole root.
#[gpui_kit::test]
fn a_removal_keeps_the_reader_in_the_directory_they_were_in(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    let junk_path = temp.path().join("junk");
    let deeper_path = junk_path.join("deeper");

    let junk = update(&view, cx, |app, cx| {
        app.removal_mode = RemovalMode::Permanent;
        let junk = app.crumbs_for_path(&junk_path).expect("junk in the tree");
        app.select(Some(junk.clone()), cx);
        app.descend(cx);
        let deeper = app
            .crumbs_for_path(&deeper_path)
            .expect("deeper in the tree");
        app.select(Some(deeper.clone()), cx);
        app.toggle_mark(&deeper, cx);
        junk
    });
    assert_eq!(
        read(&view, cx, |app| app.crumbs.clone()),
        junk,
        "the test starts inside junk"
    );

    press(cx, "c");
    assert_eq!(read(&view, cx, |app| app.screen), Screen::Review);
    press(cx, "enter");
    press(cx, "enter");

    let epoch = read(&view, cx, |app| app.run_epoch);
    let mut finished = false;
    for _ in 0..400 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        finished = update(&view, cx, |app, cx| {
            app.poll_removal_once(epoch, cx);
            app.screen == Screen::Done
        });
        if finished {
            break;
        }
    }
    assert!(finished, "the removal finished");

    // The walk that follows lands in that directory, not at the scanned root.
    finish_scan(&view, cx);
    assert_eq!(
        read(&view, cx, |app| app.crumbs.clone()),
        junk,
        "still inside junk"
    );
    assert!(!deeper_path.exists(), "deeper is gone");
    assert!(
        junk_path.join("blob.bin").exists(),
        "the sibling inside junk is untouched"
    );
}

/// The merged tail is not the directory it is drawn in: over it the pointer,
/// the keys and the outline all talk about the first child it swallowed.
#[gpui_kit::test]
fn the_merged_tail_stands_for_its_first_child(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    crowded(&temp);
    let (view, cx) = view_over(temp.path(), cx);
    cx.simulate_resize(gpui_kit::size(px(1400.), px(900.)));
    draw(cx);

    let (first, count, at) = merged_tail(&view, cx);
    assert_eq!(count, 11, "eleven children do not fit at this level");

    cx.simulate_mouse_move(at, None, gpui_kit::Modifiers::none());
    draw(cx);

    let (hovered, merged, target) = read(&view, cx, |app| {
        (
            app.hovered.clone(),
            app.hovered_merged.clone(),
            app.action_target(),
        )
    });
    assert_eq!(
        merged.as_ref().map(|(count, _)| *count),
        Some(11),
        "the tooltip knows how many children the tile holds"
    );
    assert_eq!(
        merged.map(|(_, child)| child).as_deref(),
        Some(first.as_slice()),
        "and which one comes first"
    );
    assert_eq!(
        target.as_deref(),
        Some(first.as_slice()),
        "a key acts on that child, not on the directory the tile sits in"
    );
    assert_ne!(
        hovered.as_deref(),
        Some(first.as_slice()),
        "the tile itself is still drawn in its parent's rectangle"
    );

    // One click selects the child the tile stands for, and the tile is what
    // gets outlined: the child has no rectangle of its own to draw on.
    cx.simulate_mouse_down(
        at,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        at,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::none(),
    );
    draw(cx);

    let (selected, outlined) = update(&view, cx, |app, _| {
        let mosaic = app.prepare();
        (
            app.selected.clone(),
            mosaic.tiles.iter().filter(|tile| tile.selected).count(),
        )
    });
    assert_eq!(selected.as_deref(), Some(first.as_slice()));
    assert_eq!(outlined, 1, "the merged tile carries the outline");

    // `enter` then opens it, as the panel and the tooltip promised.
    press(cx, "enter");
    assert_eq!(
        read(&view, cx, |app| app.crumbs.clone()),
        first,
        "enter went into the directory the tile stands for"
    );
}

/// Double clicking the merged tail opens the first child it stands for, the
/// same way a file manager opens the first entry of a folder it groups.
#[gpui_kit::test]
fn double_clicking_the_merged_tail_opens_its_first_child(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    crowded(&temp);
    let (view, cx) = view_over(temp.path(), cx);
    cx.simulate_resize(gpui_kit::size(px(1400.), px(900.)));
    draw(cx);

    let (first, _, at) = merged_tail(&view, cx);
    let event = gpui_kit::MouseDownEvent {
        button: gpui_kit::MouseButton::Left,
        position: at,
        modifiers: gpui_kit::Modifiers::none(),
        click_count: 2,
        first_mouse: false,
    };
    update(&view, cx, |app, cx| app.on_mouse_down(&event, cx));
    draw(cx);

    assert_eq!(
        read(&view, cx, |app| app.crumbs.clone()),
        first,
        "the double click went into the first child, not into the parent"
    );
}

/// A subdivided directory keeps a band at the top for its own name, and its
/// children start below it. That is what makes the inner tiles selectable: the
/// parent's name never covers them.
#[gpui_kit::test]
fn a_parents_name_gets_its_own_band_above_its_children(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    let (band, lowest_child_top, bands_in_mosaic) =
        update(&view, cx, |app, _| {
            let tiles = app.layout().map(<[Tile]>::to_vec).unwrap_or_default();
            let parent = tiles
                .iter()
                .find(|tile| tile.crumbs() == [1])
                .expect("the junk directory");
            let band = parent
                .header
                .expect("junk is subdivided, so it keeps a band");
            let children_top = tiles
                .iter()
                .filter(|tile| {
                    tile.crumbs().starts_with(&[1]) && tile.crumbs().len() > 1
                })
                .map(|tile| tile.rect.y)
                .fold(f32::INFINITY, f32::min);
            let mosaic = app.prepare();
            let bands_in_mosaic = mosaic
                .labels
                .iter()
                .filter(|label| label.header.is_some())
                .count();
            (band, children_top, bands_in_mosaic)
        });

    assert!(
        lowest_child_top >= band.bottom() - f32::EPSILON,
        "children start at {} but the band ends at {}",
        lowest_child_top,
        band.bottom()
    );
    assert!(
        band.h >= 8.0,
        "a band has to be tall enough to read: {}",
        band.h
    );
    assert!(
        bands_in_mosaic >= 1,
        "the parent's own label is placed in a band"
    );
}

#[gpui_kit::test]
fn hovering_reports_the_tile_under_the_pointer(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    let (origin, biggest, centre) = update(&view, cx, |app, _| {
        // A leaf tile, so "the deepest tile under the pointer" is unambiguous.
        let biggest = app
            .layout()
            .and_then(|tiles| {
                tiles
                    .iter()
                    .filter(|tile| {
                        let crumbs = tile.crumbs();
                        !tiles.iter().any(|other| {
                            other.crumbs().len() > crumbs.len()
                                && other.crumbs().starts_with(crumbs)
                        })
                    })
                    .max_by(|left, right| {
                        left.rect.area().total_cmp(&right.rect.area())
                    })
                    .map(|tile| tile.crumbs().to_vec())
            })
            .expect("a tile to hover");
        let rect = app.tile_rect(&biggest).expect("a rectangle");
        let screen = app.view.project(rect);
        (
            app.treemap_origin.get(),
            biggest,
            (screen.x + screen.w / 2.0, screen.y + screen.h / 2.0),
        )
    });

    let (x, y) = centre;
    cx.simulate_mouse_move(
        Point::new(origin.x + px(x), origin.y + px(y)),
        None,
        gpui_kit::Modifiers::default(),
    );
    draw(cx);

    let hovered = read(&view, cx, |app| app.hovered.clone());
    assert_eq!(hovered.as_deref(), Some(biggest.as_slice()));
}

#[gpui_kit::test]
fn a_dialog_keeps_the_pointer_out_of_the_treemap(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    update(&view, cx, |app, _| app.show_help = true);
    draw(cx);

    let (origin, centre) = update(&view, cx, |app, _| {
        let biggest = app
            .layout()
            .and_then(|tiles| {
                tiles
                    .iter()
                    .max_by(|left, right| {
                        left.rect.area().total_cmp(&right.rect.area())
                    })
                    .map(|tile| tile.crumbs().to_vec())
            })
            .expect("a tile to point at");
        let rect = app.tile_rect(&biggest).expect("a rectangle");
        let screen = app.view.project(rect);
        (
            app.treemap_origin.get(),
            (screen.x + screen.w / 2.0, screen.y + screen.h / 2.0),
        )
    });

    let (x, y) = centre;
    cx.simulate_mouse_move(
        Point::new(origin.x + px(x), origin.y + px(y)),
        None,
        gpui_kit::Modifiers::default(),
    );
    draw(cx);

    let hovered = read(&view, cx, |app| app.hovered.clone());
    assert_eq!(hovered, None, "the mosaic is behind the help overlay");
}

#[gpui_kit::test]
fn right_click_selects_the_tile_and_reveals_it(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    let (at, target, path) = update(&view, cx, |app, _| {
        let biggest = app
            .layout()
            .and_then(|tiles| {
                tiles
                    .iter()
                    .max_by(|left, right| {
                        left.rect.area().total_cmp(&right.rect.area())
                    })
                    .map(|tile| tile.crumbs().to_vec())
            })
            .expect("a tile");
        let rect = app.tile_rect(&biggest).expect("a rectangle");
        let screen = app.view.project(rect);
        let (x, y) = (screen.x + screen.w / 2.0, screen.y + screen.h / 2.0);
        // The deepest tile there, which is what a click resolves to.
        let target = app.tile_at(x, y).expect("a tile under the pointer");
        let path = app.path_at(&target).expect("a path");
        let origin = app.treemap_origin.get();
        (Point::new(origin.x + px(x), origin.y + px(y)), target, path)
    });

    // The test platform cannot open a file manager, so take the path away
    // first: the reveal then reports it instead of reaching the platform.
    if path.is_dir() {
        std::fs::remove_dir_all(&path).expect("remove");
    } else {
        std::fs::remove_file(&path).expect("remove");
    }

    cx.simulate_mouse_down(
        at,
        gpui_kit::MouseButton::Right,
        gpui_kit::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        at,
        gpui_kit::MouseButton::Right,
        gpui_kit::Modifiers::none(),
    );
    draw(cx);

    let (selected, notice) = read(&view, cx, |app| {
        (
            app.selected.clone(),
            app.notice.as_ref().map(|(text, _)| text.clone()),
        )
    });
    assert_eq!(selected, Some(target), "the clicked tile is selected");
    assert!(
        notice.is_some_and(|text| text.contains("已不在磁盘上")),
        "the reveal ran for it"
    );
}

#[gpui_kit::test]
fn typing_filters_live_and_enter_shows_only_the_matches(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);
    let names_drawn = |view: &Entity<Disktree>, cx: &mut Window| {
        update(view, cx, |app, _| {
            let tiles = app.layout().map(<[Tile]>::to_vec).unwrap_or_default();
            tiles
                .iter()
                .filter_map(|tile| app.node_at(tile.crumbs()))
                .map(|node| node.name.to_string())
                .collect::<Vec<_>>()
        })
    };

    press(cx, "/");
    cx.simulate_input("BLOB");
    // The search runs off the UI thread; let it land.
    cx.run_until_parked();
    draw(cx);
    // Live: two matches, nothing hidden yet, the rest only dimmed.
    let (count, applied, keep_filtered) = read(&view, cx, |app| {
        let matches = app.matches.as_deref().expect("matching as it is typed");
        let keep = app.tree().and_then(|tree| {
            tree.children
                .iter()
                .position(|child| &*child.name == "keep")
        });
        (
            matches.count,
            app.filter_applied,
            keep.is_some_and(|index| matches.keep(&[index]).is_none()),
        )
    });
    assert_eq!(count, 2, "junk/blob.bin and .cache/blob.bin");
    assert!(!applied);
    assert!(keep_filtered, "keep holds no blob");
    // Dimmed, not hidden: a non-match is still drawn while typing.
    assert!(names_drawn(&view, cx).contains(&"deeper".to_string()));

    // Enter: only the matches, and the largest selected for marking.
    press(cx, "enter");
    let drawn = names_drawn(&view, cx);
    assert!(read(&view, cx, |app| app.filter_applied));
    assert!(
        !drawn.iter().any(|name| name == "keep" || name == "deeper"),
        "{drawn:?}"
    );
    assert_eq!(
        drawn.iter().filter(|name| *name == "blob.bin").count(),
        2,
        "{drawn:?}"
    );
    let selected = read(&view, cx, |app| {
        app.selected
            .as_deref()
            .and_then(|crumbs| app.path_at(crumbs))
    });
    assert_eq!(selected, Some(temp.path().join(".cache/blob.bin")));

    // Escape gives everything back.
    press(cx, "escape");
    assert!(read(&view, cx, |app| app.matches.is_none()
        && !app.filter_applied));
    assert!(names_drawn(&view, cx).contains(&"deeper".to_string()));
}

#[gpui_kit::test]
fn the_help_overlay_opens_and_closes(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    press(cx, "?");
    assert!(read(&view, cx, |app| app.show_help));
    press(cx, "escape");
    assert!(!read(&view, cx, |app| app.show_help));
}

#[gpui_kit::test]
fn the_volume_picker_opens_moves_and_closes(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    // The picker lists volumes and draws them without panicking; Escape
    // leaves the scan where it was.
    press(cx, "v");
    assert!(read(&view, cx, |app| app.volumes_open));
    draw(cx);
    assert!(cx.debug_bounds("disktree-root").is_some());
    let before = read(&view, cx, |app| app.root_path.clone());
    press(cx, "down");
    press(cx, "up");
    press(cx, "escape");
    assert!(!read(&view, cx, |app| app.volumes_open));
    assert_eq!(read(&view, cx, |app| app.root_path.clone()), before);
}

/// Enter must reach the picker even when its dialog owns keyboard focus.
#[gpui_kit::test]
fn enter_in_the_focused_volume_picker_scans_the_selected_root(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let target = temp.path().join("junk");
    let (view, cx) = view_over(temp.path(), cx);
    update(&view, cx, |app, _| {
        app.volumes = vec![disktree_core::space::Volume {
            point: target.clone(),
            device: None,
            space: None,
        }];
        app.volume_highlight = 0;
        app.volumes_open = true;
    });
    let focus = read(&view, cx, |app| app.confirm_focus.clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    draw(cx);
    assert!(!read(&view, cx, Disktree::can_start_over));
    press(cx, "enter");
    assert!(!read(&view, cx, |app| app.volumes_open));
    assert_eq!(read(&view, cx, |app| app.root_path.clone()), target);
    finish_scan(&view, cx);
    assert!(read(&view, cx, |app| app.tree().is_some()));
}

#[gpui_kit::test]
fn the_volume_picker_is_centred_and_still_dismisses_from_outside(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    // Fixed rows, so this is about where the popup lands and not about which
    // disks the machine running the test happens to have.
    update(&view, cx, |app, cx| {
        app.volumes = vec![
            Volume {
                point: PathBuf::from("/one"),
                device: Some("/dev/one".into()),
                space: Some(SpaceInfo {
                    total: 1_000,
                    free: 500,
                    available: 400,
                }),
            },
            Volume {
                point: PathBuf::from("/two"),
                device: None,
                space: None,
            },
        ];
        app.volumes_open = true;
        cx.notify();
    });
    draw(cx);

    let viewport = cx.update(|window, _| window.viewport_size());
    let rows = cx.debug_bounds("volume-rows").expect("the rows are drawn");
    let centre = rows.center();
    assert!(
        (centre.x - viewport.width / 2.0).abs() < px(4.),
        "the popup is not centred across: {centre:?} in {viewport:?}"
    );
    assert!(
        (centre.y - viewport.height / 2.0).abs() < px(150.),
        "the popup is not centred down: {centre:?} in {viewport:?}"
    );

    // The wrapper that centres the popup must not swallow the backdrop's
    // clicks: a click in the corner, outside the popup, still closes it.
    cx.simulate_click(
        gpui_kit::point(px(4.), px(4.)),
        gpui_kit::Modifiers::none(),
    );
    draw(cx);
    assert!(
        !read(&view, cx, |app| app.volumes_open),
        "clicking outside the picker closes it"
    );
}

#[gpui_kit::test]
fn showing_a_tile_that_is_gone_says_so_instead(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    // The selection is .cache, the largest; take it away behind the tree.
    std::fs::remove_dir_all(temp.path().join(".cache")).expect("remove");
    press(cx, "o");
    let notice = read(&view, cx, |app| app.notice.clone());
    let (message, _) = notice.expect("a notice");
    assert!(message.contains("已不在磁盘上"), "{message}");
}

#[gpui_kit::test]
fn command_chords_are_not_read_as_plain_letters(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    // ⌘P and ⌘D are the menu bar's or nobody's; read as `p` and `d` they
    // would hide the selection and re-scan.
    let shown = read(&view, cx, |app| app.show_selection);
    press(cx, "cmd-p cmd-d");
    assert_eq!(read(&view, cx, |app| app.show_selection), shown);
    assert!(read(&view, cx, |app| app.options.apparent_size));
    press(cx, "p");
    assert_eq!(read(&view, cx, |app| app.show_selection), !shown);
}

#[gpui_kit::test]
fn the_treemap_zooms_with_the_wheel_and_resets(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    let middle = read(&view, cx, |app| {
        let size = app.treemap_size.get();
        Point::new(size.width / 2.0, size.height / 2.0)
    });
    update(&view, cx, |app, cx| {
        app.zoom_at(middle.x.as_f32(), middle.y.as_f32(), 1.5, false, cx);
    });
    let zoomed = read(&view, cx, |app| app.view.scale);
    assert!(zoomed > 1.0, "scale after zooming: {zoomed}");

    // Keeps magnifying well past the old 5× cap, and stops at 10×.
    update(&view, cx, |app, cx| {
        for _ in 0..30 {
            app.zoom_at(middle.x.as_f32(), middle.y.as_f32(), 1.25, false, cx);
        }
    });
    let capped = read(&view, cx, |app| app.view.scale);
    assert!(
        (capped - crate::state::View::MAX_SCALE).abs() < f32::EPSILON,
        "scale at the ceiling: {capped}"
    );
    assert!((capped - 10.0).abs() < f32::EPSILON, "ceiling: {capped}");
    // Paint at the ceiling too: labels scale with the view, so the largest
    // type sizes must shape and lay out without panicking.
    draw(cx);

    press(cx, "0");
    assert!((read(&view, cx, |app| app.view.scale) - 1.0).abs() < f32::EPSILON);
}

/// Both appearances Omarchy ships must draw: the palette is derived from the
/// theme, so a light theme is a real second configuration.
#[gpui_kit::test]
fn both_appearances_draw(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    for theme in [Theme::tokyo_night(), Theme::flexoki_light()] {
        view.update(cx, |_, cx| {
            theme.clone().apply(cx);
            cx.notify();
        });
        draw(cx);
        assert!(cx.debug_bounds("disktree-root").is_some());
    }
}

/// A view built without a scan keeps working: the screens must not assume a
/// walk is in flight.
#[gpui_kit::test]
fn a_view_without_flags_or_marks_still_draws(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    update(&view, cx, |app, cx| {
        app.screen = Screen::Review;
        cx.notify();
    });
    draw(cx);
    assert!(cx.debug_bounds("disktree-root").is_some());

    update(&view, cx, |app, cx| {
        app.screen = Screen::Running;
        cx.notify();
    });
    draw(cx);

    update(&view, cx, |app, cx| {
        app.screen = Screen::Done;
        cx.notify();
    });
    draw(cx);
    assert!(cx.debug_bounds("disktree-root").is_some());
}

/// The removal mode is a choice with two independent channels: the key and the
/// button both have to reach the same state.
#[gpui_kit::test]
fn the_review_screen_switches_removal_mode(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    update(&view, cx, |app, cx| {
        app.marks.toggle(disktree_core::removal::Target {
            path: temp.path().join("junk"),
            bytes: 300_000,
            is_dir: true,
            hidden: false,
        });
        app.screen = Screen::Review;
        cx.notify();
    });
    draw(cx);

    press(cx, "m");
    assert_eq!(read(&view, cx, |app| app.removal_mode), RemovalMode::Trash);
    press(cx, "p");
    assert_eq!(
        read(&view, cx, |app| app.removal_mode),
        RemovalMode::Permanent
    );
    press(cx, "!");
    assert!(read(&view, cx, |app| app.marks.is_empty()));
}

/// `a` on the review screen copies a prompt for an agent naming the marked
/// path, and removes nothing.
#[gpui_kit::test]
fn the_review_screen_copies_the_list_as_an_agent_prompt(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let junk = temp.path().join("junk");
    let (view, cx) = view_over(temp.path(), cx);
    update(&view, cx, |app, cx| {
        app.marks.toggle(disktree_core::removal::Target {
            path: junk.clone(),
            bytes: 300_000,
            is_dir: true,
            hidden: false,
        });
        app.screen = Screen::Review;
        cx.notify();
    });
    draw(cx);

    press(cx, "a");
    let copied = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("a prompt on the clipboard");
    assert!(copied.contains("磁盘空间不够用了"), "{copied}");
    assert!(
        copied.contains(&format!("- {}", junk.display())),
        "{copied}"
    );
    assert!(junk.exists(), "nothing was removed");
    let notice = read(&view, cx, |app| app.notice.clone());
    assert!(
        notice.is_some_and(
            |(message, _)| message.contains("已为你的 AI 代理复制提示词")
        ),
        "the copy is confirmed"
    );
}

/// Escape in the alert dialog cancels: the dialog closes, the review screen
/// stays, and nothing on disk changes.
#[gpui_kit::test]
fn escape_in_the_delete_dialog_cancels(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    update(&view, cx, |app, cx| {
        app.removal_mode = RemovalMode::Permanent;
        app.marks.toggle(disktree_core::removal::Target {
            path: temp.path().join("junk"),
            bytes: 300_000,
            is_dir: true,
            hidden: false,
        });
        app.screen = Screen::Review;
        cx.notify();
    });
    draw(cx);

    press(cx, "enter");
    assert!(read(&view, cx, |app| app.confirm_open));
    press(cx, "escape");
    assert!(!read(&view, cx, |app| app.confirm_open), "Escape cancels");
    assert_eq!(read(&view, cx, |app| app.screen), Screen::Review);
    assert!(temp.path().join("junk").exists());
    assert_eq!(
        read(&view, cx, |app| app.marks.len()),
        1,
        "the list is kept"
    );
}

/// With a trash on the machine, the reversible path is the default and
/// commits without a dialog; the permanent one is a deliberate choice.
#[gpui_kit::test]
fn the_trash_is_the_default_when_there_is_one(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    let (mode, available) = read(&view, cx, |app| {
        (app.removal_mode, app.trash_backend.is_available())
    });
    if available {
        assert_eq!(mode, RemovalMode::Trash);
    } else {
        assert_eq!(mode, RemovalMode::Permanent);
    }
}

/// `ctrl =` / `ctrl -` / `ctrl 0` change the window's rem, which every size
/// in the app is expressed in, and the mosaic's header band follows it.
#[gpui_kit::test]
fn interface_zoom_scales_the_rem_and_the_header_band(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);
    let rem =
        |cx: &mut Window| cx.update(|window, _| window.rem_size().as_f32());
    let base = rem(cx);
    let band = |view: &Entity<Disktree>, cx: &mut Window| {
        update(view, cx, |app, _| {
            app.layout();
            app.layout_options.header
        })
    };
    let base_band = band(&view, cx);

    press(cx, "ctrl-=");
    let zoomed = rem(cx);
    assert!(zoomed > base, "{zoomed} after zooming in from {base}");
    let zoomed_band = band(&view, cx);
    assert!(
        (zoomed_band / base_band - zoomed / base).abs() < 0.01,
        "the band scales with the rem: {base_band} -> {zoomed_band}"
    );

    press(cx, "ctrl--");
    press(cx, "ctrl--");
    assert!(rem(cx) < base, "zooming out goes below the default");
    press(cx, "ctrl-0");
    assert!((rem(cx) - base).abs() < 0.01, "ctrl 0 resets");
}

/// The crumbs of the directory named `name` directly inside `parent`.
fn child_crumbs(app: &Disktree, parent: &[usize], name: &str) -> Vec<usize> {
    let node = app.node_at(parent).expect("the parent");
    let index = node
        .children
        .iter()
        .position(|child| &*child.name == name)
        .unwrap_or_else(|| panic!("no {name}"));
    let mut crumbs = parent.to_vec();
    crumbs.push(index);
    crumbs
}

/// A notch into the mosaic goes into the directory under the pointer, one
/// level at a time: the first notch enters the top-level directory the
/// pointer is on, the next the directory under the pointer inside it. One
/// level a notch is what makes the two directions each other's inverse.
#[gpui_kit::test]
fn the_wheel_goes_into_the_directory_it_zoomed_into(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    // Point at the middle of junk/deeper's contents: a directory one level
    // below a top-level one.
    let (junk, deeper, point) = update(&view, cx, |app, _| {
        let junk = child_crumbs(app, &[], "junk");
        let deeper = child_crumbs(app, &junk, "deeper");
        let body = app.tile_body(&deeper).expect("deeper is drawn");
        (junk, deeper, (body.x + body.w / 2.0, body.y + body.h / 2.0))
    });

    let mut levels = Vec::new();
    for _ in 0..40 {
        let crumbs = update(&view, cx, |app, cx| {
            let (x, y) = app.view.unproject(point.0, point.1);
            let screen = app
                .view
                .project(disktree_core::treemap::Rect::new(x, y, 0.0, 0.0));
            app.zoom_at(screen.x, screen.y, 1.15, true, cx);
            app.crumbs.clone()
        });
        draw(cx);
        if crumbs.len() > levels.len() {
            levels.push(crumbs.clone());
        }
        if crumbs.len() >= deeper.len() {
            break;
        }
    }
    assert_eq!(levels, vec![junk, deeper], "one level per notch");
}
/// Regression: a session that reopened inside a folder (`last-root.txt`) left
/// the wheel with nowhere to go upwards — the down direction still entered
/// subdirectories, the up direction stopped dead at the scanned root. Now the
/// root widens to the folder that holds it, as a breadcrumb click does.
#[gpui_kit::test]
fn the_wheel_out_of_zoom_goes_up_out_of_the_scanned_root(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let inner = temp.path().join("junk");
    let (view, cx) = view_over(&inner, cx);
    draw(cx);

    let (size, root) = read(&view, cx, |app| {
        (app.treemap_size.get(), app.root_path.clone())
    });
    assert_eq!(root, inner);

    // One notch out at the bottom of the zoom: what the wheel does with its
    // delta turned into `descend`.
    update(&view, cx, |app, cx| {
        let (x, y) = (size.width.as_f32() / 2.0, size.height.as_f32() / 2.0);
        app.zoom_at(x, y, 1.0 / 1.15, true, cx);
    });

    assert!(
        read(&view, cx, |app| app.scan.is_some()),
        "the wheel upwards widened the scan instead of doing nothing"
    );
    finish_scan(&view, cx);
    let (root, selected) = read(&view, cx, |app| {
        (
            app.root_path.clone(),
            app.selected.clone().and_then(|crumbs| {
                app.node_at(&crumbs).map(|node| node.name.to_string())
            }),
        )
    });
    assert_eq!(
        root,
        temp.path(),
        "the root moved up to the containing folder"
    );
    assert_eq!(
        selected.as_deref(),
        Some("blob.bin"),
        "the file highlighted inside the folder stays highlighted"
    );
}

/// Regression, keyboard side: Enter on a deep selection enters that
/// directory, and on a file enters the directory holding it.
#[gpui_kit::test]
fn enter_opens_the_selected_directory_at_any_depth(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    let deeper = update(&view, cx, |app, cx| {
        let junk = child_crumbs(app, &[], "junk");
        let deeper = child_crumbs(app, &junk, "deeper");
        app.select(Some(deeper.clone()), cx);
        app.descend(cx);
        deeper
    });
    assert_eq!(read(&view, cx, |app| app.crumbs.clone()), deeper);

    press(cx, "escape");
    press(cx, "escape");
    press(cx, "escape");
    let junk = update(&view, cx, |app, cx| {
        app.go_to(Vec::new(), cx);
        let junk = child_crumbs(app, &[], "junk");
        let blob = child_crumbs(app, &junk, "blob.bin");
        app.select(Some(blob), cx);
        app.descend(cx);
        junk
    });
    assert_eq!(
        read(&view, cx, |app| app.crumbs.clone()),
        junk,
        "a file opens its directory"
    );
}

/// The mark key acts on what the pointer is over when the pointer moved
/// last, and on the keyboard selection after an arrow.
#[gpui_kit::test]
fn the_mark_key_follows_the_pointer_until_the_keyboard_moves(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    // Point at junk's name band, which belongs to junk itself (its body
    // belongs to its children). junk is not the default selection, .cache.
    let (keep, origin, centre) = update(&view, cx, |app, _| {
        let keep = child_crumbs(app, &[], "junk");
        let body = app
            .layout()
            .and_then(|tiles| {
                tiles.iter().find(|tile| tile.crumbs() == keep.as_slice())
            })
            .and_then(|tile| tile.header)
            .expect("junk is drawn with a band");
        (
            keep,
            app.treemap_origin.get(),
            (body.x + body.w / 2.0, body.y + body.h / 2.0),
        )
    });
    assert_ne!(
        read(&view, cx, |app| app.selected.clone()),
        Some(keep.clone())
    );
    cx.simulate_mouse_move(
        Point::new(origin.x + px(centre.0), origin.y + px(centre.1)),
        None,
        gpui_kit::Modifiers::default(),
    );
    draw(cx);

    press(cx, "space");
    let marked = read(&view, cx, |app| app.marks.items().to_vec());
    assert_eq!(marked.len(), 1);
    assert!(
        marked[0].path.ends_with("junk"),
        "marked what the pointer is on: {:?}",
        marked[0].path
    );
    assert_eq!(read(&view, cx, |app| app.selected.clone()), Some(keep));

    // An arrow hands control back to the keyboard selection.
    press(cx, "right");
    assert!(!read(&view, cx, |app| app.pointer_active));
}

/// Regression: after descending, tiles resolved against the scanned root
/// instead of the directory drawn, so labels, hover and marks named strangers.
#[gpui_kit::test]
fn after_descending_every_tile_is_inside_the_directory_drawn(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    let junk = update(&view, cx, |app, cx| {
        let junk = child_crumbs(app, &[], "junk");
        app.select(Some(junk.clone()), cx);
        app.descend(cx);
        junk
    });
    assert_eq!(read(&view, cx, |app| app.crumbs.clone()), junk);
    draw(cx);

    let (paths, labels) = update(&view, cx, |app, _| {
        let tiles = app.layout().map(<[Tile]>::to_vec).unwrap_or_default();
        let paths: Vec<_> = tiles
            .iter()
            .filter_map(|tile| app.path_at(tile.crumbs()))
            .collect();
        let labels: Vec<String> = app
            .prepare()
            .labels
            .into_iter()
            .map(|label| label.text)
            .collect();
        (paths, labels)
    });
    assert!(!paths.is_empty());
    let junk_path = temp.path().join("junk");
    for path in &paths {
        assert!(path.starts_with(&junk_path), "{path:?} is outside junk");
    }
    for label in &labels {
        assert!(
            ["blob.bin", "deeper", "more.bin"].contains(&label.as_str())
                || label.starts_with('+'),
            "label {label} does not belong to junk"
        );
    }

    // Space on the selection marks something inside junk, never elsewhere.
    update(&view, cx, |app, cx| {
        let blob = child_crumbs(app, &junk, "blob.bin");
        app.select(Some(blob), cx);
    });
    press(cx, "space");
    let marked = read(&view, cx, |app| app.marks.items().to_vec());
    assert_eq!(marked.len(), 1);
    assert_eq!(marked[0].path, junk_path.join("blob.bin"));
    assert_eq!(marked[0].bytes, 200_000);

    // And the mark is drawn on the right tile: its crumbs resolve here.
    let hatched = update(&view, cx, |app, _| {
        app.prepare()
            .tiles
            .iter()
            .filter(|tile| tile.marked)
            .count()
    });
    assert_eq!(hatched, 1, "exactly the marked tile is hatched");
}

/// Drive the scan the view started until its outcome has been applied.
///
/// The scan is what is waited on, not the tree: widening keeps the old tree
/// on screen while the wider root is read, so a tree being there does not
/// mean the requested scan has completed.
fn finish_scan(view: &Entity<Disktree>, cx: &mut Window) {
    // Without a scan in flight the poller reports "stopped" at once, and the
    // wait would pass without having waited for anything.
    assert!(
        read(view, cx, |app| app.scan.is_some()),
        "no scan to finish"
    );
    let epoch = read(view, cx, |app| app.scan_epoch);
    for _ in 0..600 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        let running = update(view, cx, |app, cx| app.poll_scan_once(epoch, cx));
        if !running {
            let (error, tree) = read(view, cx, |app| {
                (app.scan_error.clone(), app.tree().is_some())
            });
            assert_eq!(error, None, "the scan failed");
            assert!(tree, "the scan landed without a tree");
            return;
        }
    }
    panic!("the scan never landed");
}

#[gpui_kit::test]
fn dragging_the_panel_edge_resizes_it_within_its_limits(
    cx: &mut TestAppContext,
) {
    use crate::state::{PANEL_MAX_REMS, PANEL_MIN_REMS, panel_width};
    use gpui_kit::{Modifiers, MouseButton};

    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    cx.simulate_resize(gpui_kit::size(px(1400.), px(900.)));
    draw(cx);
    let handle = cx.debug_bounds("panel-handle").expect("the panel is shown");
    let start = handle.center();
    let before = read(&view, cx, |app| app.panel_rems);
    assert!(
        (before - PANEL_MIN_REMS).abs() < 1e-6,
        "the panel starts at its narrowest"
    );

    // A drag starts on the first move and reports moves after it, as a real
    // pointer does in many small steps.
    let drag = |cx: &mut Window, from: Point<Pixels>, to: Point<Pixels>| {
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        for step in 1..=4 {
            let t = step as f32 / 4.0;
            let at = Point::new(from.x + (to.x - from.x) * t, to.y);
            cx.simulate_mouse_move(
                at,
                Some(MouseButton::Left),
                Modifiers::none(),
            );
        }
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        draw(cx);
    };

    // Wider: drag the edge 160 px to the left.
    let wider = Point::new(start.x - px(160.), start.y);
    drag(cx, start, wider);
    let after = read(&view, cx, |app| app.panel_rems);
    assert!(
        (after - before - 10.0).abs() < 0.5,
        "160 px is 10 rem: {before} -> {after}"
    );
    update(&view, cx, |app, _| app.reset_panel_width());
    assert!(
        (read(&view, cx, |app| app.panel_rems) - PANEL_MIN_REMS).abs() < 1e-6
    );

    // The limits, for any edge position: a minimum, a maximum, and never
    // so wide that the mosaic gets less room than the panel's own minimum.
    assert!((panel_width(1390., 1400., 16.) - PANEL_MIN_REMS).abs() < 1e-3);
    assert!((panel_width(0., 3000., 16.) - PANEL_MAX_REMS).abs() < 1e-3);
    let squeezed = panel_width(0., 800., 16.);
    assert!((squeezed - (800. / 16. - PANEL_MIN_REMS)).abs() < 1e-3);
    assert!((panel_width(0., 300., 16.) - PANEL_MIN_REMS).abs() < 1e-3);
}

#[gpui_kit::test]
fn widening_reuses_the_tree_it_has_and_reads_only_the_rest(
    cx: &mut TestAppContext,
) {
    use crate::state::Crumb;

    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let inner = temp.path().join("junk");
    let (view, cx) = view_over(&inner, cx);
    update(&view, cx, |app, _| {
        app.disk_root = Some(temp.path().to_path_buf());
        // Stale on purpose: the wider root, a folder, must reset it.
        app.file_table = true;
    });
    let before = read(&view, cx, |app| app.tree().map(|tree| tree.files));

    // The trail runs from the top of the filesystem — "/", or a drive such
    // as "C:\" — and the scanned root sits under its parents.
    let trail = read(&view, cx, Disktree::breadcrumbs);
    let top = temp.path().ancestors().last().expect("a top");
    assert_eq!(trail[0].0, top.display().to_string());
    assert!(
        trail.contains(&(
            temp.path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            Crumb::Above(temp.path().to_path_buf())
        ))
    );

    // Written after the first scan: a memoized subtree cannot see it.
    std::fs::write(inner.join("late.bin"), vec![0_u8; 4096]).expect("write");

    press(cx, "g");
    // The old tree stays on screen while the wider one is read.
    assert!(read(&view, cx, |app| app.tree().is_some()));
    finish_scan(&view, cx);
    assert_eq!(read(&view, cx, |app| app.root_path.clone()), temp.path());
    assert!(
        !read(&view, cx, |app| app.file_table),
        "the offer follows the root it widened to"
    );
    let (reused, rest, selected) = read(&view, cx, |app| {
        let tree = app.tree().expect("the wider tree");
        let junk = tree.child_named("junk").map(|node| node.files);
        let selected = app
            .selected
            .as_deref()
            .and_then(|crumbs| app.node_at(crumbs))
            .map(|node| node.name.to_string());
        (junk, tree.child_named("keep").is_some(), selected)
    });
    assert_eq!(reused, before, "junk was reused, not walked again");
    assert!(rest, "what is outside it was walked");
    // What was highlighted inside the folder left behind keeps the highlight;
    // the folder itself only takes it when nothing inside was picked.
    assert_eq!(selected.as_deref(), Some("blob.bin"), "the highlight stays");
}

#[gpui_kit::test]
fn enter_before_the_search_lands_applies_it_when_it_does(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    press(cx, "/");
    cx.simulate_input("blob");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    draw(cx);
    let (applied, count, open) = read(&view, cx, |app| {
        (
            app.filter_applied,
            app.matches.as_deref().map(|matches| matches.count),
            app.find_open,
        )
    });
    assert!(applied, "Enter was not lost to a search in flight");
    assert_eq!(count, Some(2));
    assert!(!open);
}

#[gpui_kit::test]
fn a_crumb_lists_its_siblings_and_jumps_sideways(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton};

    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    cx.simulate_resize(gpui_kit::size(px(1400.), px(900.)));
    draw(cx);
    // Into junk, so the trail ends in a crumb that has siblings.
    let junk = read(&view, cx, |app| {
        app.tree()
            .and_then(|tree| {
                tree.children.iter().position(|c| &*c.name == "junk")
            })
            .expect("junk")
    });
    update(&view, cx, |app, cx| app.go_to(vec![junk], cx));
    draw(cx);

    let last = read(&view, cx, |app| app.breadcrumbs().len() - 1);
    let chevron = cx
        .debug_bounds(Box::leak(format!("crumb-{last}-menu").into_boxed_str()))
        .expect("the current crumb has a menu");
    cx.simulate_click(chevron.center(), Modifiers::none());
    draw(cx);
    assert!(
        cx.debug_bounds("sibling-menu").is_some(),
        "the menu is drawn"
    );
    let (names, highlighted) = read(&view, cx, |app| {
        let menu = app.crumb_menu.clone().expect("open");
        let (rows, _) = app.siblings(&menu.parent);
        let names: Vec<String> =
            rows.iter().map(|row| row.name.clone()).collect();
        let highlighted = names_at(&names, menu.highlighted);
        (names, highlighted)
    });
    assert!(
        names.contains(&".cache".to_string())
            && names.contains(&"keep".to_string())
    );
    assert_eq!(highlighted, "junk", "it opens on where you are");

    // Walk to .cache by name, not by rank: it and junk are close in size.
    let target = names
        .iter()
        .position(|name| name == ".cache")
        .expect("listed");
    let here = names
        .iter()
        .position(|name| name == "junk")
        .expect("listed");
    let key = if target < here { "up" } else { "down" };
    for _ in 0..target.abs_diff(here) {
        press(cx, key);
    }
    press(cx, "enter");
    let (crumbs, open) = read(&view, cx, |app| {
        (app.crumbs.clone(), app.crumb_menu.is_some())
    });
    let cache = read(&view, cx, |app| {
        app.tree()
            .and_then(|tree| {
                tree.children.iter().position(|c| &*c.name == ".cache")
            })
            .expect(".cache")
    });
    assert_eq!(crumbs, vec![cache], "went sideways into .cache");
    assert!(!open);

    // A click outside closes it.
    let chevron = cx
        .debug_bounds(Box::leak(format!("crumb-{last}-menu").into_boxed_str()))
        .expect("menu chevron");
    cx.simulate_click(chevron.center(), Modifiers::none());
    draw(cx);
    assert!(read(&view, cx, |app| app.crumb_menu.is_some()));
    cx.simulate_mouse_down(
        gpui_kit::point(px(700.), px(600.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_up(
        gpui_kit::point(px(700.), px(600.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    draw(cx);
    assert!(read(&view, cx, |app| app.crumb_menu.is_none()));
}

fn names_at(names: &[String], index: usize) -> String {
    names.get(index).cloned().unwrap_or_default()
}

#[gpui_kit::test]
fn marking_a_directory_marks_everything_inside_it(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);
    let crumbs = |view: &Entity<Disktree>, cx: &mut Window, rel: &str| {
        let path = temp.path().join(rel);
        read(view, cx, |app| app.crumbs_for_path(&path)).expect(rel)
    };
    let junk = crumbs(&view, cx, "junk");
    let deeper = crumbs(&view, cx, "junk/deeper");

    // Marked inside first, then the directory around it: one mark remains,
    // and it covers the inner one.
    update(&view, cx, |app, cx| app.toggle_mark(&deeper, cx));
    update(&view, cx, |app, cx| app.toggle_mark(&junk, cx));
    let marks = read(&view, cx, |app| {
        app.marks
            .items()
            .iter()
            .map(|item| item.path.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(
        marks,
        vec![temp.path().join("junk")],
        "the inner mark is absorbed"
    );

    // Every tile inside it is drawn marked: the ones below the mark are
    // "covered", which paints the same fill and label.
    let mosaic = update(&view, cx, |app, _| app.prepare());
    let (inside, covered) = update(&view, cx, |app, _| {
        let tiles = app.layout().map(<[Tile]>::to_vec).unwrap_or_default();
        let inside: Vec<bool> = tiles
            .iter()
            .zip(&mosaic.tiles)
            .filter(|(tile, _)| {
                tile.crumbs().starts_with(&junk) && tile.crumbs() != junk
            })
            .map(|(_, deco)| deco.covered)
            .collect();
        (inside.len(), inside.iter().all(|covered| *covered))
    });
    assert!(inside >= 2, "blob.bin and deeper are drawn inside junk");
    assert!(covered, "every tile inside junk goes with it");

    // Marking something inside it is refused, and says why.
    update(&view, cx, |app, cx| app.toggle_mark(&deeper, cx));
    let (count, notice) = read(&view, cx, |app| {
        (
            app.marks.len(),
            app.notice.as_ref().map(|(text, _)| text.clone()),
        )
    });
    assert_eq!(count, 1);
    assert!(notice.is_some_and(|text| text.contains("会随已标记的")));

    // Unmarking the directory unmarks everything.
    update(&view, cx, |app, cx| app.toggle_mark(&junk, cx));
    assert!(read(&view, cx, |app| app.marks.is_empty()));
}

/// `<` and `>` retrace the directories visited, are disabled when there is
/// nowhere to go, and a fresh move ends what was ahead.
#[gpui_kit::test]
fn back_and_forward_retrace_where_you_have_been(cx: &mut TestAppContext) {
    use gpui_kit::Modifiers;

    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    cx.simulate_resize(gpui_kit::size(px(1400.), px(900.)));
    draw(cx);
    let can = |view: &Entity<Disktree>, cx: &Window| {
        read(view, cx, |app| (app.can_go_back(), app.can_go_forward()))
    };
    assert_eq!(can(&view, cx), (false, false), "nowhere to go yet");

    let (junk, deeper, keep) = update(&view, cx, |app, cx| {
        let junk = child_crumbs(app, &[], "junk");
        let deeper = child_crumbs(app, &junk, "deeper");
        let keep = child_crumbs(app, &[], "keep");
        app.select(Some(deeper.clone()), cx);
        app.descend(cx);
        (junk, deeper, keep)
    });
    draw(cx);
    assert_eq!(can(&view, cx), (true, false));

    // Hovering `<` shows the card for where it goes, as hovering a tile
    // does: here, the scanned root. It hangs below the button, never on it.
    let back = cx
        .debug_bounds("history-back")
        .expect("the button is drawn");
    cx.simulate_mouse_move(back.center(), None, Modifiers::none());
    draw(cx);
    let card = cx.debug_bounds("history-tip").expect("the card is shown");
    assert!(card.top() >= back.bottom(), "{card:?} covers {back:?}");
    assert_eq!(
        read(&view, cx, |app| app.history_target(true)),
        Some((0, Vec::new()))
    );

    let click = |cx: &mut Window, selector: &'static str| {
        let bounds = cx.debug_bounds(selector).expect("the button is drawn");
        cx.simulate_click(bounds.center(), Modifiers::none());
        draw(cx);
    };
    click(cx, "history-back");
    assert_eq!(
        read(&view, cx, |app| app.crumbs.clone()),
        Vec::<usize>::new()
    );
    assert_eq!(can(&view, cx), (false, true), "back at the start");

    click(cx, "history-forward");
    assert_eq!(read(&view, cx, |app| app.crumbs.clone()), deeper);
    assert_eq!(can(&view, cx), (true, false));

    // Up a level is a move of its own, and the keys retrace it too.
    press(cx, "backspace");
    assert_eq!(read(&view, cx, |app| app.crumbs.clone()), junk);
    press(cx, "alt-left");
    assert_eq!(read(&view, cx, |app| app.crumbs.clone()), deeper);
    press(cx, "alt-left");
    assert_eq!(
        read(&view, cx, |app| app.crumbs.clone()),
        Vec::<usize>::new()
    );
    press(cx, "alt-right");
    assert_eq!(read(&view, cx, |app| app.crumbs.clone()), deeper);

    // Going somewhere new from the middle of the history drops what was
    // ahead of it, as in a browser.
    press(cx, "alt-left");
    update(&view, cx, |app, cx| app.go_to(keep, cx));
    draw(cx);
    assert_eq!(can(&view, cx), (true, false), "the forward trail is gone");
    press(cx, "alt-left");
    assert_eq!(
        read(&view, cx, |app| app.crumbs.clone()),
        Vec::<usize>::new()
    );
}

/// Regression: children are ordered by the metric, so switching between
/// Size and Files reorders them. The directory on screen and the selection
/// are found again by path, rather than following their old positions into
/// a sibling.
#[gpui_kit::test]
fn switching_the_metric_keeps_the_directory_and_the_selection(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = tempfile::TempDir::new().expect("tempdir");
    let root = temp.path();
    // Largest by size, but fewest files: the two swap places.
    std::fs::create_dir_all(root.join("big")).expect("mkdir");
    std::fs::write(root.join("big/one.bin"), vec![b'x'; 500_000])
        .expect("write");
    std::fs::write(root.join("big/two.bin"), vec![b'x'; 1_000]).expect("write");
    for index in 0..5 {
        let file = root.join(format!("many/{index}.txt"));
        std::fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
        std::fs::write(&file, b"x").expect("write");
    }
    let (view, cx) = view_over(root, cx);
    draw(cx);

    update(&view, cx, |app, cx| {
        let big = child_crumbs(app, &[], "big");
        assert_eq!(big, vec![0], "largest first by size");
        app.go_to(big.clone(), cx);
        let one = child_crumbs(app, &big, "one.bin");
        app.select(Some(one), cx);
    });
    draw(cx);

    update(&view, cx, |app, cx| app.set_mode(2, cx));
    draw(cx);
    let (here, selected) = read(&view, cx, |app| {
        (
            app.current_path(),
            app.selected
                .as_deref()
                .and_then(|crumbs| app.path_at(crumbs)),
        )
    });
    assert_eq!(here, root.join("big"));
    assert_eq!(selected, Some(root.join("big/one.bin")));

    update(&view, cx, |app, cx| app.set_mode(1, cx));
    draw(cx);
    assert_eq!(read(&view, cx, Disktree::current_path), root.join("big"));
}

/// Escape stops a first scan. What the walk found so far is not shown as a
/// tree, a late result is ignored, and `r` starts over.
#[gpui_kit::test]
fn escape_cancels_the_first_scan_and_r_starts_it_again(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let root = temp.path().to_path_buf();
    let (view, cx) =
        cx.add_window_view(move |_, cx| Disktree::new(root, options(), 3, cx));
    let focus = view.read_with(cx, |app, _| app.focus.clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    draw(cx);
    let epoch = read(&view, cx, |app| app.scan_epoch);

    press(cx, "escape");
    let (scanning, cancelled) = read(&view, cx, |app| {
        (app.scan.is_some(), app.progress.cancelled)
    });
    assert!(!scanning, "the walk was dropped");
    assert!(cancelled, "the panel can say it stopped");
    std::thread::sleep(std::time::Duration::from_millis(50));
    let polling = update(&view, cx, |app, cx| app.poll_scan_once(epoch, cx));
    assert!(!polling, "the old poller stops");
    assert!(read(&view, cx, |app| app.tree().is_none()));
    draw(cx);

    press(cx, "r");
    finish_scan(&view, cx);
    assert!(read(&view, cx, |app| app.tree().is_some()));
}

/// `r` inside a directory walks that directory again, and the view stays on
/// it: the reader asks about the folder being looked at, not the whole disk.
/// The walk lands inside the tree on screen, so the scanned root and its
/// totals keep the questions they answered before.
#[gpui_kit::test]
fn r_rescans_the_directory_on_screen(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let root = temp.path().to_path_buf();
    let (view, cx) = view_over(&root, cx);
    draw(cx);
    update(&view, cx, |app, cx| {
        let junk = child_crumbs(app, &[], "junk");
        app.go_to(junk, cx);
    });
    draw(cx);
    assert_eq!(read(&view, cx, Disktree::current_path), root.join("junk"));
    let before = read(&view, cx, |app| app.tree().map(|tree| tree.bytes));

    std::fs::write(root.join("junk/later.txt"), vec![b'x'; 50_000])
        .expect("write");
    press(cx, "r");
    finish_scan(&view, cx);
    let (root_path, scan_root, here, names) = read(&view, cx, |app| {
        (
            app.root_path.clone(),
            app.scan_root.clone(),
            app.current_path(),
            app.current()
                .map(|node| {
                    node.children
                        .iter()
                        .map(|child| child.name.to_string())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
        )
    });
    assert_eq!(root_path, root, "the scanned root stays the drive it was");
    assert_eq!(scan_root, root, "the walk did not re-root on the folder");
    assert_eq!(here, root.join("junk"), "and the view stays in the folder");
    assert!(
        names.iter().any(|name| name == "later.txt"),
        "the folder was walked again: {names:?}"
    );
    let (after, here_bytes) = read(&view, cx, |app| {
        (
            app.tree().map(|tree| tree.bytes),
            app.current().map(|node| node.bytes),
        )
    });
    assert_eq!(
        after,
        before.map(|bytes| bytes + 50_000),
        "the whole tree's total counts the new file"
    );
    assert!(
        here_bytes.unwrap_or(0) < after.unwrap_or(0),
        "the folder's figure is not the whole tree's"
    );
    // The totals line reads the directory on screen, not the scanned root.
    let (shown_bytes, shown_files, _) = read(&view, cx, Disktree::totals);
    assert_eq!(shown_bytes, 350_000, "the line follows the folder");
    assert_eq!(shown_files, 3);
}

/// `shift-r` is the wide one: the whole scanned root is walked again and the
/// view goes back up to it, as `r` used to do.
#[gpui_kit::test]
fn shift_r_rescans_the_scanned_root(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let root = temp.path().to_path_buf();
    let (view, cx) = view_over(&root, cx);
    draw(cx);
    update(&view, cx, |app, cx| {
        let junk = child_crumbs(app, &[], "junk");
        app.go_to(junk, cx);
    });
    draw(cx);
    assert_eq!(read(&view, cx, Disktree::current_path), root.join("junk"));

    press(cx, "shift-r");
    finish_scan(&view, cx);
    let (scan_root, here) =
        read(&view, cx, |app| (app.scan_root.clone(), app.current_path()));
    assert_eq!(scan_root, root, "the scanned root is walked again");
    assert_eq!(here, root, "and the view goes back up to it");
}

/// Coming back to the window after something wrote into the folder on screen
/// walks that folder again, and the zoom and selection the reader had stay put.
#[gpui_kit::test]
fn coming_back_reloads_a_directory_that_changed(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let root = temp.path().to_path_buf();
    let (view, cx) = view_over(&root, cx);
    draw(cx);
    update(&view, cx, |app, cx| {
        let junk = child_crumbs(app, &[], "junk");
        app.go_to(junk, cx);
    });
    draw(cx);

    // Another program writes into the folder while disktree has no focus.
    std::fs::write(root.join("junk/later.txt"), vec![b'x'; 50_000])
        .expect("write");

    let zoom = View {
        scale: 2.0,
        origin_x: 10.0,
        origin_y: 20.0,
    };
    update(&view, cx, |app, cx| {
        app.view = zoom;
        let blob =
            child_crumbs(app, &child_crumbs(app, &[], "junk"), "blob.bin");
        app.select(Some(blob), cx);
        app.reload_if_changed(cx);
        assert!(app.scan.is_some(), "the folder is walked again");
    });
    finish_scan(&view, cx);

    let (here, view_now, names, root_path, crumbs, bytes, here_bytes, selected) =
        read(&view, cx, |app| {
            (
                app.current_path(),
                app.view,
                app.current()
                    .map(|node| {
                        node.children
                            .iter()
                            .map(|child| child.name.to_string())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default(),
                app.root_path.clone(),
                app.crumbs.len(),
                app.tree().map_or(0, |tree| tree.bytes),
                app.current().map_or(0, |node| node.bytes),
                app.selected
                    .as_deref()
                    .and_then(|crumbs| app.path_at(crumbs)),
            )
        });
    assert_eq!(here, root.join("junk"), "still in the folder it was in");
    assert!(
        names.iter().any(|name| name == "later.txt"),
        "the new file is in the tree: {names:?}"
    );
    assert_eq!(view_now, zoom, "the zoom the reader set is kept");
    assert_eq!(
        root_path, root,
        "the scanned root is not moved to the folder"
    );
    assert_eq!(crumbs, 1, "the folder still has the root above it");
    assert_eq!(
        bytes, 651_000,
        "the root's total counts the new file: {bytes}"
    );
    assert!(here_bytes < bytes, "the folder's figure is its own");
    assert_eq!(
        selected,
        Some(root.join("junk/blob.bin")),
        "the selection the reader had is put back, by path"
    );
}

/// The root's own crumb lists the folders beside it when a directory holds it:
/// they are not in the tree, so the names come from disk, and picking one makes
/// it the root.
#[gpui_kit::test]
fn the_root_crumb_lists_the_folders_beside_it(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = tempfile::TempDir::new().expect("tempdir");
    let parent = temp.path().to_path_buf();
    for name in ["alpha", "beta"] {
        std::fs::create_dir_all(parent.join(name)).expect("mkdir");
        std::fs::write(parent.join(name).join("x.txt"), b"x").expect("write");
    }
    // A file beside them is not a folder to switch to.
    std::fs::write(parent.join("readme.md"), b"x").expect("write");
    let root = parent.join("alpha");
    let (view, cx) = view_over(&root, cx);
    draw(cx);

    let (parent_seen, entries, current) = update(&view, cx, |app, cx| {
        app.open_root_menu(cx);
        let menu = app.root_menu.clone().expect("the menu opened");
        (
            menu.parent.clone(),
            menu.entries
                .iter()
                .map(|entry| entry.name.clone())
                .collect::<Vec<_>>(),
            menu.current,
        )
    });
    assert_eq!(parent_seen, parent, "the menu lists the holding directory");
    assert_eq!(entries, vec!["alpha", "beta"], "folders only, by name");
    assert_eq!(current, 0, "the root itself is the current row");

    update(&view, cx, |app, cx| app.choose_root(1, cx));
    let (root_now, scanning) =
        read(&view, cx, |app| (app.root_path.clone(), app.scan.is_some()));
    assert_eq!(root_now, parent.join("beta"), "the pick is the new root");
    assert!(scanning, "and it is walked");
    finish_scan(&view, cx);
}

/// Without a directory above it there is nothing to list: the root crumb of a
/// drive gets no ▾, and the menu refuses to open.
#[test]
fn a_drive_root_has_no_siblings_to_offer() {
    use std::path::Path;
    assert_eq!(crate::state::root_parent_of(Path::new("/")), None);
    let temp = fixture();
    assert_eq!(
        crate::state::root_parent_of(&temp.path().join("junk")),
        Some(temp.path()),
        "a folder inside another one does have a parent"
    );
}

/// Nothing changed while the window was away: no walk starts, so coming back
/// to an untouched window costs one `read_dir` and nothing else.
///
/// Apparent sizes here, so the assertion is about the names and the ages the
/// tree holds; the shipped build measures blocks, which this test does not
/// pretend to. [`coming_back_leaves_an_unchanged_directory_alone_by_default`]
/// covers that.
#[gpui_kit::test]
fn coming_back_leaves_an_unchanged_directory_alone(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let root = temp.path().to_path_buf();
    let (view, cx) = view_over(&root, cx);
    draw(cx);

    let (changed, scanning) = update(&view, cx, |app, cx| {
        app.reload_if_changed(cx);
        (app.listing_changed(), app.scan.is_some())
    });
    assert!(!changed, "the listing is the one the tree was drawn from");
    assert!(!scanning, "so nothing is walked");
}

/// The same, with the options the app actually ships: a file is stored as the
/// blocks it occupies and read back as its length, so no file is ever the size
/// the tree remembers — comparing those two numbers made every visit to the
/// window walk the directory again.
#[gpui_kit::test]
fn coming_back_leaves_an_unchanged_directory_alone_by_default(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let root = temp.path().to_path_buf();
    let (view, cx) = view_over_with(&root, ScanOptions::default(), cx);
    draw(cx);

    let (changed, scanning) = update(&view, cx, |app, cx| {
        app.reload_if_changed(cx);
        (app.listing_changed(), app.scan.is_some())
    });
    assert!(!changed, "an untouched level is the one the tree drew");
    assert!(!scanning, "so coming back costs one read_dir");
}

/// A file that appeared while the window was away is what the reload is for.
#[gpui_kit::test]
fn a_file_that_appeared_wakes_the_window(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let root = temp.path().to_path_buf();
    let (view, cx) = view_over_with(&root, ScanOptions::default(), cx);
    draw(cx);

    std::fs::write(root.join("新增.txt"), b"x").expect("write");
    let changed = update(&view, cx, |app, _| app.listing_changed());
    assert!(changed, "a new file is a change the reader can see");
}

/// A folder that appeared wakes the window, unless it is one the walk skips
/// on purpose: another volume, a cloud placeholder, a folder it cannot open.
/// This one is a plain folder of the reader's, the kind an undo brings back.
#[gpui_kit::test]
fn a_folder_that_appeared_wakes_the_window(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let root = temp.path().to_path_buf();
    let (view, cx) = view_over_with(&root, ScanOptions::default(), cx);
    draw(cx);

    std::fs::create_dir(root.join("新目录")).expect("mkdir");
    let changed = update(&view, cx, |app, _| app.listing_changed());
    assert!(changed, "a folder the reader made is a change");
}

/// A link is not a folder the walk would take, so it does not wake the window
/// on its own.
#[cfg(unix)]
#[gpui_kit::test]
fn a_link_that_appeared_waits_for_the_reader(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let root = temp.path().to_path_buf();
    let (view, cx) = view_over_with(&root, ScanOptions::default(), cx);
    draw(cx);

    std::fs::create_dir(root.join("别处")).expect("mkdir");
    std::os::unix::fs::symlink(root.join("别处"), root.join("链接"))
        .expect("symlink");
    let changed = update(&view, cx, |app, _| app.listing_changed());
    assert!(!changed, "a link is not a folder the walk descends into");
}

/// A file edited in place moves its write time, and that is the signal.
#[gpui_kit::test]
fn a_file_that_changed_wakes_the_window(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let root = temp.path().to_path_buf();
    // A file of the level on screen: the walk dates the files it lists, and
    // the root the fixture makes holds only folders.
    let probe = root.join("probe.txt");
    std::fs::write(&probe, b"one").expect("write");
    let (view, cx) = view_over_with(&root, ScanOptions::default(), cx);
    draw(cx);

    // The tree remembers whole seconds, so the rewrite has to land in a later
    // one to be a change at the resolution the comparison works at.
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    std::fs::write(&probe, b"two").expect("rewrite");
    let changed = update(&view, cx, |app, _| app.listing_changed());
    assert!(changed, "a rewritten file is a change");
}

/// Escape stops a widening scan and keeps the tree it started from.
#[gpui_kit::test]
fn escape_cancels_widening_and_keeps_the_tree_on_screen(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let inner = temp.path().join("junk");
    let (view, cx) = view_over(&inner, cx);
    update(&view, cx, |app, _| {
        app.disk_root = Some(temp.path().to_path_buf());
    });
    let before = read(&view, cx, |app| app.tree().map(|tree| tree.files));

    press(cx, "g");
    assert!(read(&view, cx, |app| app.scan.is_some()));
    press(cx, "escape");
    let (scanning, root, scan_root, files) = read(&view, cx, |app| {
        (
            app.scan.is_some(),
            app.root_path.clone(),
            app.scan_root.clone(),
            app.tree().map(|tree| tree.files),
        )
    });
    assert!(!scanning);
    assert_eq!(root, inner);
    assert_eq!(scan_root, inner, "the trail stops showing a widening");
    assert_eq!(files, before, "the tree on screen is unchanged");
}

/// The mouse's back and forward buttons retrace the same history as
/// alt-arrows and the header buttons, and only on the explore screen.
#[gpui_kit::test]
fn mouse_side_buttons_go_back_and_forward(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, NavigationDirection};

    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    cx.simulate_resize(gpui_kit::size(px(1400.), px(900.)));
    draw(cx);

    let (junk, deeper) = update(&view, cx, |app, cx| {
        let junk = child_crumbs(app, &[], "junk");
        let deeper = child_crumbs(app, &junk, "deeper");
        app.select(Some(junk.clone()), cx);
        app.descend(cx);
        app.select(Some(deeper.clone()), cx);
        app.descend(cx);
        (junk, deeper)
    });
    draw(cx);
    assert_eq!(read(&view, cx, |app| app.crumbs.clone()), deeper);

    // Over the mosaic, buttons 8 and 9 step the history, as alt-arrows do.
    let mosaic = cx.debug_bounds("treemap").expect("the mosaic is drawn");
    let at = mosaic.center();
    let press_button = |cx: &mut Window, button: MouseButton| {
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_mouse_down(at, button, Modifiers::none());
        cx.simulate_mouse_up(at, button, Modifiers::none());
        draw(cx);
    };
    press_button(cx, MouseButton::Navigate(NavigationDirection::Back));
    assert_eq!(read(&view, cx, |app| app.crumbs.clone()), junk);
    press_button(cx, MouseButton::Navigate(NavigationDirection::Forward));
    assert_eq!(read(&view, cx, |app| app.crumbs.clone()), deeper);

    // On the review screen the same press changes nothing: the marked list
    // is not somewhere the history can take you back to.
    update(&view, cx, |app, cx| app.toggle_mark(&junk, cx));
    press(cx, "c");
    assert_eq!(read(&view, cx, |app| app.screen), Screen::Review);
    press_button(cx, MouseButton::Navigate(NavigationDirection::Back));
    assert_eq!(read(&view, cx, |app| app.crumbs.clone()), deeper);
    assert_eq!(read(&view, cx, |app| app.screen), Screen::Review);
}

/// The restart as administrator reopens the same root and options: every
/// flag it writes is one the command line reads back.
#[test]
fn restart_arguments_parse_back_to_the_same_scan() {
    use disktree_core::tree::Metric;
    let temp = tempfile::TempDir::new().expect("tempdir");
    let root = temp.path().join("a folder");
    std::fs::create_dir(&root).expect("mkdir");
    let root = dunce::canonicalize(&root).expect("canonical root");
    let changed = ScanOptions {
        apparent_size: true,
        follow_links: true,
        include_hidden: false,
        one_filesystem: false,
        metric: Metric::Files,
        threads: disktree_core::scan_threads::ScanThreads {
            max_threads: 8,
            adaptive: true,
            retained_throughput: 0.85,
            system_cpu_limit: Some(0.70),
        },
        ..ScanOptions::default()
    };
    for (options, depth) in [(changed, 5), (ScanOptions::default(), 1)] {
        let args = crate::state::restart_args(&options, depth, &root);
        let parsed = crate::parse_args(args.into_iter()).expect("parses");
        assert_eq!(parsed.root, root);
        assert_eq!(parsed.depth, depth);
        let got = &parsed.options;
        assert_eq!(got.threads.max_threads, options.threads.max_threads);
        assert_eq!(got.threads.adaptive, options.threads.adaptive);
        assert!(
            (got.threads.retained_throughput
                - options.threads.retained_throughput)
                .abs()
                < f64::EPSILON
        );
        assert_eq!(
            got.threads.system_cpu_limit,
            options.threads.system_cpu_limit
        );
        assert_eq!(
            (
                got.apparent_size,
                got.follow_links,
                got.include_hidden,
                got.one_filesystem,
                got.metric,
            ),
            (
                options.apparent_size,
                options.follow_links,
                options.include_hidden,
                options.one_filesystem,
                options.metric,
            )
        );
    }
}

#[gpui_kit::test]
fn power_efficiency_menu_saves_without_discarding_the_tree(
    cx: &mut TestAppContext,
) {
    use crate::power::{self, PowerEfficiency as Power};
    use gpui_kit::Modifiers;

    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let config = tempfile::tempdir().expect("config");
    let path = config.path().join("power-efficiency");
    let (view, cx) = view_over(temp.path(), cx);
    cx.simulate_resize(gpui_kit::size(px(900.), px(600.)));
    update(&view, cx, |app, _| {
        app.power_settings_path = Some(path.clone());
        // Enough CPUs that every preset is offered, whatever runs the test.
        app.cpu_threads = 18;
    });
    let epoch = read(&view, cx, |app| app.scan_epoch);
    for preset in Power::ALL {
        draw(cx);
        let button = cx.debug_bounds("power-efficiency").expect("control");
        cx.simulate_click(button.center(), Modifiers::none());
        draw(cx);
        let choice = cx.debug_bounds(preset.key()).expect("preset");
        cx.simulate_click(choice.center(), Modifiers::none());
        draw(cx);
        assert_eq!(power::load(&path).expect("saved"), preset);
        read(&view, cx, |app| {
            assert_eq!(app.power_choice, Some(preset));
            assert_eq!(
                app.options.threads.max_threads,
                preset.threads(app.cpu_threads)
            );
            assert!(!app.options.threads.adaptive);
            assert!(app.power_menu.is_none());
            assert_eq!(app.scan_epoch, epoch);
            assert!(app.tree.is_some());
        });
    }
    // Persistence failure must not masquerade as a saved preference.
    update(&view, cx, |app, cx| {
        app.power_settings_path = Some(config.path().to_owned());
        app.set_power_efficiency(Power::Miser, cx);
    });
    assert!(read(&view, cx, |app| app
        .notice
        .as_ref()
        .is_some_and(|(message, _)| message.contains("保存失败"))));
    update(&view, cx, Disktree::start_scan);
    assert_eq!(read(&view, cx, |app| app.scan_epoch), epoch + 1);
}

#[gpui_kit::test]
fn the_power_menu_offers_only_what_the_cpus_can_tell_apart(
    cx: &mut TestAppContext,
) {
    use crate::power::PowerEfficiency as Power;
    use gpui_kit::Modifiers;

    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let config = tempfile::tempdir().expect("config");
    let (view, cx) = view_over(temp.path(), cx);
    cx.simulate_resize(gpui_kit::size(px(900.), px(600.)));
    update(&view, cx, |app, _| {
        app.power_settings_path = Some(config.path().join("power"));
        // Aggressive and Drain My Battery would both run four workers.
        app.cpu_threads = 4;
        app.power_choice = Some(Power::Balanced);
    });
    draw(cx);
    let toggle = cx.debug_bounds("power-efficiency").expect("control");
    cx.simulate_mouse_move(toggle.center(), None, Modifiers::none());
    cx.simulate_click(toggle.center(), Modifiers::none());
    draw(cx);
    assert_eq!(read(&view, cx, |app| app.power_menu), Some(1));

    // The pointer takes the highlight, and the check stays on what is saved.
    let miser = cx.debug_bounds(Power::Miser.key()).expect("row");
    cx.simulate_mouse_move(miser.center(), None, Modifiers::none());
    draw(cx);
    assert_eq!(read(&view, cx, |app| app.power_menu), Some(0));
    let balanced = cx.debug_bounds(Power::Balanced.key()).expect("row");
    let check = cx.debug_bounds("power-check").expect("check");
    assert!(balanced.contains(&check.center()), "check on {check:?}");

    // A disabled row ignores the click and leaves the menu to be dismissed.
    let drain = cx.debug_bounds(Power::DrainMyBattery.key()).expect("row");
    cx.simulate_click(drain.center(), Modifiers::none());
    draw(cx);
    read(&view, cx, |app| {
        assert_eq!(app.power_choice, Some(Power::Balanced));
        assert!(app.notice.is_none());
    });

    // The arrows step over what is not offered, and Enter chooses.
    update(&view, cx, |app, cx| {
        app.power_menu = None;
        app.toggle_power_menu(cx);
    });
    press(cx, "down");
    assert_eq!(read(&view, cx, |app| app.power_menu), Some(1));
    press(cx, "up");
    assert_eq!(read(&view, cx, |app| app.power_menu), Some(0));
    press(cx, "enter");
    read(&view, cx, |app| {
        assert_eq!(app.power_choice, Some(Power::Miser));
        assert_eq!(app.options.threads.max_threads, 2);
        assert!(app.power_menu.is_none());
    });

    // The button closes what it opened, rather than the press outside the
    // menu closing it only for the click to open it again.
    draw(cx);
    let toggle = cx.debug_bounds("power-efficiency").expect("control");
    cx.simulate_mouse_move(toggle.center(), None, Modifiers::none());
    cx.simulate_click(toggle.center(), Modifiers::none());
    draw(cx);
    assert!(read(&view, cx, |app| app.power_menu.is_some()));
    cx.simulate_click(toggle.center(), Modifiers::none());
    draw(cx);
    assert!(read(&view, cx, |app| app.power_menu.is_none()));
}

/// A directory that changed while the window stayed open is walked again
/// without being cleared first: the tree on screen stays drawn, so no
/// scanning panel takes over and nothing flashes.
#[gpui_kit::test]
fn a_reload_splices_instead_of_clearing(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let root = temp.path().to_path_buf();
    let (view, cx) = view_over_with(&root, ScanOptions::default(), cx);
    draw(cx);

    std::fs::write(root.join("新增.txt"), b"x").expect("write");
    let (tree_drawn, walking) = update(&view, cx, |app, cx| {
        app.reload_here(cx);
        (app.tree.is_some(), app.scan.is_some())
    });
    assert!(tree_drawn, "the tree stays on screen while the walk runs");
    assert!(walking, "and that walk is the one that lands in it");

    // The root is spliced too, not cleared: a change noticed at the root of
    // the scan is the same silent catch-up.
    let (tree_drawn, walking) = update(&view, cx, |app, cx| {
        app.crumbs.clear();
        app.splice_here(cx);
        (app.tree.is_some(), app.scan.is_some())
    });
    assert!(tree_drawn, "the root stays drawn as well");
    assert!(walking, "and is walked in place");
}

/// A watch on a real directory reports a file made in it, once the events
/// have settled: this is what makes the window follow Explorer.
#[test]
fn a_watch_notices_a_file_made_beside_it() {
    let temp = fixture();
    let watch = crate::watch::LayerWatch::start(temp.path()).expect("a watch");
    std::fs::write(temp.path().join("新增.txt"), b"x").expect("write");

    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if watch.take_if_settled() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("the watch did not report a file made beside it");
}

// ── 逐级下钻与中键平移 ─────────────────────────────────────────────────

/// A chain of single-child directories, one per notch: `a/b/c/d`, with a leaf
/// at the bottom so the last one is not empty.
fn chain() -> tempfile::TempDir {
    let temp = tempfile::TempDir::new().expect("tempdir");
    let bottom = temp.path().join("a/b/c/d");
    std::fs::create_dir_all(&bottom).expect("mkdir");
    std::fs::write(bottom.join("leaf.bin"), vec![b'x'; 1_000]).expect("write");
    temp
}

/// The middle of the mosaic, where the tests below point.
fn middle(view: &Entity<Disktree>, cx: &Window) -> Point<Pixels> {
    read(view, cx, |app| {
        let size = app.treemap_size.get();
        Point::new(size.width / 2.0, size.height / 2.0)
    })
}

/// One notch up, the way the wheel sends it.
fn notch_up(view: &Entity<Disktree>, cx: &mut Window, at: Point<Pixels>) {
    update(view, cx, |app, cx| {
        app.zoom_at(at.x.as_f32(), at.y.as_f32(), 1.25, true, cx);
    });
}

/// Clicking a deep tile and then zooming walks the path down to it, one level
/// per notch — a, b, c, d for four notches — instead of magnifying the small
/// tile first and only then going inside.
#[gpui_kit::test]
fn zooming_on_the_selected_tile_walks_down_to_it(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = chain();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);
    let at = middle(&view, cx);

    let selected = vec![0usize, 0, 0, 0];
    update(&view, cx, |app, cx| {
        app.select_by_click(Some(selected.clone()), cx);
    });

    for depth in 1..=4_usize {
        notch_up(&view, cx, at);
        let (crumbs, highlighted) =
            read(&view, cx, |app| (app.crumbs.clone(), app.selected.clone()));
        assert_eq!(crumbs, selected[..depth].to_vec(), "after {depth} notches");
        assert_eq!(
            highlighted,
            Some(selected.clone()),
            "the tile the reader clicked stays selected"
        );
    }

    // At the tile itself nothing is further down, so the wheel magnifies.
    notch_up(&view, cx, at);
    assert_eq!(read(&view, cx, |app| app.crumbs.clone()), selected);
    assert!(read(&view, cx, |app| app.view.scale) > 1.0);
}

/// A file has nothing inside: the walk stops in the directory that holds it
/// and the wheel goes back to magnifying.
#[gpui_kit::test]
fn zooming_stops_where_the_selection_is_a_file(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = tempfile::TempDir::new().expect("tempdir");
    let holder = temp.path().join("a/b/c");
    std::fs::create_dir_all(&holder).expect("mkdir");
    std::fs::write(holder.join("leaf.bin"), vec![b'x'; 1_000]).expect("write");
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);
    let at = middle(&view, cx);

    let file = vec![0usize, 0, 0, 0];
    update(&view, cx, |app, cx| app.select_by_click(Some(file), cx));

    for _ in 0..3 {
        notch_up(&view, cx, at);
    }
    assert_eq!(read(&view, cx, |app| app.crumbs.clone()), vec![0, 0, 0]);

    notch_up(&view, cx, at);
    assert_eq!(
        read(&view, cx, |app| app.crumbs.clone()),
        vec![0, 0, 0],
        "a file is not a level to enter"
    );
    assert!(read(&view, cx, |app| app.view.scale) > 1.0);
}

/// Scrolling back out of the levels the wheel came down keeps the tile the
/// reader picked in hand: turn around mid-walk and the other direction picks
/// the walk back up where it stopped instead of stranding them.
#[gpui_kit::test]
fn scrolling_back_keeps_the_target_in_hand(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = chain();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);
    let at = middle(&view, cx);

    let deep = vec![0usize, 0, 0, 0];
    update(&view, cx, |app, cx| {
        app.select_by_click(Some(deep.clone()), cx);
    });
    notch_up(&view, cx, at);
    notch_up(&view, cx, at);
    assert_eq!(read(&view, cx, |app| app.crumbs.clone()), vec![0usize, 0]);

    // Back out one level: the walked-into directory is left, the clicked
    // tile stays selected and stays the target.
    update(&view, cx, |app, cx| {
        app.zoom_at(at.x.as_f32(), at.y.as_f32(), 1.0 / 1.25, true, cx);
    });
    assert_eq!(read(&view, cx, |app| app.crumbs.clone()), vec![0usize]);
    assert_eq!(
        read(&view, cx, |app| app.selected.clone()),
        Some(deep.clone())
    );

    // Turning around again resumes the walk from here.
    for _ in 0..3 {
        notch_up(&view, cx, at);
    }
    assert_eq!(read(&view, cx, |app| app.crumbs.clone()), deep);
}
/// A widening rescan renumbers the whole tree, so the walk holds its target
/// as a path, not as crumbs: backing all the way out to a drive and waiting
/// for the scan keeps the clicked folder selected, and the wheel then walks
/// back to it one level per notch.
#[gpui_kit::test]
fn a_widening_rescan_keeps_the_walk_target(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = tempfile::TempDir::new().expect("tempdir");
    let bottom = temp.path().join("drive/a/b/c/d");
    std::fs::create_dir_all(&bottom).expect("mkdir");
    std::fs::write(bottom.join("leaf.bin"), vec![b'x'; 1_000]).expect("write");

    let (view, cx) = view_over(&temp.path().join("drive/a/b/c"), cx);
    draw(cx);
    let at = middle(&view, cx);

    // Things inside the scanned root only: `d`, which is index 0.
    update(&view, cx, |app, cx| {
        app.select_by_click(Some(vec![0usize]), cx);
    });

    // The wheel out at the bottom widens the scan to the drive.
    update(&view, cx, |app, cx| {
        app.widen_to(temp.path().join("drive"), cx);
    });
    finish_scan(&view, cx);
    draw(cx);

    let selected = read(&view, cx, |app| {
        app.selected.clone().and_then(|crumbs| {
            app.node_at(&crumbs).map(|node| node.name.to_string())
        })
    });
    assert_eq!(
        selected.as_deref(),
        Some("d"),
        "the clicked folder stays selected across the rescan"
    );

    for (step, name) in ["a", "b", "c", "d"].into_iter().enumerate() {
        notch_up(&view, cx, at);
        let (depth, reached) = read(&view, cx, |app| {
            let crumbs = app.crumbs.clone();
            (
                crumbs.len(),
                app.node_at(&crumbs).map(|node| node.name.to_string()),
            )
        });
        assert_eq!(depth, step + 1, "one level per notch, into {name}");
        assert_eq!(reached.as_deref(), Some(name));
    }
}
/// A selection made some other way — restored, or picked by the keyboard —
/// does not arm the walk: only a click on the tile does, so an opened window
/// does not start descending on its own.
#[gpui_kit::test]
fn a_selection_made_without_a_click_does_not_walk(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = chain();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);
    let at = middle(&view, cx);

    let deep = vec![0usize, 0, 0, 0];
    update(&view, cx, |app, cx| app.select(Some(deep.clone()), cx));
    notch_up(&view, cx, at);

    // The pointer still decides here, one level a notch: `a`, not the
    // four-level path the selection points at.
    assert_eq!(read(&view, cx, |app| app.crumbs.clone()), vec![0usize]);
}

/// A directory too small to ever fill the viewport still enters within a few
/// notches: the cap, not the fit, decides how far the wheel magnifies.
#[gpui_kit::test]
fn a_small_directory_enters_within_the_cap(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = tempfile::TempDir::new().expect("tempdir");
    std::fs::write(temp.path().join("big.bin"), vec![b'x'; 2_000_000])
        .expect("write");
    std::fs::create_dir_all(temp.path().join("small")).expect("mkdir");
    std::fs::write(temp.path().join("small/leaf.bin"), vec![b'x'; 20_000])
        .expect("write");
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    let small = temp.path().join("small");
    // Viewport coordinates, the ones `zoom_at` takes: no window origin here.
    let at = update(&view, cx, |app, _| {
        let tiles = app.layout().map(<[Tile]>::to_vec).unwrap_or_default();
        let tile = tiles
            .iter()
            .find(|tile| {
                app.path_at(tile.crumbs()).as_deref() == Some(small.as_path())
            })
            .expect("the small directory is drawn");
        let screen = app.view.project(tile.rect);
        Point::new(px(screen.x + screen.w / 2.0), px(screen.y + screen.h / 2.0))
    });

    let mut notches = 0;
    while notches < 8 {
        notch_up(&view, cx, at);
        notches += 1;
        if !read(&view, cx, |app| app.crumbs.is_empty()) {
            break;
        }
    }
    assert!(notches <= 6, "took {notches} notches to enter");
}

/// The middle button pans while held and moved, and marks when tapped: the
/// two are told apart by how far the press travelled, not by a mode.
#[gpui_kit::test]
fn a_middle_drag_pans_and_a_middle_tap_marks(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);
    let at = middle(&view, cx);
    // Mouse events arrive in window coordinates; `zoom_at` takes viewport ones.
    let on_window = read(&view, cx, |app| {
        let origin = app.treemap_origin.get();
        Point::new(origin.x + at.x, origin.y + at.y)
    });

    // Magnify first: at 1× there is nothing to pan into.
    update(&view, cx, |app, cx| {
        app.zoom_at(at.x.as_f32(), at.y.as_f32(), 2.0, false, cx);
    });
    let before = read(&view, cx, |app| (app.view.origin_x, app.view.origin_y));

    let down = gpui_kit::MouseDownEvent {
        button: gpui_kit::MouseButton::Middle,
        position: on_window,
        modifiers: gpui_kit::Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    };
    update(&view, cx, |app, cx| app.on_mouse_down(&down, cx));
    assert_eq!(
        read(&view, cx, |app| app.marks.items().len()),
        0,
        "a press marks nothing until it is released"
    );

    let dragged = gpui_kit::MouseMoveEvent {
        position: Point::new(on_window.x - px(120.0), on_window.y - px(60.0)),
        pressed_button: Some(gpui_kit::MouseButton::Middle),
        modifiers: gpui_kit::Modifiers::none(),
    };
    update(&view, cx, |app, cx| app.on_mouse_move(&dragged, cx));
    let after = read(&view, cx, |app| (app.view.origin_x, app.view.origin_y));
    assert!(
        after.0 > before.0 && after.1 > before.1,
        "dragging up and left moves the view down and right: {before:?} → {after:?}"
    );

    let released = gpui_kit::MouseUpEvent {
        button: gpui_kit::MouseButton::Middle,
        position: dragged.position,
        modifiers: gpui_kit::Modifiers::none(),
        click_count: 1,
    };
    update(&view, cx, |app, cx| app.on_mouse_up(&released, cx));
    assert_eq!(
        read(&view, cx, |app| app.marks.items().len()),
        0,
        "a drag is not a mark"
    );

    // A tap: down and up in the same place, which marks the tile under it.
    let tap = gpui_kit::MouseDownEvent {
        position: on_window,
        ..down
    };
    update(&view, cx, |app, cx| app.on_mouse_down(&tap, cx));
    let lifted = gpui_kit::MouseUpEvent {
        position: on_window,
        ..released
    };
    update(&view, cx, |app, cx| app.on_mouse_up(&lifted, cx));
    assert_eq!(
        read(&view, cx, |app| app.marks.items().len()),
        1,
        "a middle click still marks"
    );
}

/// Opening a folder highlights its biggest file; the wheel out widens the
/// scan to the folder that holds it, and the wheel back in enters that folder
/// again — the highlight stays on the file the whole way. What the reader
/// hit was the highlight turning into the folder's own name.
#[gpui_kit::test]
fn scrolling_out_and_back_in_keeps_the_highlighted_file(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = tempfile::TempDir::new().expect("tempdir");
    let data = temp.path().join("data");
    std::fs::create_dir_all(&data).expect("mkdir");
    std::fs::write(data.join("img001.txt"), vec![b'x'; 20_000]).expect("write");
    std::fs::write(data.join("img002.txt"), vec![b'x'; 5_000]).expect("write");
    std::fs::create_dir_all(temp.path().join("other")).expect("mkdir");
    std::fs::write(temp.path().join("other/leaf.bin"), vec![b'x'; 30_000])
        .expect("write");

    let (view, cx) = view_over(&data, cx);
    draw(cx);

    let img = update(&view, cx, |app, _| {
        app.node_at(&app.crumbs.clone())
            .and_then(|node| {
                node.children.iter().position(|c| &*c.name == "img001.txt")
            })
            .map(|index| vec![index])
    })
    .expect("the file is there");
    update(&view, cx, |app, cx| app.select(Some(img.clone()), cx));

    // Back a notch at the bottom of the zoom: the scan widens to `temp`.
    let at = middle(&view, cx);
    update(&view, cx, |app, cx| {
        app.zoom_at(at.x.as_f32(), at.y.as_f32(), 1.0 / 1.25, true, cx);
    });
    finish_scan(&view, cx);
    draw(cx);

    let selected = |view: &Entity<Disktree>, cx: &Window| {
        read(view, cx, |app| {
            app.selected.clone().and_then(|crumbs| {
                app.node_at(&crumbs).map(|n| n.name.to_string())
            })
        })
    };
    assert_eq!(
        selected(&view, cx).as_deref(),
        Some("img001.txt"),
        "scrolling out keeps the highlighted file, not the folder left behind"
    );

    // In a notch, over the folder itself.
    let over_data = update(&view, cx, |app, _| {
        let crumbs = app.crumbs_for_path(&data)?;
        let rect = app.tile_rect(&crumbs)?;
        let screen = app.view.project(rect);
        Some(Point::new(
            px(screen.x + screen.w / 2.0),
            px(screen.y + screen.h / 2.0),
        ))
    })
    .expect("the folder is drawn");
    notch_up(&view, cx, over_data);

    assert_eq!(
        read(&view, cx, |app| app.crumbs_for_path(&data)),
        Some(read(&view, cx, |app| app.crumbs.clone())),
        "the wheel went back into the folder"
    );
    assert_eq!(
        selected(&view, cx).as_deref(),
        Some("img001.txt"),
        "and the file inside it is still the highlight"
    );
}
/// The plain wheel only magnifies now; ctrl and the wheel are what move a
/// level, so the view stays under the reader's hand and walking has a key of
/// its own.
#[gpui_kit::test]
fn the_plain_wheel_only_magnifies_and_ctrl_walks_a_level(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = chain();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);
    let at = middle(&view, cx);

    for _ in 0..3 {
        update(&view, cx, |app, cx| {
            app.zoom_at(at.x.as_f32(), at.y.as_f32(), 1.25, false, cx);
        });
    }
    assert!(
        read(&view, cx, |app| app.crumbs.is_empty()),
        "a plain notch stays outside the directories"
    );
    assert!(
        read(&view, cx, |app| app.view.scale) > 1.0,
        "and it does magnify"
    );

    update(&view, cx, |app, cx| {
        app.step_in(at.x.as_f32(), at.y.as_f32(), cx);
    });
    assert_eq!(
        read(&view, cx, |app| app.crumbs.len()),
        1,
        "ctrl and a notch in go one level in"
    );

    update(&view, cx, Disktree::step_out);

    assert!(
        read(&view, cx, |app| app.crumbs.is_empty()),
        "ctrl and a notch out come back one level"
    );
}

/// Ctrl and the wheel go by what is under the pointer, not by what was
/// clicked before: moving onto another folder enters that folder instead.
#[gpui_kit::test]
fn ctrl_wheel_enters_the_hovered_directory_not_the_selected_one(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = tempfile::TempDir::new().expect("tempdir");
    let alpha = temp.path().join("alpha");
    let beta = temp.path().join("beta");
    std::fs::create_dir_all(&alpha).expect("mkdir");
    std::fs::create_dir_all(&beta).expect("mkdir");
    std::fs::write(alpha.join("data.bin"), vec![b'x'; 60_000]).expect("write");
    std::fs::write(beta.join("leaf.bin"), vec![b'x'; 30_000]).expect("write");
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    let alpha_crumbs = read(&view, cx, |app| app.crumbs_for_path(&alpha))
        .expect("alpha is drawn");
    update(&view, cx, |app, cx| {
        app.select_by_click(Some(alpha_crumbs.clone()), cx);
    });
    let over_beta = update(&view, cx, |app, _| {
        let crumbs = app.crumbs_for_path(&beta)?;
        let rect = app.tile_rect(&crumbs)?;
        let screen = app.view.project(rect);
        Some(Point::new(
            px(screen.x + screen.w / 2.0),
            px(screen.y + screen.h / 2.0),
        ))
    })
    .expect("beta is drawn");
    update(&view, cx, |app, cx| {
        app.step_in(over_beta.x.as_f32(), over_beta.y.as_f32(), cx);
    });

    let expected = read(&view, cx, |app| app.crumbs_for_path(&beta));
    assert_eq!(
        read(&view, cx, |app| app.crumbs.clone()),
        expected.expect("beta is still in the tree"),
        "ctrl and a notch in entered the folder under the pointer"
    );
}

/// Backing out and turning round follows the pointer too: the folder left
/// behind is not remembered as the next target.
#[gpui_kit::test]
fn ctrl_wheel_out_then_in_follows_the_pointer(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = tempfile::TempDir::new().expect("tempdir");
    let alpha = temp.path().join("alpha");
    let beta = temp.path().join("beta");
    std::fs::create_dir_all(&alpha).expect("mkdir");
    std::fs::create_dir_all(&beta).expect("mkdir");
    std::fs::write(alpha.join("data.bin"), vec![b'x'; 60_000]).expect("write");
    std::fs::write(beta.join("leaf.bin"), vec![b'x'; 30_000]).expect("write");
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    let center_of = |view: &Entity<Disktree>, cx: &mut Window, path: &Path| {
        update(view, cx, |app, _| {
            let crumbs = app.crumbs_for_path(path)?;
            let rect = app.tile_rect(&crumbs)?;
            let screen = app.view.project(rect);
            Some(Point::new(
                px(screen.x + screen.w / 2.0),
                px(screen.y + screen.h / 2.0),
            ))
        })
        .unwrap_or_else(|| panic!("{} is drawn", path.display()))
    };
    let over_alpha = center_of(&view, cx, &alpha);
    update(&view, cx, |app, cx| {
        app.step_in(over_alpha.x.as_f32(), over_alpha.y.as_f32(), cx);
    });
    assert_eq!(
        read(&view, cx, |app| app.crumbs_for_path(&alpha)),
        Some(read(&view, cx, |app| app.crumbs.clone())),
        "first notch enters alpha"
    );
    draw(cx);

    update(&view, cx, Disktree::step_out);
    assert!(
        read(&view, cx, |app| app.crumbs.is_empty()),
        "second notch backs out to the root"
    );
    draw(cx);

    let over_beta = center_of(&view, cx, &beta);
    update(&view, cx, |app, cx| {
        app.step_in(over_beta.x.as_f32(), over_beta.y.as_f32(), cx);
    });
    assert_eq!(
        read(&view, cx, |app| app.crumbs_for_path(&beta)),
        Some(read(&view, cx, |app| app.crumbs.clone())),
        "turning around enters the folder under the pointer instead of alpha"
    );
}

/// Nothing enterable under the pointer means no move, even when a folder is
/// selected: the selection stays for the sidebar but does not steer the wheel.
#[gpui_kit::test]
fn ctrl_wheel_does_nothing_without_a_directory_under_the_pointer(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = tempfile::TempDir::new().expect("tempdir");
    let alpha = temp.path().join("alpha");
    let top_file = temp.path().join("top.bin");
    std::fs::create_dir_all(&alpha).expect("mkdir");
    std::fs::write(alpha.join("data.bin"), vec![b'x'; 60_000]).expect("write");
    std::fs::write(&top_file, vec![b'x'; 20_000]).expect("write");
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    let alpha_crumbs = read(&view, cx, |app| app.crumbs_for_path(&alpha))
        .expect("alpha is drawn");
    update(&view, cx, |app, cx| {
        app.select_by_click(Some(alpha_crumbs.clone()), cx);
    });
    let over_file = update(&view, cx, |app, _| {
        let crumbs = app.crumbs_for_path(&top_file)?;
        let rect = app.tile_rect(&crumbs)?;
        let screen = app.view.project(rect);
        Some(Point::new(
            px(screen.x + screen.w / 2.0),
            px(screen.y + screen.h / 2.0),
        ))
    })
    .expect("top.bin is drawn");

    update(&view, cx, |app, cx| {
        app.step_in(over_file.x.as_f32(), over_file.y.as_f32(), cx);
    });
    assert!(
        read(&view, cx, |app| app.crumbs.is_empty()),
        "a file under the pointer has no level to enter"
    );
    assert_eq!(
        read(&view, cx, |app| app.selected.clone()),
        Some(alpha_crumbs),
        "and the wheel did not fall back to the selected folder"
    );

    update(&view, cx, |app, cx| {
        app.step_in(-40.0, -40.0, cx);
    });
    assert!(
        read(&view, cx, |app| app.crumbs.is_empty()),
        "outside the mosaic there is nothing to enter either"
    );
}
/// Backing out of a folder twice and turning round goes back into the folder
/// that was left behind, not into whatever the pointer happens to sit over:
/// out and in are each other's inverse. The reader hit the opposite — two
/// notches out, two in, and the scan landed in a sibling branch.
#[gpui_kit::test]
fn turning_round_after_backing_out_enters_the_folder_left_behind(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = tempfile::TempDir::new().expect("tempdir");
    let data = temp.path().join("cases/many/data");
    std::fs::create_dir_all(&data).expect("mkdir");
    std::fs::write(data.join("img001.txt"), vec![b'x'; 20_000]).expect("write");
    let sibling = temp.path().join("cases/other");
    std::fs::create_dir_all(&sibling).expect("mkdir");
    std::fs::write(sibling.join("leaf.bin"), vec![b'x'; 60_000])
        .expect("write");

    let (view, cx) = view_over(&data, cx);
    draw(cx);
    let at = middle(&view, cx);
    for _ in 0..2 {
        update(&view, cx, |app, cx| {
            app.zoom_at(at.x.as_f32(), at.y.as_f32(), 1.0 / 1.25, true, cx);
        });
        finish_scan(&view, cx);
        draw(cx);
    }
    assert_eq!(
        read(&view, cx, |app| app.root_path.clone()),
        temp.path().join("cases"),
        "two notches out land on cases"
    );

    // The pointer sits over the sibling branch, not over the folder left.
    let over_sibling = update(&view, cx, |app, _| {
        let crumbs = app.crumbs_for_path(&sibling)?;
        let rect = app.tile_rect(&crumbs)?;
        let screen = app.view.project(rect);
        Some(Point::new(
            px(screen.x + screen.w / 2.0),
            px(screen.y + screen.h / 2.0),
        ))
    })
    .expect("the sibling is drawn");
    notch_up(&view, cx, over_sibling);

    let many = temp.path().join("cases/many");
    let expected = read(&view, cx, |app| app.crumbs_for_path(&many));
    assert_eq!(
        Some(read(&view, cx, |app| app.crumbs.clone())),
        expected,
        "the notch went back into the folder that was left behind"
    );
    assert_eq!(
        read(&view, cx, |app| app.crumbs_for_path(&app.current_path())),
        expected,
        "and that folder is the one on screen"
    );
    assert_eq!(
        read(&view, cx, |app| {
            app.selected.clone().and_then(|crumbs| {
                app.node_at(&crumbs).map(|n| n.name.to_string())
            })
        })
        .as_deref(),
        Some("img001.txt"),
        "and the highlight never moved"
    );
}
/// Backing out to the root and turning round goes back in one level at a
/// time, into the folder the click came from — not into whatever the index
/// happens to point at once the tree has been renumbered.
#[gpui_kit::test]
fn backing_out_to_the_root_then_going_in_walks_the_path_again(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = tempfile::TempDir::new().expect("tempdir");
    let deep = temp.path().join("one/two/three/four");
    std::fs::create_dir_all(&deep).expect("mkdir");
    std::fs::write(deep.join("leaf.bin"), vec![b'x'; 1_000]).expect("write");
    // Siblings, so the path's indices are not trivially 0 all the way down.
    std::fs::create_dir_all(temp.path().join("alpha")).expect("mkdir");
    std::fs::write(temp.path().join("alpha/big.bin"), vec![b'x'; 40_000])
        .expect("write");
    std::fs::write(temp.path().join("zzz.bin"), vec![b'x'; 5_000])
        .expect("write");

    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);
    let at = middle(&view, cx);

    let four = update(&view, cx, |app, _| app.crumbs_for_path(&deep));
    let four = four.expect("the chain is scanned");
    update(&view, cx, |app, cx| {
        app.select_by_click(Some(four.clone()), cx);
    });

    let name_at_root = |view: &Entity<Disktree>, cx: &Window| {
        read(view, cx, |app| {
            let crumbs = app.crumbs.clone();
            (
                crumbs.len(),
                app.node_at(&crumbs).map(|node| node.name.to_string()),
            )
        })
    };

    notch_up(&view, cx, at);
    assert_eq!(name_at_root(&view, cx), (1, Some("one".to_owned())));
    notch_up(&view, cx, at);
    assert_eq!(name_at_root(&view, cx), (2, Some("two".to_owned())));

    // Two notches back out at the bottom of the zoom: the root again.
    for _ in 0..2 {
        update(&view, cx, |app, cx| {
            app.zoom_at(at.x.as_f32(), at.y.as_f32(), 1.0 / 1.25, true, cx);
        });
    }
    assert_eq!(name_at_root(&view, cx).0, 0, "back at the root");

    for (step, name) in ["one", "two", "three", "four"].into_iter().enumerate()
    {
        notch_up(&view, cx, at);
        let (depth, reached) = name_at_root(&view, cx);
        assert_eq!(depth, step + 1, "one level per notch, into {name}");
        assert_eq!(reached.as_deref(), Some(name));
    }
}

/// A directory whose entries disagree on every field the sort offers, so
/// each key and direction puts them in a different order.
///
/// `pack` holds five one-byte files stamped 500 s in: the smallest by size,
/// first by file count, and fourth by time.
fn sorting_fixture() -> tempfile::TempDir {
    use std::time::{Duration, UNIX_EPOCH};

    let temp = tempfile::TempDir::new().expect("tempdir");
    let base = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let stamp = |path: &Path, seconds: u64| {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open");
        file.set_modified(base + Duration::from_secs(seconds))
            .expect("mtime");
    };
    for (name, bytes, seconds) in [
        ("alpha.bin", 100, 3_000),
        ("bravo.bin", 200, 1_000),
        ("mike.bin", 300, 0),
        ("zulu.bin", 400, 2_000),
    ] {
        let path = temp.path().join(name);
        std::fs::write(&path, vec![b'x'; bytes]).expect("write");
        stamp(&path, seconds);
    }
    let pack = temp.path().join("pack");
    std::fs::create_dir_all(&pack).expect("mkdir");
    for index in 0..5 {
        let path = pack.join(format!("tiny-{index}.bin"));
        std::fs::write(&path, b"x").expect("write");
        stamp(&path, 500);
    }
    temp
}

/// The sibling list takes the chosen field and end; out of the box it is
/// the largest first, as it was before there was a choice.
#[gpui_kit::test]
fn the_sibling_list_takes_the_chosen_sort_key_and_direction(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_omarchy::init);
    let temp = sorting_fixture();
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    let names = |view: &Entity<Disktree>, cx: &Window| -> Vec<String> {
        read(view, cx, |app| {
            app.siblings(&[])
                .0
                .into_iter()
                .map(|row| row.name)
                .collect()
        })
    };
    assert_eq!(
        names(&view, cx),
        ["zulu.bin", "mike.bin", "bravo.bin", "alpha.bin", "pack"],
        "largest first out of the box"
    );

    let cases: [(SortKey, bool, [&str; 5]); 8] = [
        (
            SortKey::Name,
            false,
            ["alpha.bin", "bravo.bin", "mike.bin", "pack", "zulu.bin"],
        ),
        (
            SortKey::Name,
            true,
            ["zulu.bin", "pack", "mike.bin", "bravo.bin", "alpha.bin"],
        ),
        (
            SortKey::Bytes,
            true,
            ["zulu.bin", "mike.bin", "bravo.bin", "alpha.bin", "pack"],
        ),
        (
            SortKey::Bytes,
            false,
            ["pack", "alpha.bin", "bravo.bin", "mike.bin", "zulu.bin"],
        ),
        (
            SortKey::Files,
            true,
            ["pack", "alpha.bin", "bravo.bin", "mike.bin", "zulu.bin"],
        ),
        (
            SortKey::Files,
            false,
            ["alpha.bin", "bravo.bin", "mike.bin", "zulu.bin", "pack"],
        ),
        (
            SortKey::Modified,
            true,
            ["alpha.bin", "zulu.bin", "bravo.bin", "pack", "mike.bin"],
        ),
        (
            SortKey::Modified,
            false,
            ["mike.bin", "pack", "bravo.bin", "zulu.bin", "alpha.bin"],
        ),
    ];
    for (key, desc, expected) in cases {
        update(&view, cx, |app, _| {
            app.sort = Sort { key, desc };
        });
        assert_eq!(names(&view, cx), expected, "{key:?} desc={desc}");
    }
}

/// Tab and Shift+Tab walk the siblings in the same order the list shows.
#[gpui_kit::test]
fn tab_walks_the_siblings_in_the_chosen_sort_order(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = sorting_fixture();
    let (view, cx) = view_over(temp.path(), cx);
    update(&view, cx, |app, cx| {
        app.sort = Sort {
            key: SortKey::Name,
            desc: false,
        };
        app.select(None, cx);
    });
    draw(cx);
    let selected = |view: &Entity<Disktree>, cx: &Window| -> String {
        read(view, cx, |app| {
            let crumbs = app.selected.clone().expect("something is selected");
            app.node_at(&crumbs).expect("the node").name.to_string()
        })
    };
    let mut forwards = Vec::new();
    for _ in 0..5 {
        press(cx, "tab");
        forwards.push(selected(&view, cx));
    }
    assert_eq!(
        forwards,
        ["alpha.bin", "bravo.bin", "mike.bin", "pack", "zulu.bin"]
    );
    // Shift+Tab retraces the same ring in reverse.
    press(cx, "shift-tab");
    assert_eq!(selected(&view, cx), "pack");
    press(cx, "shift-tab");
    assert_eq!(selected(&view, cx), "mike.bin");
}

/// The Name | Size | Files | Age control: a click on another segment picks
/// that field at its usual end (Name A to Z, the rest largest or newest
/// first); a click on the segment already on turns its arrow round and
/// changes nothing else; and the tiles are laid out in that same order.
#[gpui_kit::test]
fn the_mode_control_picks_a_field_and_turns_it_round(cx: &mut TestAppContext) {
    use gpui_kit::Modifiers;

    cx.update(gpui_omarchy::init);
    let temp = sorting_fixture();
    let (view, cx) = view_over(temp.path(), cx);
    cx.simulate_resize(gpui_kit::size(px(1400.), px(900.)));
    draw(cx);

    let click = |id: &'static str, cx: &mut Window| {
        let bounds = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id}"));
        cx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
        cx.simulate_click(bounds.center(), Modifiers::none());
        draw(cx);
    };
    // The top-level tiles in the order they were placed; the first one owns
    // the top-left corner.
    let tiles = |cx: &mut Window| -> Vec<String> {
        update(&view, cx, |app, _| {
            let tree = app.tree.clone().expect("tree");
            app.layout()
                .map(|tiles| {
                    tiles
                        .iter()
                        .filter(|tile| tile.depth == 0)
                        .filter_map(|tile| {
                            tree.resolve(tile.crumbs())
                                .map(|node| node.name.to_string())
                        })
                        .collect()
                })
                .unwrap_or_default()
        })
    };
    // The tile closest to the top-left corner, whichever order put it there.
    let corner = |cx: &mut Window| -> String {
        update(&view, cx, |app, _| {
            let tree = app.tree.clone().expect("tree");
            let tiles = app.layout().map(<[Tile]>::to_vec).unwrap_or_default();
            let tile = tiles
                .iter()
                .filter(|tile| tile.depth == 0)
                .min_by(|left, right| {
                    (left.rect.y, left.rect.x)
                        .partial_cmp(&(right.rect.y, right.rect.x))
                        .expect("finite rects")
                })
                .expect("a tile");
            tree.resolve(tile.crumbs())
                .map(|node| node.name.to_string())
                .expect("node")
        })
    };
    // `pack` holds five bytes against the others' hundreds, so the layout is
    // free to drop it as a sliver (under `min_tile`) in some orders; the rest
    // are always drawn.
    let shown = |cx: &mut Window| -> Vec<String> {
        tiles(cx)
            .into_iter()
            .filter(|name| name != "pack")
            .collect()
    };
    // Largest top-level tile area over the smallest: 1 means every tile got
    // the same room, as the name and time orders give.
    let area_spread = |cx: &mut Window| -> f32 {
        update(&view, cx, |app, _| {
            let tiles = app.layout().map(<[Tile]>::to_vec).unwrap_or_default();
            let areas: Vec<f32> = tiles
                .iter()
                .filter(|tile| tile.depth == 0)
                .map(|tile| tile.rect.w * tile.rect.h)
                .collect();
            let min = areas.iter().copied().fold(f32::INFINITY, f32::min);
            let max = areas.iter().copied().fold(0.0_f32, f32::max);
            max / min
        })
    };

    // Out of the box: size, largest first.
    read(&view, cx, |app| {
        assert_eq!(
            app.sort,
            Sort {
                key: SortKey::Bytes,
                desc: true
            }
        );
        assert_eq!(app.mode_index(), 1);
    });
    assert_eq!(
        shown(cx),
        ["zulu.bin", "mike.bin", "bravo.bin", "alpha.bin"]
    );

    // Name takes its usual end: A to Z, from the top-left corner.
    click("sort-name", cx);
    read(&view, cx, |app| {
        assert_eq!(
            app.sort,
            Sort {
                key: SortKey::Name,
                desc: false
            }
        );
        assert_eq!(app.mode_index(), 0);
    });
    assert_eq!(
        shown(cx),
        ["alpha.bin", "bravo.bin", "mike.bin", "zulu.bin"]
    );
    assert_eq!(corner(cx), "alpha.bin", "alpha.bin starts at the corner");
    assert!(
        area_spread(cx) < 1.02,
        "a name is not a size: every tile shares the area, spread {}",
        area_spread(cx)
    );

    // Clicking it again turns the arrow round, and nothing else changes.
    click("sort-name", cx);
    read(&view, cx, |app| {
        assert_eq!(
            app.sort,
            Sort {
                key: SortKey::Name,
                desc: true
            }
        );
        assert_eq!(app.mode_index(), 0);
    });
    assert_eq!(
        shown(cx),
        ["zulu.bin", "mike.bin", "bravo.bin", "alpha.bin"]
    );
    assert_eq!(corner(cx), "zulu.bin", "zulu.bin starts at the corner");
    assert!(
        area_spread(cx) < 1.02,
        "name order reversed still shares the area equally, spread {}",
        area_spread(cx)
    );

    // Files: most first; pack, with five files, leads.
    click("sort-files", cx);
    read(&view, cx, |app| {
        assert_eq!(
            app.sort,
            Sort {
                key: SortKey::Files,
                desc: true
            }
        );
        assert_eq!(app.mode_index(), 2);
    });
    assert_eq!(
        tiles(cx).first().map(String::as_str),
        Some("pack"),
        "pack leads by file count"
    );
    assert_eq!(
        shown(cx),
        ["alpha.bin", "bravo.bin", "mike.bin", "zulu.bin"]
    );

    // Age: newest first; a time is not a size, so tiles share the area.
    click("sort-time", cx);
    read(&view, cx, |app| {
        assert_eq!(
            app.sort,
            Sort {
                key: SortKey::Modified,
                desc: true
            }
        );
        assert_eq!(app.mode_index(), 3);
    });
    assert_eq!(
        shown(cx),
        ["alpha.bin", "zulu.bin", "bravo.bin", "mike.bin"]
    );
    assert!(
        area_spread(cx) < 1.02,
        "age order shares the area equally, spread {}",
        area_spread(cx)
    );

    // Age again turns it round: oldest first.
    click("sort-time", cx);
    read(&view, cx, |app| {
        assert_eq!(
            app.sort,
            Sort {
                key: SortKey::Modified,
                desc: false
            }
        );
        assert_eq!(app.mode_index(), 3);
    });
    assert_eq!(
        shown(cx),
        ["mike.bin", "bravo.bin", "zulu.bin", "alpha.bin"]
    );

    // Back to size: largest first, with tiles sized by bytes again.
    click("sort-bytes", cx);
    assert_eq!(
        shown(cx),
        ["zulu.bin", "mike.bin", "bravo.bin", "alpha.bin"]
    );
    assert!(
        area_spread(cx) > 1.5,
        "size order sizes tiles by bytes, spread {}",
        area_spread(cx)
    );
    click("sort-bytes", cx);
    read(&view, cx, |app| {
        assert_eq!(
            app.sort,
            Sort {
                key: SortKey::Bytes,
                desc: false
            }
        );
        assert_eq!(app.mode_index(), 1);
    });
    assert_eq!(
        shown(cx),
        ["alpha.bin", "bravo.bin", "mike.bin", "zulu.bin"]
    );
}

/// Files of several kinds (with Chinese and numbered names, a Thunder
/// temporary download, unknown extensions and a folder whose largest type
/// differs from its own), spread over the age buckets.
fn color_fixture() -> tempfile::TempDir {
    use std::time::{Duration, SystemTime};

    let temp = tempfile::TempDir::new().expect("tempdir");
    let root = temp.path();
    let now = SystemTime::now();
    let entries = [
        ("照片_01.jpg", 400_000_usize, 0_u64),
        ("报告.pdf", 200_000, 15_000),
        ("下载中.emule.xltd", 800_000, 10),
        ("样本.xyz", 300_000, 40),
        ("数据.dat", 50_000, 3_000),
        ("杂项.qwerty", 100_000, 400),
        ("表.xlsx", 150_000, 100),
        ("readme", 200_000, 800),
        ("包/视频.mp4", 600_000, 60_000),
        ("包/音乐.mp3", 100_000, 300_000),
    ];
    for (name, bytes, minutes) in entries {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        let file = std::fs::File::create(&path).expect("create");
        file.set_len(bytes as u64).expect("len");
        file.set_modified(now - Duration::from_secs(minutes * 60))
            .expect("mtime");
    }
    temp
}

/// In the file-type view the legend lists what is actually under the
/// directory on screen (largest first), common kinds keep fixed colours,
/// unknown extensions get dynamic ones, and a folder takes its dominant
/// type's colour.
#[gpui_kit::test]
fn the_colour_key_lists_the_types_on_screen(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = color_fixture();
    let (view, cx) = view_over(temp.path(), cx);
    cx.simulate_resize(gpui_kit::size(px(1400.), px(900.)));
    draw(cx);
    update(&view, cx, |app, cx| app.set_mode(0, cx));
    draw(cx);

    read(&view, cx, |app| {
        let labels: Vec<&str> =
            app.legend.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "迅雷临时",
                "视频",
                "图片",
                "文档",
                "表格",
                "音频",
                ".xyz",
                ".qwerty",
                ".dat",
                "其他"
            ]
        );
        let color = |name: &str| {
            let crumbs = app
                .siblings(&[])
                .0
                .into_iter()
                .find(|row| row.name == name)
                .map_or_else(
                    || panic!("{name} is not a child"),
                    |row| vec![row.index],
                );
            app.tile_colors.get(&crumbs).copied()
        };
        assert_eq!(
            color("下载中.emule.xltd"),
            Some(ColorKey::Fixed(FixedKind::ThunderTemp))
        );
        assert_eq!(
            color("照片_01.jpg"),
            Some(ColorKey::Fixed(FixedKind::Image))
        );
        assert_eq!(color("样本.xyz"), Some(ColorKey::Dynamic(0)));
        assert_eq!(color("杂项.qwerty"), Some(ColorKey::Dynamic(1)));
        assert_eq!(color("数据.dat"), Some(ColorKey::Dynamic(2)));
        assert_eq!(color("readme"), Some(ColorKey::Other));
        // The folder holds more video than audio, so it reads as video.
        assert_eq!(color("包"), Some(ColorKey::Fixed(FixedKind::Video)));
        assert_eq!(
            app.tile_types.get(&vec![
                app.siblings(&[])
                    .0
                    .iter()
                    .find(|r| r.name == "包")
                    .unwrap()
                    .index,
            ]),
            Some(&"视频".to_string())
        );
    });
}

/// Name, Size and Files colour by file type; Age uses its eleven minute
/// buckets. Type colours share one base tone regardless of rank; a focused
/// legend type brightens and every other type steps back.
#[gpui_kit::test]
fn type_and_age_views_colour_by_their_own_scales(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = color_fixture();
    let (view, cx) = view_over(temp.path(), cx);
    cx.simulate_resize(gpui_kit::size(px(1400.), px(900.)));
    draw(cx);

    // Out of the box: size order, still coloured by file type. Every tile
    // keeps its type's base tone: no top or tail rank changes the shade.
    update(&view, cx, |app, _| {
        assert_eq!(app.mode_index(), 1);
        let mosaic = app.prepare();
        let color = |app: &Disktree, name: &str| {
            let crumbs = app
                .siblings(&[])
                .0
                .into_iter()
                .find(|row| row.name == name)
                .map_or_else(
                    || panic!("{name} is not a child"),
                    |row| vec![row.index],
                );
            app.tile_colors.get(&crumbs).copied()
        };
        assert_eq!(
            color(app, "下载中.emule.xltd"),
            Some(ColorKey::Fixed(FixedKind::ThunderTemp))
        );
        assert_eq!(
            color(app, "照片_01.jpg"),
            Some(ColorKey::Fixed(FixedKind::Image))
        );
        assert_eq!(color(app, "样本.xyz"), Some(ColorKey::Dynamic(0)));
        assert_eq!(
            color(app, "表.xlsx"),
            Some(ColorKey::Fixed(FixedKind::Spreadsheet))
        );
        assert_eq!(color(app, "数据.dat"), Some(ColorKey::Dynamic(2)));
        assert!(
            mosaic.tiles.iter().all(|tile| tile.tone == Tone::Normal),
            "type tiles must keep one base tone regardless of rank"
        );
    });

    // Clicking the legend focuses one type: its tiles brighten, every other
    // type steps back and its label dims. Clicking it again restores all.
    update(&view, cx, |app, cx| {
        let image = ColorKey::Fixed(FixedKind::Image);
        app.toggle_legend_focus(image, cx);
        assert_eq!(app.legend_focus, Some(image));
        let mosaic = app.prepare();
        let mut focused = 0;
        let mut dimmed = 0;
        for tile in &mosaic.tiles {
            if tile.color == image {
                assert_eq!(tile.tone, Tone::Vivid);
                focused += 1;
            } else {
                assert_eq!(tile.tone, Tone::Deep);
                dimmed += 1;
            }
        }
        assert!(focused >= 1 && dimmed >= 1);
        assert!(
            mosaic
                .labels
                .iter()
                .find(|label| label.text == "照片_01.jpg")
                .is_some_and(|label| !label.dim)
        );
        assert!(
            mosaic
                .labels
                .iter()
                .find(|label| label.text == "报告.pdf")
                .is_some_and(|label| label.dim)
        );

        app.toggle_legend_focus(image, cx);
        assert_eq!(app.legend_focus, None);
        let mosaic = app.prepare();
        assert!(mosaic.tiles.iter().all(|tile| tile.tone == Tone::Normal));
        assert!(mosaic.labels.iter().all(|label| !label.dim));

        // Clicking blank space outside the mosaic uses the same reset.
        app.toggle_legend_focus(image, cx);
        app.clear_legend_focus(cx);
        assert_eq!(app.legend_focus, None);
    });

    // Time: all eleven minute buckets, each its own colour. Switching view
    // also drops any focused legend type.
    update(&view, cx, |app, cx| {
        app.toggle_legend_focus(ColorKey::Fixed(FixedKind::Image), cx);
        assert!(app.legend_focus.is_some());
        app.set_mode(3, cx);
        assert_eq!(app.legend_focus, None);
    });
    draw(cx);
    read(&view, cx, |app| {
        let labels: Vec<(&str, ColorKey)> = app
            .legend
            .iter()
            .map(|item| (item.label.as_str(), item.color))
            .collect();
        let expected = [
            "5 分钟内",
            "半小时内",
            "1 小时内",
            "3 小时内",
            "12 小时内",
            "1 天内",
            "1 周内",
            "本月",
            "半年内",
            "一年内",
            "更早",
        ];
        assert_eq!(app.legend.len(), expected.len());
        for (index, expected_label) in expected.iter().enumerate() {
            assert_eq!(
                labels[index],
                (*expected_label, ColorKey::Age(index as u8))
            );
        }
        let color = |name: &str| {
            let crumbs = app
                .siblings(&[])
                .0
                .into_iter()
                .find(|row| row.name == name)
                .map_or_else(
                    || panic!("{name} is not a child"),
                    |row| vec![row.index],
                );
            app.tile_colors.get(&crumbs).copied()
        };
        assert_eq!(color("照片_01.jpg"), Some(ColorKey::Age(0)));
        assert_eq!(color("下载中.emule.xltd"), Some(ColorKey::Age(1)));
        assert_eq!(color("样本.xyz"), Some(ColorKey::Age(2)));
        assert_eq!(color("表.xlsx"), Some(ColorKey::Age(3)));
        assert_eq!(color("杂项.qwerty"), Some(ColorKey::Age(4)));
        assert_eq!(color("readme"), Some(ColorKey::Age(5)));
        assert_eq!(color("数据.dat"), Some(ColorKey::Age(6)));
        assert_eq!(color("报告.pdf"), Some(ColorKey::Age(7)));
        let folder = app
            .siblings(&[])
            .0
            .into_iter()
            .find(|row| row.name == "包")
            .expect("包 is a child")
            .index;
        let nested = |name: &str| {
            let crumbs = app
                .siblings(&[folder])
                .0
                .into_iter()
                .find(|row| row.name == name)
                .map_or_else(
                    || panic!("{name} is not inside 包"),
                    |row| vec![folder, row.index],
                );
            app.tile_colors.get(&crumbs).copied()
        };
        assert_eq!(nested("视频.mp4"), Some(ColorKey::Age(8)));
        assert_eq!(nested("音乐.mp3"), Some(ColorKey::Age(9)));
    });
}

/// A busy three-level tree has more directory tiles than the per-frame label
/// budget. Deep files must still get labels: the budget ranks by the drawn
/// region (a directory's band, not its whole tile) and skips offscreen tiles
/// once the view is zoomed in.
#[gpui_kit::test]
fn deep_file_labels_survive_a_busy_tree(cx: &mut TestAppContext) {
    cx.update(gpui_omarchy::init);
    let temp = tempfile::TempDir::new().expect("tempdir");
    for top in 0..4 {
        for sub in 0..42 {
            let dir = temp
                .path()
                .join(format!("top{top}"))
                .join(format!("sub{sub:02}"));
            std::fs::create_dir_all(&dir).expect("mkdir");
            let file = dir.join(format!("深度文件{sub:02}.dat"));
            std::fs::write(file, vec![b'x'; 2_000]).expect("write");
        }
    }
    let (view, cx) = view_over(temp.path(), cx);
    draw(cx);

    let labels = update(&view, cx, |app, _| {
        app.prepare()
            .labels
            .into_iter()
            .map(|label| (label.depth, label.text))
            .collect::<Vec<_>>()
    });
    assert!(
        labels
            .iter()
            .any(|(depth, text)| *depth == 2 && text.starts_with("深度文件")),
        "deep file labels must beat directory bands: {:?}",
        labels.iter().take(10).collect::<Vec<_>>()
    );

    let centre = read(&view, cx, |app| {
        let size = app.treemap_size.get();
        (size.width.as_f32() / 2.0, size.height.as_f32() / 2.0)
    });
    update(&view, cx, |app, cx| {
        app.zoom_at(centre.0, centre.1, 3.0, false, cx);
    });
    let zoomed = update(&view, cx, |app, _| {
        app.prepare()
            .labels
            .into_iter()
            .map(|label| (label.depth, label.text))
            .collect::<Vec<_>>()
    });
    assert!(
        zoomed
            .iter()
            .any(|(depth, text)| *depth == 2 && text.starts_with("深度文件")),
        "zoomed-in deep files keep their labels: {:?}",
        zoomed.iter().take(10).collect::<Vec<_>>()
    );
    assert!(
        zoomed.len() <= 150,
        "the label budget stays bounded: {}",
        zoomed.len()
    );
}
