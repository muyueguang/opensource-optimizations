//! Application state and every mutation the UI can perform.
//!
//! The screens in [`crate::views`] are pure functions of this state; all the
//! decisions — what is selected, what a mark means, what a key does, when to
//! re-scan — live here so they can be reasoned about in one place.

use std::cell::{Cell, RefCell};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use disktree_core::access::file_table_readable;
use disktree_core::filter::{Keep, Matches, filter};
use disktree_core::insights::{Candidate, worth_a_look};
use disktree_core::removal::{
    Plan, RemovalEvent, RemovalHandle, RemovalMode, Target, TrashBackend,
    detect_trash_backend, plan,
};
use disktree_core::scan::{Known, ScanHandle, ScanOptions, ScanSnapshot};
use disktree_core::space::{
    SpaceInfo, device_for, space_info, volume_root_for,
};
use disktree_core::tree::{Metric, Node, NodeKind, aggregate, path_of};
use disktree_core::treemap::{
    LayoutOptions, Order, Rect, Tile, TileKind, hit, layout_ordered,
};
use gpui_kit::{
    Context, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, NavigationDirection, Pixels, Point, Render,
    ScrollDelta, ScrollHandle, ScrollWheelEvent, Size, Subscription, Window,
    px, size,
};
use gpui_omarchy::Status;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::file_kinds::{self, FixedKind, RawType};
use crate::file_times::FileTimes;
use crate::git::GitState;
use crate::marks::{Marks, display_path, is_hidden};
use crate::palette::{self, ColorKey, Tone};
use crate::treemap_view::{Mosaic, TileDeco};

/// What a tile's colour says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorMode {
    /// The file's type, by extension (or the dominant type inside a folder).
    #[default]
    Type,
    /// How long since anything in it was written.
    Age,
}

/// What the sibling list and the Tab walk are ordered by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortKey {
    /// Name, case-insensitive.
    Name,
    /// Bytes, the subtree total.
    #[default]
    Bytes,
    /// Files at or beneath the node.
    Files,
    /// Newest write time beneath the node.
    Modified,
}

impl SortKey {
    /// Every key, in the order the sort menu lists them.
    pub const ALL: [Self; 4] =
        [Self::Name, Self::Bytes, Self::Files, Self::Modified];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Name => "名称",
            Self::Bytes => "大小",
            Self::Files => "文件数",
            Self::Modified => "时间",
        }
    }

    /// Element id of its row in the sort menu.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Name => "sort-name",
            Self::Bytes => "sort-bytes",
            Self::Files => "sort-files",
            Self::Modified => "sort-time",
        }
    }
}

/// How the sibling list is ordered: the field, and which end first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort {
    pub key: SortKey,
    /// Largest (or Z→A, newest) first. `true` by default, so the largest
    /// entry is still row one until the reader picks something else.
    pub desc: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            key: SortKey::Bytes,
            desc: true,
        }
    }
}

impl Sort {
    /// Order two children of the same directory.
    ///
    /// Ties fall back to the name, ascending, so the list never reshuffles
    /// between two frames.
    pub fn cmp_nodes(self, left: &Node, right: &Node) -> std::cmp::Ordering {
        let order = match self.key {
            SortKey::Name => cmp_names(&left.name, &right.name),
            SortKey::Bytes => left.bytes.cmp(&right.bytes),
            SortKey::Files => left.files.cmp(&right.files),
            SortKey::Modified => left.modified.cmp(&right.modified),
        };
        let order = if self.desc { order.reverse() } else { order };
        order.then_with(|| cmp_names(&left.name, &right.name))
    }
}

/// Names compared case-insensitively, without allocating a lowercased copy
/// per comparison; an exact-case compare breaks the tie.
fn cmp_names(left: &str, right: &str) -> std::cmp::Ordering {
    left.chars()
        .flat_map(char::to_lowercase)
        .cmp(right.chars().flat_map(char::to_lowercase))
        .then_with(|| left.cmp(right))
}

/// The mosaic order that matches the reader's sort. Size and file count both
/// order by the layout metric, which the mode already set to what they mean.
const fn layout_order(sort: Sort) -> Order {
    match (sort.key, sort.desc) {
        (SortKey::Name, false) => Order::NameAsc,
        (SortKey::Name, true) => Order::NameDesc,
        (SortKey::Bytes | SortKey::Files, false) => Order::AreaAsc,
        (SortKey::Bytes | SortKey::Files, true) => Order::AreaDesc,
        (SortKey::Modified, false) => Order::ModifiedOldest,
        (SortKey::Modified, true) => Order::ModifiedNewest,
    }
}

/// A trail crumb's sibling menu, open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrumbMenu {
    /// Crumbs of the directory whose children are listed.
    pub parent: Vec<usize>,
    /// The listed child the crumb stands for.
    pub current: usize,
    /// The row the arrow keys are on, as an index into [`Disktree::siblings`].
    pub highlighted: usize,
}

/// The scanned root's own siblings, listed from the directory that holds it.
///
/// They are not in the tree — the scan begins at the root — so the names are
/// read from disk when the menu opens, and nothing here has a measured size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootMenu {
    /// The directory whose folders are listed.
    pub parent: PathBuf,
    /// Its folders, by name.
    pub entries: Vec<RootEntry>,
    /// The entry the scanned root itself is.
    pub current: usize,
    /// The row the arrow keys are on.
    pub highlighted: usize,
}

/// One row of [`RootMenu`]: a folder beside the scanned root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootEntry {
    pub name: String,
    pub path: PathBuf,
}

/// One row of a sibling menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sibling {
    /// Index among the parent's children.
    pub index: usize,
    pub name: String,
    pub value: u64,
    pub category: disktree_core::classify::Category,
    pub is_dir: bool,
}

/// Rows a sibling menu lists; the rest are counted.
pub const SIBLING_ROWS: usize = 24;

/// One step of the trail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Crumb {
    /// A directory above the scanned root: going there scans only what is
    /// new at that level.
    Above(PathBuf),
    /// A directory in the tree, by crumbs from the scanned root.
    Tree(Vec<usize>),
}

/// The side panel's width in rem: default and limits. In rem, so interface
/// zoom scales it with everything it holds. The narrowest panel is the
/// default, with the drag handle at the far right.
pub const PANEL_MIN_REMS: f32 = 17.0;
pub const PANEL_MAX_REMS: f32 = 44.0;
pub const PANEL_REMS: f32 = PANEL_MIN_REMS;

/// Clamp a remembered or dragged panel width to its usable range.
pub const fn clamp_panel_rems(rems: f32) -> f32 {
    if rems.is_finite() {
        rems.clamp(PANEL_MIN_REMS, PANEL_MAX_REMS)
    } else {
        PANEL_REMS
    }
}

/// The panel width, in rem, for its left edge at `pointer_x` in a window
/// `viewport` pixels wide: between its limits, and never so wide that the
/// mosaic is squeezed below the panel's own minimum.
pub fn panel_width(pointer_x: f32, viewport: f32, rem: f32) -> f32 {
    let width = (viewport - pointer_x) / rem;
    let max =
        (viewport / rem - PANEL_MIN_REMS).clamp(PANEL_MIN_REMS, PANEL_MAX_REMS);
    width.clamp(PANEL_MIN_REMS, max)
}

/// How many "worth a look" findings the panel lists.
const INSIGHT_LIMIT: usize = 6;

/// Which screen the app is showing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Screen {
    /// Walk the treemap and mark what should go.
    #[default]
    Explore,
    /// Review every marked path and choose how to remove them.
    Review,
    /// A removal is running.
    Running,
    /// The removal finished; show what happened.
    Done,
}

/// The treemap view transform: `screen = (base - origin) * scale`.
///
/// All viewport geometry stays in the base space of an unzoomed layout, so pan
/// and zoom never require a re-layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub scale: f32,
    pub origin_x: f32,
    pub origin_y: f32,
}

impl Default for View {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl View {
    pub const IDENTITY: Self = Self {
        scale: 1.0,
        origin_x: 0.0,
        origin_y: 0.0,
    };
    pub const MIN_SCALE: f32 = 1.0;
    /// Past this, zooming again descends into whatever is under the cursor
    /// instead of magnifying further: the continuous "keep zooming and you are
    /// inside" gesture, with a breadcrumb to walk back out.
    pub const MAX_SCALE: f32 = 10.0;

    /// How much of the viewport a directory has to cover before the wheel
    /// goes inside it rather than magnifying it further. A little under a
    /// full fit, so the last notch that fills the screen is not wasted.
    pub const DESCEND_FILL: f32 = 0.7;

    /// The most the wheel magnifies before going inside one directory. Filling
    /// the viewport is the natural stopping point, but a small directory would
    /// need dozens of notches to get there, so it is capped well below
    /// `MAX_SCALE`: past this the wheel descends instead of magnifying.
    pub const DESCEND_CAP: f32 = 3.0;

    /// Zoom notches on the selected tile that walk one level down the path to
    /// it. One: click a deep tile, scroll once, arrive at its parent; scroll
    /// again, arrive at the next level, and so on to the tile itself.
    pub const DRILL_NOTCHES: u8 = 1;

    pub fn project(&self, rect: Rect) -> Rect {
        Rect::new(
            (rect.x - self.origin_x) * self.scale,
            (rect.y - self.origin_y) * self.scale,
            rect.w * self.scale,
            rect.h * self.scale,
        )
    }

    /// Viewport point to base-space point.
    pub fn unproject(&self, x: f32, y: f32) -> (f32, f32) {
        (
            x / self.scale + self.origin_x,
            y / self.scale + self.origin_y,
        )
    }

    /// Zoom by `factor` toward `(x, y)` and no further than `ceiling`.
    ///
    /// The base point under `(x, y)` stays put, which is what makes a wheel
    /// zoom feel pointed at the tile rather than at the window.
    pub fn zoomed_at(&self, x: f32, y: f32, factor: f32, ceiling: f32) -> Self {
        let scale = (self.scale * factor).clamp(Self::MIN_SCALE, ceiling);
        let (base_x, base_y) = self.unproject(x, y);
        Self {
            scale,
            origin_x: base_x - x / scale,
            origin_y: base_y - y / scale,
        }
    }

    /// The scale at which `rect` exactly fits the viewport.
    pub fn fit_scale(rect: Rect, area: Size<Pixels>) -> f32 {
        let width = area.width.as_f32().max(1.0);
        let height = area.height.as_f32().max(1.0);
        if rect.w <= 0.0 || rect.h <= 0.0 {
            return Self::MIN_SCALE;
        }
        (width / rect.w).min(height / rect.h)
    }

    /// The region of the base layout the viewport currently shows.
    pub fn visible_base(&self, area: Size<Pixels>) -> Rect {
        let width = area.width.as_f32().max(1.0);
        let height = area.height.as_f32().max(1.0);
        Rect::new(
            self.origin_x,
            self.origin_y,
            width / self.scale,
            height / self.scale,
        )
    }

    /// Keep the viewport inside the layout: no empty margins, ever.
    pub fn clamped(self, area: Size<Pixels>) -> Self {
        let width = area.width.as_f32();
        let height = area.height.as_f32();
        let max_x = (width - width / self.scale).max(0.0);
        let max_y = (height - height / self.scale).max(0.0);
        Self {
            scale: self.scale,
            origin_x: self.origin_x.clamp(0.0, max_x),
            origin_y: self.origin_y.clamp(0.0, max_y),
        }
    }
}

/// How far a middle-button press may travel before it counts as a pan rather
/// than a mark, in window pixels.
const PAN_SLOP: f32 = 4.0;

/// A middle-button press in the mosaic, in flight.
///
/// Held down and moved it pans the view; released where it went down it marks
/// the tile under it, which is what a middle click has always done.
#[derive(Clone, Copy, Debug)]
struct Pan {
    /// Where the pointer was when the button went down.
    start: Point<Pixels>,
    /// What the view was then: the pan is measured from here rather than
    /// accumulated, so repeated moves cannot drift.
    origin_x: f32,
    origin_y: f32,
    /// The press travelled past `PAN_SLOP`, so it is a pan and not a mark.
    moved: bool,
}

/// A layout transition: the region the user is looking at, and where that same
/// region lands in the layout being switched to.
///
/// Every descending or ascending move is one region of the tree changing
/// address. Rather than moving a camera, each tile is drawn from where that
/// region *was* to where it *is*, so the tiles inside the directory that is
/// being entered grow into place and the ones being left slide out. That is
/// what makes "zoom in and descend" read as one motion: the newly visible
/// level is always larger than it was a moment ago, never smaller.
#[derive(Clone, Copy, Debug)]
pub struct LayoutTransition {
    /// The region in the old frame, in viewport coordinates.
    src: Rect,
    /// The same region in the new frame, in viewport coordinates.
    dst: Rect,
    started: Instant,
    duration: Duration,
}

impl LayoutTransition {
    fn new(src: Rect, dst: Rect) -> Self {
        // Longer pulls take a little longer, but never enough to feel slow.
        let ratio = if dst.w > 1.0 { src.w / dst.w } else { 1.0 };
        let magnitude = ratio.abs().max(1.0).log2().clamp(0.0, 4.0);
        Self {
            src,
            dst,
            started: Instant::now(),
            duration: Duration::from_millis(130 + (magnitude * 45.0) as u64),
        }
    }

    /// Where a rectangle in the new layout was, before the switch.
    fn origin_of(&self, rect: Rect) -> Rect {
        let scale = if self.dst.w > 0.0 {
            self.src.w / self.dst.w
        } else {
            1.0
        };
        Rect::new(
            (rect.x - self.dst.x).mul_add(scale, self.src.x),
            (rect.y - self.dst.y).mul_add(scale, self.src.y),
            rect.w * scale,
            rect.h * scale,
        )
    }

    /// The rectangle to draw at this instant, and whether the transition is
    /// still running.
    fn sample(&self, rect: Rect) -> (Rect, bool) {
        let elapsed =
            self.started.elapsed().as_secs_f32() / self.duration.as_secs_f32();
        if elapsed >= 1.0 {
            return (rect, false);
        }
        let eased = 1.0 - (1.0 - elapsed).powi(3);
        let from = self.origin_of(rect);
        let lerp = |a: f32, b: f32| (b - a).mul_add(eased, a);
        (
            Rect::new(
                lerp(from.x, rect.x),
                lerp(from.y, rect.y),
                lerp(from.w, rect.w),
                lerp(from.h, rect.h),
            ),
            true,
        )
    }
}

/// Layout for one (crumbs, area, options) combination.
struct LayoutCache {
    key: LayoutKey,
    tiles: Vec<Tile>,
}

#[derive(Clone, PartialEq)]
struct LayoutKey {
    crumbs: Vec<usize>,
    width: f32,
    height: f32,
    options: LayoutOptions,
    /// Bumped whenever the applied filter changes.
    filter: u64,
    /// The order tiles are placed in; a change re-lays the level out.
    sort: Sort,
}

/// Directories left behind and come back from, for `<` and `>`.
///
/// Kept as absolute paths, not crumbs: a re-scan or a widening renumbers the
/// tree, and crumbs would then silently point at other directories.
#[derive(Clone, Debug, Default)]
pub struct History {
    pub back: Vec<PathBuf>,
    pub forward: Vec<PathBuf>,
}

/// How many directories back is remembered. Far more than anyone clicks
/// through, and small enough that pruning after a scan costs nothing.
const HISTORY_DEPTH: usize = 100;

/// Result of the removal run, summarised for the final screen.
#[derive(Clone, Debug, Default)]
pub struct RunSummary {
    pub total: usize,
    pub removed: u64,
    pub bytes: u64,
    pub failed: usize,
}

/// One entry of the colour key over the mosaic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegendItem {
    pub color: ColorKey,
    pub label: String,
}

/// How many common kinds the legend gives their own entry; anything past
/// that reads as「其他」. All fixed kinds fit, so each gets a colour.
const MAX_LEGEND_FIXED: usize = FixedKind::ALL.len();
const MAX_LEGEND_DYNAMIC: usize = ColorKey::DYNAMIC_COUNT;

/// The file types found under the directory on screen, and the colours handed
/// to the ones without a fixed hue.
#[derive(Clone, Debug, Default)]
struct TypeAlloc {
    /// Common kinds shown with their fixed colour, largest first.
    fixed: Vec<FixedKind>,
    /// Unknown extensions given a dynamic colour, largest first.
    dynamic: Vec<(String, u8)>,
    /// Some bytes belong to a type with no entry of its own.
    has_other: bool,
}

impl TypeAlloc {
    fn from_totals(totals: &[(RawType, u64)]) -> Self {
        let fixed: Vec<FixedKind> = totals
            .iter()
            .filter_map(|(raw, _)| match raw {
                RawType::Fixed(kind) => Some(*kind),
                _ => None,
            })
            .take(MAX_LEGEND_FIXED)
            .collect();
        let dynamic: Vec<(String, u8)> = totals
            .iter()
            .filter_map(|(raw, _)| match raw {
                RawType::UnknownExt(extension) => Some(extension.clone()),
                _ => None,
            })
            .take(MAX_LEGEND_DYNAMIC)
            .enumerate()
            .map(|(index, extension)| (extension, index as u8))
            .collect();
        let has_other = totals.iter().any(|(raw, _)| match raw {
            RawType::Fixed(kind) => !fixed.contains(kind),
            RawType::UnknownExt(extension) => {
                !dynamic.iter().any(|(shown, _)| shown == extension)
            }
            RawType::NoType => true,
        });
        Self {
            fixed,
            dynamic,
            has_other,
        }
    }

    fn resolve(&self, raw: &RawType) -> ColorKey {
        match raw {
            RawType::Fixed(kind) if self.fixed.contains(kind) => {
                ColorKey::Fixed(*kind)
            }
            RawType::UnknownExt(extension) => self
                .dynamic
                .iter()
                .find(|(shown, _)| shown == extension)
                .map_or(ColorKey::Other, |(_, index)| {
                    ColorKey::Dynamic(*index)
                }),
            _ => ColorKey::Other,
        }
    }

    fn label(raw: &RawType) -> String {
        match raw {
            RawType::Fixed(kind) => kind.label().to_string(),
            RawType::UnknownExt(extension) => format!(".{extension}"),
            RawType::NoType => "其他".to_string(),
        }
    }

    fn legend(&self) -> Vec<LegendItem> {
        let mut items: Vec<LegendItem> = self
            .fixed
            .iter()
            .map(|kind| LegendItem {
                color: ColorKey::Fixed(*kind),
                label: kind.label().to_string(),
            })
            .collect();
        items.extend(self.dynamic.iter().map(|(extension, index)| {
            LegendItem {
                color: ColorKey::Dynamic(*index),
                label: format!(".{extension}"),
            }
        }));
        if self.has_other {
            items.push(LegendItem {
                color: ColorKey::Other,
                label: "其他".to_string(),
            });
        }
        items
    }
}

/// The file types under the directory on screen, cached until the directory,
/// the tree or the set of drawn directories changes.
#[derive(Clone, Debug)]
struct TypeCache {
    crumbs: Vec<usize>,
    tree: usize,
    scanned_at: i64,
    wanted: u64,
    dominant: FxHashMap<Vec<usize>, RawType>,
    alloc: TypeAlloc,
    legend: Vec<LegendItem>,
}

/// A stable fingerprint of the set of drawn directories.
fn wanted_signature(wanted: &FxHashSet<Vec<usize>>) -> u64 {
    let mut list: Vec<&Vec<usize>> = wanted.iter().collect();
    list.sort();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for crumbs in list {
        crumbs.hash(&mut hasher);
    }
    hasher.finish()
}

/// The type holding the most bytes in a directory's own subtree.
fn dominant_of(totals: &FxHashMap<RawType, u64>) -> Option<RawType> {
    totals
        .iter()
        .max_by(|(left_raw, left_bytes), (right_raw, right_bytes)| {
            left_bytes.cmp(right_bytes).then_with(|| {
                file_kinds::order_key(right_raw)
                    .cmp(&file_kinds::order_key(left_raw))
            })
        })
        .map(|(raw, _)| raw.clone())
}

/// Walk the subtree under the directory on screen once: sum bytes per type
/// for the legend, and record the dominant type of every drawn directory.
/// Returns this node's own totals so its parent can add them up.
fn collect_types(
    node: &Node,
    crumbs: &mut Vec<usize>,
    wanted: &FxHashSet<Vec<usize>>,
    totals: &mut FxHashMap<RawType, u64>,
    dominant: &mut FxHashMap<Vec<usize>, RawType>,
) -> FxHashMap<RawType, u64> {
    let mut subtree: FxHashMap<RawType, u64> = FxHashMap::default();
    for (index, child) in node.children.iter().enumerate() {
        if child.is_dir() {
            crumbs.push(index);
            let inside = collect_types(child, crumbs, wanted, totals, dominant);
            crumbs.pop();
            for (raw, bytes) in inside {
                *subtree.entry(raw).or_default() += bytes;
            }
        } else {
            let raw = file_kinds::raw_type(&child.name);
            let bytes = child.bytes;
            *subtree.entry(raw.clone()).or_default() += bytes;
            *totals.entry(raw).or_default() += bytes;
        }
    }
    if wanted.contains(crumbs)
        && let Some(raw) = dominant_of(&subtree)
    {
        dominant.insert(crumbs.clone(), raw);
    }
    subtree
}

/// Everything the app knows and everything it can do.
pub struct Disktree {
    /// The directory the tree was scanned from.
    pub root_path: PathBuf,
    pub home: Option<PathBuf>,
    pub options: ScanOptions,
    pub power_choice: Option<crate::power::PowerEfficiency>,
    pub power_settings_path: Option<PathBuf>,
    /// The Power Efficiency menu, when open: the row the arrow keys are on,
    /// as an index into [`crate::power::PowerEfficiency::ALL`].
    pub power_menu: Option<usize>,
    /// The pointer is on the menu's button. A press there is the button's
    /// to toggle, not a press outside the menu that closes it first.
    pub power_hover: bool,
    pub cpu_threads: usize,
    pub tree: Option<Arc<Node>>,
    pub scan: Option<ScanHandle>,
    pub scan_epoch: u64,
    pub progress: ScanSnapshot,
    pub scan_error: Option<String>,
    /// The watch on the directory on screen, when the platform offers one:
    /// it is what makes a change made elsewhere show up without coming back
    /// to the window. `None` while the tree is not there yet, or when the
    /// directory cannot be watched, which leaves the reload on activation.
    watch: Option<crate::watch::LayerWatch>,
    /// The walk in flight is a catch-up nobody asked for: the status line
    /// keeps its settled wording instead of counting a scan the reader did
    /// not start. Cleared when that walk lands, or when one of the reader's
    /// own replaces it.
    pub silent: bool,

    pub screen: Screen,
    /// Path from the scanned root to the directory currently drawn.
    pub crumbs: Vec<usize>,
    pub selected: Option<Vec<usize>>,
    /// The selection came from clicking the merged tail, so `enter` acts on
    /// the child that tile stands for rather than on the parent it is drawn
    /// in. Cleared by any other selection.
    others_pick: Option<Vec<usize>>,
    pub hovered: Option<Vec<usize>>,
    /// Set while the pointer is over the merged tail: how many children that
    /// tile stands for and the first of them. The tooltip, the outline and the
    /// keys then talk about what the tile holds rather than about the
    /// directory it is drawn in.
    pub hovered_merged: Option<(usize, Vec<usize>)>,
    pub history: History,
    /// The history button under the pointer, `true` for `<`: its card is
    /// drawn below it for as long as it is.
    pub history_hover: Option<bool>,
    /// The pointer moved more recently than the keyboard navigated. Then the
    /// tile under the pointer is what Space, X and Enter act on; after an
    /// arrow or Tab it is the keyboard selection again.
    pub pointer_active: bool,
    pub view: View,
    /// Notches already taken toward the selection since it was last reset,
    /// with the level they were aimed at. Zooming on the tile the reader
    /// clicked walks the path down to it, one level per notch.
    drill: Option<(Vec<usize>, u8)>,
    /// The file or directory a click picked, as a path rather than as crumbs:
    /// the wheel walks down to it one level per notch, and a path survives
    /// the renumbering a widening rescan puts the tree through.
    drill_path: Option<PathBuf>,
    /// The selection a widening scan should land with, as a path: scrolling
    /// out of a folder must not swap the highlighted file for the folder
    /// that was left behind.
    widen_keep: Option<PathBuf>,
    /// A middle-button press in flight: a drag pans, a tap marks.
    pan: Option<Pan>,
    /// The in-flight layout transition, if a level was just entered or left.
    pub transition: Option<LayoutTransition>,
    pub layout_options: LayoutOptions,
    cache: Option<LayoutCache>,

    /// Mouse position in treemap-local pixels, for hit-testing and the tooltip.
    pub pointer: Option<Point<Pixels>>,
    /// The treemap area in window space, recorded while painting.
    pub treemap_origin: Rc<Cell<Point<Pixels>>>,
    pub treemap_size: Rc<Cell<Size<Pixels>>>,

    pub marks: Marks,
    pub removal_mode: RemovalMode,
    pub trash_backend: TrashBackend,
    /// The permanent-deletion alert dialog is open. Trash needs no dialog: it
    /// is reversible, so it commits directly.
    pub confirm_open: bool,
    /// Focus owner for the alert dialog while it is open.
    pub confirm_focus: FocusHandle,
    /// Focus to move on the next occasion a window is in hand. Key handling
    /// has no window, and opening or closing the dialog must move focus.
    pub focus_request: Option<FocusTarget>,
    /// What the titlebar says, so it is only set when it changes.
    window_title: String,
    /// The window's `rem` in pixels, read each frame. The mosaic is laid out
    /// in pixels, so its header band and label thresholds are scaled by this
    /// to follow interface zoom like the rest of the interface.
    pub rem: f32,
    pub run: Option<RemovalHandle>,
    pub run_epoch: u64,
    pub run_summary: RunSummary,
    pub run_log: Vec<(PathBuf, Result<(), String>)>,
    pub space: Option<SpaceInfo>,
    /// Free space before the removal, for the honest "what did it actually
    /// free" number rather than the sum of what was marked.
    pub space_baseline: Option<SpaceInfo>,
    pub notice: Option<(String, Status)>,
    /// The last path handed to the desktop and when, so one double click
    /// opens one window: Windows reports the second button-down *and* the
    /// double-click message, and both arrive as a two-click press.
    open_debounce: Option<(PathBuf, std::time::Instant)>,

    pub find: String,
    pub find_open: bool,
    /// What the find text matches in the directory on screen, recomputed
    /// on every keystroke. While typing it only dims what does not match.
    pub matches: Option<Arc<Matches>>,
    /// Enter was pressed: the mosaic lays out only the matches.
    pub filter_applied: bool,
    filter_epoch: u64,
    /// Bumped per keystroke; only the newest search's result is kept.
    find_epoch: u64,
    /// A search is running off the UI thread.
    pub finding: bool,
    /// Enter was pressed before the search finished: apply on arrival.
    apply_pending: bool,
    pub show_help: bool,
    pub show_selection: bool,
    pub focus: FocusHandle,
    /// A trail crumb's sibling menu, when open.
    pub crumb_menu: Option<CrumbMenu>,

    pub color_mode: ColorMode,
    /// The colour key the legend under the trail lists for this view.
    pub legend: Vec<LegendItem>,
    /// The file type clicked in the legend: its tiles brighten and the rest
    /// step back. `None` shows every type in its base colour.
    pub legend_focus: Option<ColorKey>,
    /// Colour key of each drawn tile, for the selection panel's accent strip.
    pub tile_colors: FxHashMap<Vec<usize>, ColorKey>,
    /// How each drawn tile's type reads, for the selection panel's「类别」.
    pub tile_types: FxHashMap<Vec<usize>, String>,
    /// File types under the directory on screen, with dynamic colour
    /// assignments; reused until the directory or the tree changes.
    type_cache: Option<TypeCache>,
    /// What the tiles, the sibling list and the Tab walk are ordered by.
    pub sort: Sort,
    /// The largest things worth clearing, recomputed when a scan lands.
    pub insights: Vec<Candidate>,
    /// What git knows about each checkout that has been selected; `None`
    /// once asked and found not to be one.
    pub git: FxHashMap<PathBuf, Option<GitState>>,
    git_pending: FxHashSet<PathBuf>,
    /// The device the scanned volume is mounted from.
    pub device: Option<String>,
    /// Whether macOS lets this process read everything: asked once, since a
    /// grant only takes effect after a relaunch. `None` off macOS.
    pub full_disk_access: Option<bool>,
    /// Whether disktree runs as an administrator, which lets a whole drive
    /// be read from its file table instead of walked. `None` off Windows.
    pub administrator: Option<bool>,
    /// Whether the root is a whole NTFS drive, which an administrator reads
    /// from its file table. Follows the root; `false` off Windows.
    pub file_table: bool,
    /// A restart as administrator was asked for and not yet declined, so a
    /// second click does not raise a second prompt.
    pub restarting: bool,
    /// The top of the disk the scanned root lives on: what "Whole disk"
    /// scans. Follows the root when a folder is opened.
    pub disk_root: Option<PathBuf>,
    /// The volume picker: open, what it listed, and which row the keys are
    /// on. `None` when closed; empty when no volume besides the current one
    /// could be read.
    pub volumes_open: bool,
    pub volumes_loading: bool,
    volume_epoch: u64,
    pub volumes: Vec<disktree_core::space::Volume>,
    pub volume_highlight: usize,
    /// The recent-roots picker: open, what it listed, and which row the keys
    /// are on. Read from disk when it opens, so a scan run in another window
    /// shows up without a restart.
    pub recent_open: bool,
    pub recent: Vec<PathBuf>,
    /// The directory the last run stopped in, read before this run rewrote
    /// the hint it is stored in. Fixed for the life of the window, so it still
    /// names where the last run ended after this one has wandered elsewhere.
    pub last_session: Option<PathBuf>,
    /// The last-run row as the open picker shows it: dropped when it is the
    /// root already on screen, because there is nothing to go back to then.
    pub recent_last: Option<PathBuf>,
    pub recent_highlight: usize,
    /// The side panel's width, in rem; dragged from its left edge.
    pub panel_rems: f32,
    /// Last metadata read for the hovered card, so painting a still pointer
    /// does not hit the filesystem on every frame.
    hover_times: RefCell<Option<(PathBuf, FileTimes)>>,
    /// Where the side panel's lists are scrolled to, so the scrollbar beside
    /// them can stay put while the lists change under it.
    pub panel_scroll: ScrollHandle,
    /// Where the help overlay's key list is scrolled to.
    pub help_scroll: ScrollHandle,
    pub scan_started: Option<Instant>,
    /// Where the scan in flight is rooted. Differs from `root_path` while
    /// widening, when the old tree stays on screen until the wider one lands.
    pub scan_root: PathBuf,
    pub scan_elapsed: Option<Duration>,
    /// Unix seconds when the tree landed: the "now" ages are measured from.
    pub scanned_at: i64,
    /// Set once the window's activation is watched, in the first frame. Held
    /// so the callback stays registered: dropping it would stop the watching.
    activation: Option<Subscription>,
    /// What an automatic reload puts back once its tree lands.
    refresh_restore: Option<RefreshRestore>,
    /// When the listing was last compared on activation, so a burst of
    /// activations (the title bar, then a tile) compares once.
    last_refresh_check: Option<Instant>,
    /// Where a walk that refreshes one directory lands: the crumbs of that
    /// directory in the tree on screen. The walk's result replaces that
    /// node instead of becoming a new root, so the scanned root, its totals
    /// and the crumbs above keep pointing where they did.
    splice_at: Option<Vec<usize>>,
    /// The scanned root's siblings, open: the folders beside it in the
    /// directory that holds it, which the scan never entered.
    pub root_menu: Option<RootMenu>,
}

/// What the reader had in hand when the window came back to the front and the
/// directory on screen had changed: where they were, how far they were zoomed
/// and what was selected. Paths rather than crumbs, because the tree those
/// crumbs pointed into is about to be replaced; `None` means "leave it".
#[derive(Clone, Debug, Default)]
struct RefreshRestore {
    here: Option<PathBuf>,
    selected: Option<PathBuf>,
    view: Option<View>,
}

impl Disktree {
    pub fn new(
        root_path: PathBuf,
        options: ScanOptions,
        depth: u32,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let home = std::env::home_dir();
        let space = space_info(&root_path).ok();
        let trash_backend = detect_trash_backend();
        let mut tree = Self {
            root_path,
            home,
            options,
            power_choice: None,
            power_settings_path: crate::power::settings_path(),
            power_menu: None,
            power_hover: false,
            cpu_threads: crate::power::cpu_threads(),
            tree: None,
            scan: None,
            scan_epoch: 0,
            progress: ScanSnapshot::default(),
            scan_error: None,
            watch: None,
            silent: false,
            screen: Screen::Explore,
            crumbs: Vec::new(),
            selected: None,
            others_pick: None,
            hovered: None,
            hovered_merged: None,
            history: History::default(),
            history_hover: None,
            pointer_active: false,
            view: View::default(),
            drill: None,
            drill_path: None,
            widen_keep: None,
            pan: None,
            transition: None,
            layout_options: LayoutOptions {
                max_depth: depth.clamp(1, 6),
                ..LayoutOptions::default()
            },
            cache: None,
            pointer: None,
            treemap_origin: Rc::new(Cell::new(Point::new(px(0.), px(0.)))),
            treemap_size: Rc::new(Cell::new(size(px(0.), px(0.)))),
            marks: Marks::default(),
            // Reversible by default whenever this machine has a trash: the
            // permanent path stays one choice away, behind a dialog.
            removal_mode: if trash_backend.is_available() {
                RemovalMode::Trash
            } else {
                RemovalMode::Permanent
            },
            trash_backend,
            confirm_open: false,
            confirm_focus: cx.focus_handle(),
            focus_request: None,
            window_title: String::new(),
            rem: crate::ui::BASE_REM,
            run: None,
            run_epoch: 0,
            run_summary: RunSummary::default(),
            run_log: Vec::new(),
            space,
            space_baseline: None,
            notice: None,
            open_debounce: None,
            find: String::new(),
            find_open: false,
            matches: None,
            filter_applied: false,
            filter_epoch: 0,
            find_epoch: 0,
            finding: false,
            apply_pending: false,
            show_help: false,
            show_selection: true,
            focus: cx.focus_handle(),
            crumb_menu: None,
            color_mode: ColorMode::Type,
            legend: Vec::new(),
            legend_focus: None,
            tile_colors: FxHashMap::default(),
            tile_types: FxHashMap::default(),
            type_cache: None,
            sort: Sort::default(),
            insights: Vec::new(),
            git: FxHashMap::default(),
            git_pending: FxHashSet::default(),
            device: None,
            full_disk_access: None,
            administrator: disktree_core::access::administrator(),
            file_table: false,
            restarting: false,
            disk_root: None,
            volumes_open: false,
            volumes_loading: false,
            volume_epoch: 0,
            volumes: Vec::new(),
            volume_highlight: 0,
            recent_open: false,
            recent: Vec::new(),
            last_session: None,
            recent_last: None,
            recent_highlight: 0,
            panel_rems: PANEL_REMS,
            hover_times: RefCell::new(None),
            panel_scroll: ScrollHandle::new(),
            help_scroll: ScrollHandle::new(),
            scan_started: None,
            scan_root: PathBuf::new(),
            scan_elapsed: None,
            scanned_at: now_seconds(),
            activation: None,
            refresh_restore: None,
            last_refresh_check: None,
            splice_at: None,
            root_menu: None,
        };
        tree.device = device_for(&tree.root_path);
        tree.full_disk_access = tree
            .home
            .as_deref()
            .and_then(disktree_core::access::full_disk_access);
        // The disk of what is on screen, as `set_root` keeps it: `disktree
        // /Volumes/Ext` then `g` measures that drive, like opening it with ⌘O.
        tree.disk_root = volume_root_for(&tree.root_path);
        tree.file_table = file_table_readable(&tree.root_path);
        disktree_core::removal::prime_mount_points();
        tree.start_scan(cx);
        Self::start_space_ticker(cx);
        Self::start_watch_ticker(cx);
        tree
    }

    /// Build a view over a tree that is already known.
    ///
    /// Mirrors [`Self::new`] without starting a walk, so a test can hand the
    /// screens a tree it already has instead of waiting on a real one. A
    /// feature that opens an archived scan would use this too.
    #[cfg(test)]
    pub fn with_tree(
        root_path: PathBuf,
        tree: Node,
        options: ScanOptions,
        depth: u32,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let mut app = Self::new(root_path, options, depth, cx);
        // `new` started a walk; this tree stands in for its result.
        if let Some(scan) = app.scan.take() {
            scan.cancel();
        }
        app.scan_epoch += 1;
        app.marks.refresh(&app.root_path, &tree, app.options.metric);
        app.tree = Some(Arc::new(tree));
        app.cache = None;
        app.refresh_insights();
        app.select_largest(cx);
        app
    }

    /// Follow a panel-edge drag. The width is written whenever it changes, so
    /// the last move is remembered even if the release happens outside the
    /// window and never reaches a mouse-up handler.
    pub fn drag_panel_to(&mut self, rems: f32) {
        let width = clamp_panel_rems(rems);
        if (width - self.panel_rems).abs() > 1e-4 {
            self.panel_rems = width;
            crate::location::save_panel_rems(width);
        }
    }

    /// Double-click on the panel handle: back to the narrowest width, saved.
    pub fn reset_panel_width(&mut self) {
        self.panel_rems = PANEL_REMS;
        crate::location::save_panel_rems(self.panel_rems);
    }

    /// The filesystem attributes of `path`, cached for the last hovered item.
    pub fn file_times(&self, path: &Path) -> FileTimes {
        let mut cache = self.hover_times.borrow_mut();
        if let Some((cached_path, times)) = cache.as_ref()
            && cached_path == path
        {
            return times.clone();
        }
        let times = FileTimes::read(path);
        *cache = Some((path.to_path_buf(), times.clone()));
        times
    }

    /// Scan a different root from scratch. Marks are kept; a mark outside
    /// the new root is shown as kept back, never removed.
    pub fn set_root(&mut self, root: PathBuf, cx: &mut Context<'_, Self>) {
        self.set_root_with(root, true, cx);
    }

    /// `remember` is off when the app reloads the directory already on screen
    /// by itself: a folder the reader only passed through is not a root they
    /// chose, so it must not become the next launch's start or join the
    /// recent list.
    fn set_root_with(
        &mut self,
        root: PathBuf,
        remember: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.space = space_info(&root).ok();
        self.device = device_for(&root);
        // "Whole disk" means the disk of what is on screen, which a new root
        // can change: an external drive has its own.
        self.disk_root =
            volume_root_for(&root).or_else(|| self.disk_root.take());
        self.file_table = file_table_readable(&root);
        self.root_path = root;
        // The menu listed the siblings of the root that is being replaced.
        self.root_menu = None;
        if remember {
            // The folder picked here is the one the next launch should open:
            // written now rather than at exit, which a crash or a kill skips.
            crate::location::save(&self.root_path);
            // And it joins the roots the picker offers, at the top.
            crate::location::remember_recent(&self.root_path);
        }
        self.screen = Screen::Explore;
        self.start_scan(cx);
    }

    /// Go up to `above`, a directory containing the scanned root.
    ///
    /// Memoized: the tree already measured is handed to the walk and reused
    /// where it is reached, so only what is new at the wider level is read,
    /// and the current view stays on screen until the wider tree lands.
    pub fn widen_to(&mut self, above: PathBuf, cx: &mut Context<'_, Self>) {
        let Some(tree) = self.tree.clone() else {
            self.set_root(above, cx);
            return;
        };
        if !self.root_path.starts_with(&above) || self.root_path == above {
            return;
        }
        if let Some(scan) = &self.scan {
            scan.cancel();
        }
        self.scan_epoch += 1;
        let epoch = self.scan_epoch;
        self.progress = ScanSnapshot::default();
        self.scan_error = None;
        self.scan_started = Some(Instant::now());
        self.scan_elapsed = None;
        self.scan_root.clone_from(&above);
        self.drill = None;
        // Only something *inside* the folder being left carries over: the
        // folder leaves the screen and becomes a tile, and a file highlighted
        // in it stays the highlight when that tile is entered again.
        self.widen_keep = self
            .selected
            .as_ref()
            .and_then(|crumbs| self.path_at(crumbs))
            .filter(|path| path.starts_with(&self.root_path));
        // The path in hand outlives the rescan: the walk resumes once the
        // wider tree lands and the path resolves in it again.
        // Widening leaves this directory on screen once the wider tree lands.
        crate::location::save(&above);
        crate::location::remember_recent(&above);
        self.remember();
        let known = Known {
            path: self.root_path.clone(),
            tree,
        };
        self.scan = Some(ScanHandle::spawn_with(
            above,
            self.options.clone(),
            Some(known),
        ));
        Self::poll_scan(epoch, cx);
        cx.notify();
    }

    /// `V`: list every volume and let the scan move to one. The in-flight walk
    /// is left alone until a volume is picked; picking calls [`set_root`],
    /// which cancels it.
    pub fn open_volumes(&mut self, cx: &mut Context<'_, Self>) {
        self.volume_epoch += 1;
        let epoch = self.volume_epoch;
        let root_path = self.root_path.clone();
        self.volumes.clear();
        self.volume_highlight = 0;
        self.volumes_loading = true;
        self.volumes_open = true;
        self.focus_request = Some(FocusTarget::Dialog);
        // Removable media and network volumes can take seconds to answer.
        // Keep Escape and the window responsive while probing them.
        let task = cx.background_executor().spawn(async move {
            let mut volumes = disktree_core::space::volumes();
            if let Some(root) = volume_root_for(&root_path)
                && !volumes.iter().any(|volume| volume.point == root)
            {
                volumes.push(disktree_core::space::Volume {
                    point: root.clone(),
                    device: device_for(&root),
                    space: space_info(&root).ok(),
                });
            }
            volumes.retain(|volume| volume.point != root_path);
            volumes
        });
        cx.spawn(async move |this, cx| {
            let volumes = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.volumes_open && this.volume_epoch == epoch {
                    this.volumes = volumes;
                    this.volumes_loading = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Close the picker and return the keyboard to the treemap.
    pub fn close_volumes(&mut self, cx: &mut Context<'_, Self>) {
        self.volumes_open = false;
        self.focus_request = Some(FocusTarget::Root);
        cx.notify();
    }

    /// The recent-roots picker: the folders this window was scanned from, one
    /// click away. The root on screen is left out — it is where you already
    /// are, not somewhere to go.
    pub fn open_recent(&mut self, cx: &mut Context<'_, Self>) {
        let (last, roots) = recent_rows(
            self.last_session.clone(),
            crate::location::load_recent(),
            &self.root_path,
        );
        self.recent_last = last;
        self.recent = roots;
        self.recent_highlight = 0;
        self.recent_open = true;
        self.focus_request = Some(FocusTarget::Dialog);
        cx.notify();
    }

    /// The row `index` of the open picker names: the directory the last run
    /// stopped in first, then the roots scanned.
    fn recent_at(&self, index: usize) -> Option<&PathBuf> {
        match (self.recent_last.as_ref(), index) {
            (Some(last), 0) => Some(last),
            (Some(_), offset) => self.recent.get(offset - 1),
            (None, offset) => self.recent.get(offset),
        }
    }

    /// The rows the picker offers, and whether the first one is the directory
    /// the last run stopped in.
    pub const fn recent_is_last(&self, index: usize) -> bool {
        index == 0 && self.recent_last.is_some()
    }

    /// Close the picker and return the keyboard to the treemap.
    pub fn close_recent(&mut self, cx: &mut Context<'_, Self>) {
        self.recent_open = false;
        self.recent_last = None;
        self.focus_request = Some(FocusTarget::Root);
        cx.notify();
    }

    /// Scan the highlighted root from scratch; closes the picker when there is
    /// nothing to pick.
    pub fn choose_recent(&mut self, cx: &mut Context<'_, Self>) {
        self.focus_request = Some(FocusTarget::Root);
        let Some(root) = self.recent_at(self.recent_highlight).cloned() else {
            self.recent_open = false;
            cx.notify();
            return;
        };
        self.recent_open = false;
        self.recent.clear();
        self.recent_last = None;
        self.set_root(root, cx);
    }

    /// Move the highlight in the open picker, wrapping at the ends.
    pub fn move_recent_highlight(
        &mut self,
        step: i32,
        cx: &mut Context<'_, Self>,
    ) {
        let len = self.recent.len() + usize::from(self.recent_last.is_some());
        if len == 0 {
            return;
        }
        let at = self.recent_highlight;
        let next = match step.signum() {
            1 => (at + 1) % len,
            -1 => at.checked_sub(1).unwrap_or(len - 1),
            _ => at,
        };
        self.recent_highlight = next;
        cx.notify();
    }

    /// Scan the highlighted volume from scratch; closes the picker when there
    /// is nothing to pick.
    pub fn choose_volume(&mut self, cx: &mut Context<'_, Self>) {
        if self.volumes_loading {
            return;
        }
        self.focus_request = Some(FocusTarget::Root);
        let Some(point) = self
            .volumes
            .get(self.volume_highlight)
            .map(|volume| volume.point.clone())
        else {
            self.volumes_open = false;
            cx.notify();
            return;
        };
        self.volumes_open = false;
        self.volumes.clear();
        self.set_root(point, cx);
    }

    /// Move the highlight in the open picker, wrapping at the ends.
    pub fn move_volume_highlight(
        &mut self,
        step: i32,
        cx: &mut Context<'_, Self>,
    ) {
        if self.volumes.is_empty() {
            return;
        }
        let len = self.volumes.len();
        let at = self.volume_highlight;
        // Picker steps are ±1, but wrap either way without casting the length
        // down to a narrower type.
        let next = match step.signum() {
            1 => (at + 1) % len,
            -1 => at.checked_sub(1).unwrap_or(len - 1),
            _ => at,
        };
        self.volume_highlight = next;
        cx.notify();
    }

    /// `g`: the whole disk. Widens when the disk is above the scanned root,
    /// and goes to its top when it already is the root.
    pub fn go_to_disk(&mut self, cx: &mut Context<'_, Self>) {
        let Some(disk) = self.disk_root.clone() else {
            return;
        };
        if disk == self.root_path {
            self.go_to(Vec::new(), cx);
        } else {
            self.widen_to(disk, cx);
        }
    }

    /// Recompute "worth a look" from the tree on screen.
    fn refresh_insights(&mut self) {
        self.scanned_at = now_seconds();
        self.insights = self.tree.as_deref().map_or_else(Vec::new, |tree| {
            worth_a_look(tree, self.scanned_at, INSIGHT_LIMIT)
        });
    }

    /// Ask git about `path` once, off the UI thread, if it is a checkout.
    pub fn ensure_git(&mut self, path: &Path, cx: &Context<'_, Self>) {
        if self.git.contains_key(path) || self.git_pending.contains(path) {
            return;
        }
        let path = path.to_path_buf();
        self.git_pending.insert(path.clone());
        let task = cx.background_executor().spawn({
            let path = path.clone();
            async move { crate::git::state(&path) }
        });
        cx.spawn(async move |this, cx| {
            let state = task.await;
            let _ = this.update(cx, |this, cx| {
                this.git_pending.remove(&path);
                this.git.insert(path, state);
                cx.notify();
            });
        })
        .detach();
    }

    /// Select the largest entry of the current root, so the selection line, the
    /// tooltip and the mark key all have something to act on from the first
    /// frame. The largest entry is also the answer to "what is eating my disk"
    /// most of the time.
    fn select_largest(&mut self, cx: &mut Context<'_, Self>) {
        if self.selected.is_some() {
            return;
        }
        if let Some(index) = self.current().and_then(Node::largest_child) {
            self.selected = Some(vec![index]);
            cx.notify();
        }
    }

    // ── scanning ────────────────────────────────────────────────────────

    /// Stop the walk in progress. A partial tree is never shown as if it
    /// were the whole one: a first scan leaves the panel saying it stopped,
    /// and a widening scan leaves the tree it started from on screen.
    pub fn cancel_scan(&mut self, cx: &mut Context<'_, Self>) {
        let Some(scan) = self.scan.take() else {
            return;
        };
        scan.cancel();
        // The poller stops at its next tick instead of taking the result.
        self.scan_epoch += 1;
        self.progress = scan.progress.snapshot();
        self.scan_elapsed = self.scan_started.map(|started| started.elapsed());
        self.scan_root.clone_from(&self.root_path);
        // Whatever was being walked is over, silent or not.
        self.silent = false;
        cx.notify();
    }

    /// Changing resource policy leaves the current scan and result intact;
    /// rescan, navigation to a new root and restart use the new fixed budget.
    pub fn set_power_efficiency(
        &mut self,
        preset: crate::power::PowerEfficiency,
        cx: &mut Context<'_, Self>,
    ) {
        self.power_menu = None;
        // Not offered here: it would run the same workers as the preset
        // below it, under a name that promises more.
        if !preset.available(self.cpu_threads) {
            cx.notify();
            return;
        }
        self.options.threads = preset.policy(self.cpu_threads);
        self.power_choice = Some(preset);
        let label = preset.label(self.cpu_threads);
        self.notice = Some(match self.power_settings_path.as_deref() {
            Some(path) => match crate::power::save(path, preset) {
                Ok(()) => (
                    format!("{label}，下次扫描起生效；r 立即重扫"),
                    Status::Success,
                ),
                Err(error) => (
                    format!("{label}，下次扫描起生效，但保存失败：{error}"),
                    Status::Warning,
                ),
            },
            None => (
                format!("{label}，下次扫描起生效；没有设置目录可保存"),
                Status::Warning,
            ),
        });
        cx.notify();
    }

    /// Open the Power Efficiency menu on the current preset, or close it.
    pub fn toggle_power_menu(&mut self, cx: &mut Context<'_, Self>) {
        use crate::power::PowerEfficiency;
        self.power_menu = if self.power_menu.is_some() {
            None
        } else {
            // On the current preset, or the nearest one below it that this
            // machine offers: a custom count starts from Balanced.
            let current = self.power_choice.unwrap_or_default() as usize;
            (0..=current)
                .rev()
                .find(|&index| {
                    PowerEfficiency::ALL[index].available(self.cpu_threads)
                })
                .or(Some(0))
        };
        cx.notify();
    }

    /// Keys while the Power Efficiency menu is open, as the sibling menu
    /// takes them. The arrows step over presets this machine cannot offer.
    fn on_power_key(&mut self, key: &str, cx: &mut Context<'_, Self>) -> bool {
        use crate::power::PowerEfficiency;
        let Some(highlighted) = self.power_menu else {
            return false;
        };
        let cpus = self.cpu_threads;
        let offered: Vec<usize> = (0..PowerEfficiency::ALL.len())
            .filter(|&index| PowerEfficiency::ALL[index].available(cpus))
            .collect();
        let step = |forward: bool| {
            let next = if forward {
                offered.iter().find(|&&index| index > highlighted)
            } else {
                offered.iter().rev().find(|&&index| index < highlighted)
            };
            next.copied().unwrap_or(highlighted)
        };
        match key {
            "down" | "j" => self.power_menu = Some(step(true)),
            "up" | "k" => self.power_menu = Some(step(false)),
            "home" => self.power_menu = offered.first().copied(),
            "end" => self.power_menu = offered.last().copied(),
            "enter" | "space" => {
                self.set_power_efficiency(
                    PowerEfficiency::ALL[highlighted],
                    cx,
                );
            }
            "escape" => self.power_menu = None,
            _ => {
                self.power_menu = None;
                cx.notify();
                return false;
            }
        }
        cx.notify();
        true
    }

    /// Start a fresh scan, abandoning any walk still in progress.
    pub fn start_scan(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(scan) = &self.scan {
            scan.cancel();
        }
        self.scan_epoch += 1;
        let epoch = self.scan_epoch;
        self.progress = ScanSnapshot::default();
        self.scan_error = None;
        // A walk that starts now is what lands next: a restore meant for a
        // walk the reader has replaced would put back the wrong tree's state.
        self.refresh_restore = None;
        // A walk the reader started counts itself out loud.
        self.silent = false;
        // A widening or a root walk lands as a tree of its own; nothing is
        // spliced into the tree on screen.
        self.splice_at = None;
        // A new scan starts at its root; where it was is one `<` away.
        if !self.crumbs.is_empty() {
            self.remember();
        }
        discard(self.tree.take());
        self.crumbs.clear();
        self.legend_focus = None;
        self.selected = None;
        self.hovered = None;
        self.hovered_merged = None;
        self.view = View::default();
        self.cache = None;
        self.insights.clear();
        self.git.clear();
        self.clear_filter();
        self.scan_started = Some(Instant::now());
        self.scan_elapsed = None;
        self.scan_root.clone_from(&self.root_path);
        self.scan = Some(ScanHandle::spawn(
            self.root_path.clone(),
            self.options.clone(),
        ));
        Self::poll_scan(epoch, cx);
        cx.notify();
    }

    /// Rescan the directory on screen, not the whole scanned root: `r` inside
    /// a folder walks that folder again and the view stays where the reader
    /// is. At the scanned root this is the plain rescan, so `r` on a drive
    /// still walks the whole drive.
    ///
    /// `shift-r` is the wider one and keeps going through `start_scan`.
    fn rescan_here(&mut self, cx: &mut Context<'_, Self>) {
        self.refresh_here(cx);
    }

    /// `rescan_here` without the side effects a deliberate rescan has: the
    /// directory does not become the remembered start or a recent root,
    /// because the reader did not choose it — the app noticed it had changed.
    pub(crate) fn reload_here(&mut self, cx: &mut Context<'_, Self>) {
        // Spliced rather than re-scanned: coming back to the window must not
        // clear the tree and put the scanning panel up for a directory that
        // was only being looked at.
        self.splice_here(cx);
    }

    /// Walk the directory on screen again and put the result back where it
    /// belongs in the tree on screen: that one node is replaced, and every
    /// total above it re-derived, so the scanned root, the crumbs above it,
    /// the sibling lists they offer and the figures on screen stay as they
    /// were.
    ///
    /// The walk itself is the one a scan of that directory alone makes, so the
    /// work is what it was before; what changes is that its result is spliced
    /// into the tree instead of becoming a root of its own — which used to
    /// move the scanned root, redraw the progress figures from the folder, and
    /// take the `▾` off the crumbs above it.
    fn refresh_here(&mut self, cx: &mut Context<'_, Self>) {
        let here = self.current_path();
        self.legend_focus = None;
        if self.tree.is_none() || here == self.root_path {
            self.start_scan(cx);
            return;
        }
        self.splice_here(cx);
    }

    /// Walk the directory on screen and splice the result in, at any depth,
    /// the scanned root included: the tree on screen stays drawn until the
    /// walk lands, so nothing is cleared and no scanning panel takes over.
    /// This is what a change noticed on disk uses — `r` at the root still
    /// makes the plain rescan that redraws the figures from scratch.
    pub(crate) fn splice_here(&mut self, cx: &mut Context<'_, Self>) {
        if self.tree.is_none() {
            self.start_scan(cx);
            return;
        }
        let here = self.current_path();
        if let Some(scan) = &self.scan {
            scan.cancel();
        }
        self.scan_epoch += 1;
        let epoch = self.scan_epoch;
        self.scan_error = None;
        self.legend_focus = None;
        // Nobody asked for this walk: the status line says what it last
        // settled on, not that a scan is running. Its figures are left as
        // they are until the walk lands, so the line never counts a walk the
        // reader did not start.
        self.silent = true;
        // A restore meant for a walk this one replaces would put back the
        // wrong state; a caller that has one of its own sets it afterwards.
        self.refresh_restore = None;
        self.scan_started = Some(Instant::now());
        self.splice_at = Some(self.crumbs.clone());
        self.scan = Some(ScanHandle::spawn(here, self.options.clone()));
        Self::poll_scan(epoch, cx);
        cx.notify();
    }

    /// Put a freshly walked directory back where it belongs in the tree on
    /// screen: that node takes the walk's children and figures, and every
    /// total above it is re-derived from those leaves — which is what keeps
    /// the scanned root's totals, the drive's free space and the percentages
    /// the same questions they were before.
    fn land_subtree(
        &mut self,
        crumbs: &[usize],
        fresh: Node,
        cx: &mut Context<'_, Self>,
    ) {
        // Taken apart once, so the walk's children move into the tree rather
        // than being copied node by node.
        let Node {
            children,
            bytes,
            files,
            dirs,
            modified,
            reclaim,
            read_error,
            ..
        } = fresh;
        let here = self.current_path();
        let selected = self.selected_path();
        let restore = self.refresh_restore.take();
        // The layout cache holds tiles cut from the tree about to change.
        self.cache = None;
        let Some(tree) = self.tree.take() else {
            return;
        };
        // The only reader of the tree: patch it in place instead of copying
        // a drive's worth of nodes.
        let mut root = match Arc::try_unwrap(tree) {
            Ok(root) => root,
            Err(shared) => Node::clone(&shared),
        };
        let Some(node) = node_at_mut(&mut root, crumbs) else {
            self.tree = Some(Arc::new(root));
            return;
        };
        node.children = children;
        node.bytes = bytes;
        node.files = files;
        node.dirs = dirs;
        node.modified = modified;
        node.reclaim = reclaim;
        node.read_error = read_error;
        // Re-derived bottom-up, which also re-orders each level by the metric:
        // the indices above may have moved, so the directory and the selection
        // are found again by path below.
        let metric = self.options.metric;
        aggregate(&mut root, metric);
        self.marks.refresh(&self.root_path, &root, metric);
        self.tree = Some(Arc::new(root));
        self.refresh_insights();
        self.scanned_at = now_seconds();
        self.scan_elapsed = self.scan_started.map(|started| started.elapsed());
        if let Some(crumbs) = self.crumbs_for_path(&here) {
            self.crumbs = crumbs;
        } else {
            // The directory on screen is gone: fall back to the nearest
            // ancestor this tree still has, rather than keeping indices that
            // now address a stranger.
            let mut crumbs = self.crumbs.clone();
            while !crumbs.is_empty() {
                crumbs.pop();
                if self.node_at(&crumbs).is_some() {
                    break;
                }
            }
            self.crumbs = crumbs;
        }
        self.selected = selected.and_then(|path| self.crumbs_for_path(&path));
        if let Some(view) = restore.and_then(|restore| restore.view) {
            self.view = view;
        }
        self.transition = None;
        self.forget_hover();
        cx.notify();
    }

    /// The window came back to the front: if what the directory on screen
    /// holds has changed while it was in the background — a file added,
    /// renamed or deleted in Explorer, or edited — walk it again, so the view
    /// catches up without `r`.
    ///
    /// Only the directory on screen is compared, one level deep: measuring a
    /// whole drive to answer "did anything change" is what a backgrounded
    /// window must not do.
    pub fn reload_if_changed(&mut self, cx: &mut Context<'_, Self>) {
        // A dialog, a removal or a walk of its own owns the tree: leaving
        // those alone keeps the reload from tearing down work in progress.
        if self.screen != Screen::Explore
            || self.confirm_open
            || self.volumes_open
            || self.recent_open
            || self.power_menu.is_some()
            || self.crumb_menu.is_some()
            || self.root_menu.is_some()
            || self.run.is_some()
            || self.scan.is_some()
        {
            return;
        }
        // The frame that opens the window activates it: one comparison, not
        // one per activation in a burst.
        let now = Instant::now();
        if self.last_refresh_check.is_some_and(|at| {
            now.duration_since(at) < Duration::from_millis(500)
        }) {
            return;
        }
        self.last_refresh_check = Some(now);
        if !self.listing_changed() {
            return;
        }
        // A filter is a question about the tree that is about to be replaced;
        // answering it again is the reader's call, so the reload waits for `r`.
        if self.matches.is_some() || self.filter_applied || self.find_open {
            self.notice =
                Some(("目录已变化 · 按 r 重扫".to_string(), Status::Warning));
            cx.notify();
            return;
        }
        let restore = RefreshRestore {
            here: Some(self.current_path()),
            selected: self.selected_path(),
            view: Some(self.view),
        };
        // Captured first: the reload starts a walk, and a walk drops any
        // restore a broken-off one had left behind.
        self.reload_here(cx);
        self.refresh_restore = Some(restore);
    }

    /// Whether the directory on screen differs from the tree that drew it:
    /// names added, dropped or renamed, or a file whose write time moved. One
    /// `read_dir` of the directory itself, no walking below it.
    ///
    /// A file's length is not compared. The tree stores the blocks a file
    /// occupies — a 1,000 byte file in a 4 KiB cluster is 4,096 there — while
    /// `metadata` reports the length, so the two disagree for every file that
    /// is not a whole number of clusters, and every visit to the window would
    /// walk the directory again. The write time moves with the contents, so it
    /// is what says whether a file still holds what it held.
    pub(crate) fn listing_changed(&self) -> bool {
        let Some(node) = self.current() else {
            return false;
        };
        let Ok(read) = fs::read_dir(self.current_path()) else {
            // Gone or unreadable: the tree cannot be right about it.
            return true;
        };
        // One pass over the directory and one lookup per name: a level of
        // thirty thousand entries must not be compared name against name.
        let mut on_disk: FxHashMap<String, (bool, bool, i64)> =
            FxHashMap::default();
        for entry in read.flatten() {
            let Ok(meta) = entry.metadata() else {
                // An entry whose facts cannot be read cannot be vouched for.
                return true;
            };
            let written = meta
                .modified()
                .ok()
                .and_then(|time| {
                    time.duration_since(std::time::UNIX_EPOCH).ok()
                })
                .map_or(0, |since| {
                    i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
                });
            let name = entry.file_name().to_string_lossy().into_owned();
            on_disk.insert(name, (meta.is_file(), meta.is_dir(), written));
        }
        for child in &node.children {
            let Some((is_file, _, written)) = on_disk.get(child.name.as_ref())
            else {
                // Deleted or renamed since the walk.
                return true;
            };
            // Only a file carries the walk's write time; a folder's own age
            // is not part of what the tree drew.
            if *is_file
                && child.kind == NodeKind::File
                && child.modified != 0
                && *written != child.modified
            {
                return true;
            }
        }
        // A file that appeared is a change the reader is looking for. A folder
        // may be one the walk skips on purpose — another volume, a cloud
        // placeholder, a directory it could not open — and walking such a
        // level on every visit is worse than waiting for `r`. So a folder
        // wakes the window only when the walk would have taken it: on this
        // volume, not a placeholder, and openable. Anything else is a folder
        // the reader made, which is exactly what they expect to come back
        // after an undo.
        let known: FxHashSet<&str> = node
            .children
            .iter()
            .map(|child| child.name.as_ref())
            .collect();
        let here = self.current_path();
        on_disk.iter().any(|(name, (is_file, is_dir, _))| {
            if known.contains(name.as_str()) {
                return false;
            }
            *is_file || (*is_dir && Self::listable_dir(&here.join(name)))
        })
    }

    /// Whether a folder the tree does not hold is one the walk would have
    /// taken. The walk skips three kinds: a folder on another volume, a cloud
    /// placeholder whose listing would make the provider fetch it, and one it
    /// could not open. A folder that is none of those is the reader's own, and
    /// the window should show it.
    #[cfg(windows)]
    fn listable_dir(path: &Path) -> bool {
        use std::os::windows::fs::MetadataExt as _;
        // `FILE_ATTRIBUTE_REPARSE_POINT`: a junction, a mounted folder or a
        // link. `RECALL_ON_OPEN` / `RECALL_ON_DATA_ACCESS`: entries that live
        // only in the cloud.
        const SKIP: u32 = 0x400 | 0x40_000 | 0x400_000;
        let Ok(meta) = fs::symlink_metadata(path) else {
            return false;
        };
        if !meta.is_dir() || meta.file_attributes() & SKIP != 0 {
            return false;
        }
        fs::read_dir(path).is_ok()
    }

    /// As above: a mount point elsewhere is a folder whose device differs
    /// from its parent's.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn listable_dir(path: &Path) -> bool {
        use std::os::unix::fs::MetadataExt as _;
        let Ok(meta) = fs::symlink_metadata(path) else {
            return false;
        };
        let Some(parent) = path.parent() else {
            return false;
        };
        let Ok(parent_meta) = fs::metadata(parent) else {
            return false;
        };
        if !meta.is_dir() || meta.dev() != parent_meta.dev() {
            return false;
        }
        fs::read_dir(path).is_ok()
    }

    /// `false` on macOS: an evicted iCloud or File Provider folder carries a
    /// flag `std` does not expose, and listing one would make the provider
    /// fetch it, so such a folder waits for `r` as it always has.
    #[cfg(target_os = "macos")]
    fn listable_dir(_path: &Path) -> bool {
        false
    }

    /// The selected entry as a path, so it survives a tree that renumbers.
    fn selected_path(&self) -> Option<PathBuf> {
        let selected = self.selected.as_ref()?;
        self.path_at(selected)
    }

    /// Put back what the reader had in hand once an automatic reload lands:
    /// the directory they were in, how far they were zoomed, what was
    /// selected. Anything the new tree no longer holds is simply dropped.
    fn restore_after_refresh(
        &mut self,
        restore: RefreshRestore,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(here) = restore.here
            && let Some(crumbs) = self.crumbs_for_path(&here)
        {
            self.crumbs = crumbs;
        }
        self.selected = restore
            .selected
            .and_then(|path| self.crumbs_for_path(&path));
        if let Some(view) = restore.view {
            self.view = view;
        }
        self.transition = None;
        self.forget_hover();
        cx.notify();
    }

    fn poll_scan(epoch: u64, cx: &Context<'_, Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(110))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| this.poll_scan_once(epoch, cx))
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    /// Drain the scan channel once. Returns whether the poller should keep
    /// ticking. Driven by the poll task above, and by the tests, which cannot
    /// wait on the test clock while a real worker thread walks a directory.
    pub(crate) fn poll_scan_once(
        &mut self,
        epoch: u64,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if epoch != self.scan_epoch {
            return false;
        }
        let Some(scan) = &self.scan else {
            return false;
        };
        let settled = scan.progress.snapshot();
        // A silent catch-up leaves the status line as it settled until its
        // walk lands, so the line never counts work nobody asked for.
        if !self.silent {
            self.progress.clone_from(&settled);
        }
        let Some(outcome) = scan.poll() else {
            cx.notify();
            return true;
        };
        match outcome {
            Ok(node) => {
                // The walk is over, silent or not.
                self.silent = false;
                // A walk that refreshes one directory does not become a tree
                // of its own: it lands inside the tree on screen.
                if let Some(crumbs) = self.splice_at.take() {
                    // The line catches up in one step, when the walk lands.
                    self.progress.clone_from(&settled);
                    self.land_subtree(&crumbs, node, cx);
                    self.scan = None;
                    self.progress.finished = true;
                    cx.notify();
                    return false;
                }
                // A widening scan lands on a new root: move the view up to it,
                // with the directory it came from selected.
                let came_from = (self.scan_root != self.root_path)
                    .then(|| self.root_path.clone());
                if came_from.is_some() {
                    self.clear_filter();
                    self.root_path.clone_from(&self.scan_root);
                    self.space = space_info(&self.root_path).ok();
                    self.device = device_for(&self.root_path);
                    self.file_table = file_table_readable(&self.root_path);
                }
                let metric = self.options.metric;
                self.marks.refresh(&self.root_path, &node, metric);
                discard(self.tree.replace(Arc::new(node)));
                self.cache = None;
                self.refresh_insights();
                self.scan_elapsed =
                    self.scan_started.map(|started| started.elapsed());
                if let Some(from) = came_from {
                    let crumbs = self.crumbs_for_path(&from);
                    self.crumbs.clear();
                    self.view = View::default();
                    self.transition = None;
                    self.forget_hover();
                    self.selected = crumbs.and_then(|crumbs| {
                        crumbs.first().map(|&top| vec![top])
                    });
                }
                // A widening lands on the folder that was left behind, but
                // what was highlighted inside it stays highlighted: scrolling
                // out is a change of view, not a change of selection.
                if let Some(keep) = self.widen_keep.take()
                    && let Some(crumbs) = self.crumbs_for_path(&keep)
                {
                    self.selected = Some(crumbs);
                    // What was left behind stays in hand: the next notch in
                    // goes back into it, so out and in are each other's
                    // inverse instead of following wherever the pointer is.
                    self.drill_path = Some(keep);
                }
                self.keep_selection_valid();
                // The path a click put in hand outlives the rescan: once it
                // resolves in the new tree the selection goes back to it, so
                // the wheel can pick the walk up where it stopped — widening
                // all the way out to a drive root included.
                if self.drill_path.is_some() {
                    let target = self
                        .drill_path
                        .clone()
                        .and_then(|path| self.crumbs_for_path(&path));
                    if target.is_none() {
                        self.drill_path = None;
                    }
                    self.selected.clone_from(&target);
                }
                self.prune_history();
                self.select_largest(cx);
                // An automatic reload puts back the folder, the zoom and the
                // selection the reader had; a deliberate scan keeps the
                // largest thing selected, as it always has.
                if let Some(restore) = self.refresh_restore.take() {
                    self.restore_after_refresh(restore, cx);
                }
            }
            Err(error) => self.scan_error = Some(error.to_string()),
        }
        self.scan = None;
        self.progress.finished = true;
        cx.notify();
        false
    }

    fn keep_selection_valid(&mut self) {
        let Some(tree) = &self.tree else {
            return;
        };
        if tree.resolve(&self.crumbs).is_none() {
            self.crumbs.clear();
        }
        if let Some(selected) = self.selected.clone()
            && tree.resolve(&selected).is_none()
        {
            self.selected = None;
        }
    }

    /// Space changes under us all the time; poll it so the meter is live
    /// without repainting when nothing moved.
    fn start_space_ticker(cx: &Context<'_, Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let interval = this
                    .update(cx, |this, _| {
                        if this.screen == Screen::Running {
                            Duration::from_millis(150)
                        } else {
                            Duration::from_millis(1200)
                        }
                    })
                    .unwrap_or(Duration::from_millis(1200));
                cx.background_executor().timer(interval).await;
                let ok = this
                    .update(cx, |this, cx| {
                        let path = this.root_path.clone();
                        let fresh = space_info(&path).ok();
                        if fresh != this.space {
                            this.space = fresh;
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !ok {
                    break;
                }
            }
        })
        .detach();
    }

    /// The watch on the directory on screen, looked at four times a second:
    /// it follows a walk into another directory, and walks that directory
    /// again once the events from elsewhere have settled. Cheap when idle —
    /// two flags — and silent when it fires: the tree stays drawn until the
    /// new one is spliced in where it stands.
    fn start_watch_ticker(cx: &Context<'_, Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let ok = this.update(cx, Self::watch_tick_once).is_ok();
                if !ok {
                    break;
                }
            }
        })
        .detach();
    }

    /// One look at the watch. Only the directory on screen is followed; a
    /// dialog, a removal or a walk of its own owns the tree, so the events
    /// stay flagged and the walk happens once that work is done.
    fn watch_tick_once(&mut self, cx: &mut Context<'_, Self>) {
        if self.screen != Screen::Explore || self.tree.is_none() {
            return;
        }
        let here = self.current_path();
        if self.watch.as_ref().is_none_or(|watch| watch.path != here) {
            self.watch = crate::watch::LayerWatch::start(&here);
        }
        if self.confirm_open || self.run.is_some() || self.scan.is_some() {
            return;
        }
        let Some(watch) = &self.watch else {
            return;
        };
        if watch.take_if_settled() {
            self.splice_here(cx);
        }
    }

    // ── navigation ──────────────────────────────────────────────────────
    pub fn tree(&self) -> Option<&Node> {
        self.tree.as_deref()
    }

    /// The node the treemap is currently rooted at.
    pub fn current(&self) -> Option<&Node> {
        self.tree
            .as_ref()
            .and_then(|tree| tree.resolve(&self.crumbs))
    }

    pub fn node_at(&self, crumbs: &[usize]) -> Option<&Node> {
        self.tree.as_ref().and_then(|tree| tree.resolve(crumbs))
    }

    pub fn path_at(&self, crumbs: &[usize]) -> Option<PathBuf> {
        let tree = self.tree.as_ref()?;
        Some(path_of(&self.root_path, tree, crumbs))
    }

    /// Path of the directory currently drawn.
    pub fn current_path(&self) -> PathBuf {
        self.path_at(&self.crumbs)
            .unwrap_or_else(|| self.root_path.clone())
    }

    /// Note the directory on screen as the one the next launch opens: the
    /// folder being looked at, not the scanned root, so walking into a
    /// subdirectory is what a later launch comes back to.
    fn remember_dir(&self) {
        crate::location::save(&self.current_path());
    }

    /// Breadcrumb labels from the scanned root to the current directory.
    /// The trail, from `/`: the directories above the scanned root, which
    /// widen the scan, then the root and the path into the tree.
    pub fn breadcrumbs(&self) -> Vec<(String, Crumb)> {
        let mut trail: Vec<(String, Crumb)> = self
            .root_path
            .ancestors()
            .skip(1)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|path| (crumb_label(path), Crumb::Above(path.to_path_buf())))
            .collect();
        trail.push((crumb_label(&self.root_path), Crumb::Tree(Vec::new())));
        let Some(tree) = &self.tree else {
            return trail;
        };
        let mut crumbs: Vec<usize> = Vec::new();
        for &index in &self.crumbs {
            let Some(node) =
                tree.resolve(&crumbs).and_then(|node| node.child(index))
            else {
                break;
            };
            crumbs.push(index);
            trail.push((node.name.to_string(), Crumb::Tree(crumbs.clone())));
        }
        trail
    }

    /// The children of `parent` in the current sort order, for a sibling
    /// menu, and how many more there are beyond [`SIBLING_ROWS`].
    pub fn siblings(&self, parent: &[usize]) -> (Vec<Sibling>, usize) {
        let metric = self.options.metric;
        let Some(node) = self.node_at(parent) else {
            return (Vec::new(), 0);
        };
        let mut rows: Vec<Sibling> = node
            .children
            .iter()
            .enumerate()
            .map(|(index, child)| Sibling {
                index,
                name: child.name.to_string(),
                value: child.value(metric),
                category: child.category,
                is_dir: child.is_dir(),
            })
            .collect();
        // The list takes the reader's sort; the metric only decides what the
        // figure beside each name means.
        let sort = self.sort;
        rows.sort_by(|left, right| {
            sort.cmp_nodes(
                &node.children[left.index],
                &node.children[right.index],
            )
        });
        let more = rows.len().saturating_sub(SIBLING_ROWS);
        rows.truncate(SIBLING_ROWS);
        (rows, more)
    }

    /// Open the sibling menu for the crumb at `crumbs` (not the root).
    pub fn open_crumb_menu(
        &mut self,
        crumbs: &[usize],
        cx: &mut Context<'_, Self>,
    ) {
        let Some((&current, parent)) = crumbs.split_last() else {
            return;
        };
        let (rows, _) = self.siblings(parent);
        let highlighted = rows
            .iter()
            .position(|row| row.index == current)
            .unwrap_or(0);
        self.crumb_menu = Some(CrumbMenu {
            parent: parent.to_vec(),
            current,
            highlighted,
        });
        // One menu at a time: the root's own list is the other one.
        self.root_menu = None;
        cx.notify();
    }

    /// Go to a sibling: into it when it is a directory, beside it (selected)
    /// when it is a file.
    pub fn choose_sibling(
        &mut self,
        parent: &[usize],
        index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        self.crumb_menu = None;
        let mut crumbs = parent.to_vec();
        crumbs.push(index);
        if self.node_at(&crumbs).is_some_and(Node::is_dir) {
            self.go_to(crumbs, cx);
        } else {
            self.reveal(crumbs, cx);
        }
    }

    /// The directory that holds the scanned root, when one does: a drive's
    /// own root has no siblings to offer.
    pub fn root_parent(&self) -> Option<&Path> {
        root_parent_of(&self.root_path)
    }

    /// What the directory on screen holds: bytes, files and directories. At
    /// the scanned root that is the whole walk; a walk still running reports
    /// what it has so far.
    pub fn totals(&self) -> (u64, u64, u64) {
        match self.current() {
            Some(node) => (node.bytes, node.files, u64::from(node.dirs)),
            None => {
                (self.progress.bytes, self.progress.files, self.progress.dirs)
            }
        }
    }

    /// Open the folders beside the scanned root — the ones in the directory
    /// that holds it. The scan never entered that directory, so the names come
    /// from `read_dir` as the menu opens and no size is claimed for them.
    pub fn open_root_menu(&mut self, cx: &mut Context<'_, Self>) {
        if self.root_menu.take().is_some() {
            cx.notify();
            return;
        }
        let Some(parent) = self.root_parent().map(Path::to_path_buf) else {
            return;
        };
        let here = self
            .root_path
            .file_name()
            .map(|name| name.to_string_lossy().to_string());
        let mut entries: Vec<RootEntry> = fs::read_dir(&parent)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter(|entry| {
                self.options.include_hidden || !is_hidden(&entry.path())
            })
            .map(|entry| RootEntry {
                name: entry.file_name().to_string_lossy().to_string(),
                path: entry.path(),
            })
            .collect();
        entries.sort_by_key(|entry| entry.name.to_lowercase());
        let current = here
            .and_then(|here| {
                entries.iter().position(|entry| entry.name == here)
            })
            .unwrap_or(0);
        self.root_menu = Some(RootMenu {
            parent,
            entries,
            current,
            highlighted: current,
        });
        cx.notify();
    }

    /// Move the scanned root to a folder beside it: that folder is what the
    /// window shows and what a later launch opens.
    pub fn choose_root(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let Some(menu) = self.root_menu.take() else {
            return;
        };
        let Some(entry) = menu.entries.get(index) else {
            return;
        };
        if entry.path == self.root_path {
            cx.notify();
            return;
        }
        let path = entry.path.clone();
        self.set_root(path, cx);
    }

    /// Keys while the root's sibling menu is open: it owns the arrows, Enter
    /// and Escape, and any other key closes it before acting.
    fn on_root_menu_key(
        &mut self,
        key: &str,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let Some(menu) = self.root_menu.clone() else {
            return false;
        };
        let last = menu.entries.len().saturating_sub(1);
        match key {
            "down" | "j" => {
                self.set_root_highlight((menu.highlighted + 1).min(last));
            }
            "up" | "k" => {
                self.set_root_highlight(menu.highlighted.saturating_sub(1));
            }
            "home" => self.set_root_highlight(0),
            "end" => self.set_root_highlight(last),
            "enter" | "space" | "right" | "l" => {
                self.choose_root(menu.highlighted, cx);
            }
            "escape" | "left" | "h" => self.root_menu = None,
            _ => {
                self.root_menu = None;
                cx.notify();
                return false;
            }
        }
        cx.notify();
        true
    }

    const fn set_root_highlight(&mut self, row: usize) {
        if let Some(menu) = &mut self.root_menu {
            menu.highlighted = row;
        }
    }

    /// Keys while a sibling menu is open: it owns the arrows, Enter and
    /// Escape, and any other key closes it before acting.
    fn on_menu_key(&mut self, key: &str, cx: &mut Context<'_, Self>) -> bool {
        let Some(menu) = self.crumb_menu.clone() else {
            return false;
        };
        let (rows, _) = self.siblings(&menu.parent);
        let last = rows.len().saturating_sub(1);
        match key {
            "down" | "j" => {
                self.set_highlight((menu.highlighted + 1).min(last));
            }
            "up" | "k" => {
                self.set_highlight(menu.highlighted.saturating_sub(1));
            }
            "home" => self.set_highlight(0),
            "end" => self.set_highlight(last),
            "enter" | "space" | "right" | "l" => {
                if let Some(row) = rows.get(menu.highlighted) {
                    self.choose_sibling(&menu.parent, row.index, cx);
                }
            }
            "escape" | "left" | "h" => self.crumb_menu = None,
            _ => {
                self.crumb_menu = None;
                cx.notify();
                return false;
            }
        }
        cx.notify();
        true
    }

    const fn set_highlight(&mut self, row: usize) {
        if let Some(menu) = &mut self.crumb_menu {
            menu.highlighted = row;
        }
    }

    /// Descend into the selected tile, or into the largest child of the
    /// current root when nothing is selected.
    pub fn descend(&mut self, cx: &mut Context<'_, Self>) {
        // The merged tail is not an entry of its own: it stands for the first
        // child it swallowed, so entering acts on that instead of on the
        // directory the tile is drawn in — which is where the reader already
        // is, and used to make the tile a dead end.
        if let Some(pick) = self.others_pick.take()
            && self.node_at(&pick).is_some()
        {
            self.open_or_enter(pick, cx);
            return;
        }
        let target = match self.selected.clone() {
            // Enter what is selected, however deep: a directory opens itself,
            // a file opens the directory holding it.
            Some(selected) if selected.len() > self.crumbs.len() => {
                if self.node_at(&selected).is_some_and(Node::is_dir) {
                    selected
                } else {
                    selected[..selected.len() - 1].to_vec()
                }
            }
            // Nothing below the root is selected: the largest entry.
            _ => match self.current().and_then(Node::largest_child) {
                Some(index) => {
                    let mut crumbs = self.crumbs.clone();
                    crumbs.push(index);
                    crumbs
                }
                None => return,
            },
        };
        let from = self.tile_body(&target).map(|rect| self.view.project(rect));
        self.enter(target, from, false, cx);
    }

    /// What the merged tail does when it is acted on: a directory opens
    /// itself, a file goes to whatever program owns its type.
    fn open_or_enter(
        &mut self,
        target: Vec<usize>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.node_at(&target).is_some_and(Node::is_dir) {
            let from =
                self.tile_body(&target).map(|rect| self.view.project(rect));
            self.enter(target, from, false, cx);
        } else {
            self.select(Some(target.clone()), cx);
            self.open_target(&target, cx);
        }
    }

    /// Go inside one child of the current root, so that it fills the viewport.
    ///
    /// `from` is where the child was on screen, when the caller knows it.
    /// Make `target` — any directory below the current root — the root.
    ///
    /// `from` is where that directory's contents were on screen, so the
    /// transition grows them from exactly there into the full viewport.
    fn enter(
        &mut self,
        target: Vec<usize>,
        from: Option<Rect>,
        keep_selection: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if target.len() <= self.crumbs.len()
            || !target.starts_with(&self.crumbs)
        {
            return;
        }
        let Some(node) = self.node_at(&target) else {
            return;
        };
        if !node.is_dir() || node.children.is_empty() {
            return;
        }
        self.remember();
        // Walking down a path keeps the tile the reader picked selected, so
        // the next notch still knows where it is heading; every other way in
        // selects the directory it entered.
        self.selected = if keep_selection {
            // The path the click put in hand decides where the walk goes, so
            // it decides what stays selected: crumbs a rescan renumbered are
            // not trusted here.
            self.drill_path
                .clone()
                .and_then(|path| self.crumbs_for_path(&path))
                .filter(|selected| {
                    selected.starts_with(&target) && *selected != target
                })
                .or_else(|| {
                    self.selected.clone().filter(|selected| {
                        selected.starts_with(&target) && *selected != target
                    })
                })
                .or_else(|| Some(target.clone()))
        } else {
            Some(target.clone())
        };
        self.crumbs = target;
        self.legend_focus = None;
        self.drill = None;
        self.remember_dir();
        self.forget_hover();
        self.cache = None;
        let area = self.treemap_size.get();
        let src = from.unwrap_or_else(|| self.view.visible_base(area));
        self.view = View::IDENTITY;
        let dst = Rect::new(
            0.0,
            0.0,
            area.width.as_f32().max(1.0),
            area.height.as_f32().max(1.0),
        );
        self.transition = Some(LayoutTransition::new(src, dst));
        cx.notify();
    }

    /// Where a drawn directory's contents sit: its tile below the name band.
    /// This, not the whole tile, is the region its children occupy, so it is
    /// what a transition into or out of it has to map.
    pub fn tile_body(&mut self, crumbs: &[usize]) -> Option<Rect> {
        let tile =
            self.layout()?.iter().find(|tile| tile.crumbs() == crumbs)?;
        Some(match tile.header {
            Some(header) => Rect::new(
                tile.rect.x,
                header.bottom(),
                tile.rect.w,
                tile.rect.bottom() - header.bottom(),
            ),
            None => tile.rect,
        })
    }

    /// The directory one level below the root, on the way to the tile under a
    /// viewport point: what a notch goes into.
    ///
    /// One level, not the deepest one under the pointer: a notch out leaves
    /// one level, so a notch in has to enter one level, or the two directions
    /// stop being each other's inverse and the wheel jumps over directories
    /// the reader never saw.
    fn step_target(&mut self, x: f32, y: f32) -> Option<Vec<usize>> {
        let hovered = self.tile_at(x, y)?;
        if hovered.len() <= self.crumbs.len() {
            return None;
        }
        let next = hovered[..=self.crumbs.len()].to_vec();
        let enterable = self
            .node_at(&next)
            .is_some_and(|node| node.is_dir() && !node.children.is_empty());
        if !enterable {
            return None;
        }
        // It has to be the tile that was pointed at, not a directory that
        // merely sits on the same path but was never drawn.
        let drawn = self.layout().is_some_and(|tiles| {
            tiles.iter().any(|tile| tile.crumbs() == next.as_slice())
        });
        drawn.then_some(next)
    }

    /// The directory one level below the current root on the path to the
    /// selection: where a zoom notch on the selected tile goes next.
    ///
    /// `None` when nothing below the root is selected, when the selection is
    /// no longer in the tree on screen, or when the next level is a file or an
    /// empty directory, which have nothing inside to show.
    fn drill_target(&self) -> Option<Vec<usize>> {
        let target = self.crumbs_for_path(self.drill_path.as_ref()?)?;
        if target.len() <= self.crumbs.len()
            || !target.starts_with(&self.crumbs)
        {
            return None;
        }
        let next = target[..=self.crumbs.len()].to_vec();
        let enterable = self
            .node_at(&next)
            .is_some_and(|node| node.is_dir() && !node.children.is_empty());
        enterable.then_some(next)
    }

    /// Ascend to the parent directory, keeping the directory we came from in
    /// view so the motion reads as zooming out.
    pub fn ascend(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(parent_crumbs) = self.parent_crumbs() {
            self.ascend_to(parent_crumbs, false, cx);
        }
    }

    /// Go up one level from the bottom of the zoom: normally a step back
    /// inside the drawn tree, and at the scanned root — which is the
    /// directory the last session ended in — a widening of the scan to the
    /// folder that holds it, the same move as clicking that folder in the
    /// breadcrumb. Without this the wheel upwards stopped dead at the root
    /// while the wheel downwards still went in, which read as a bug.
    fn ascend_or_widen(&mut self, cx: &mut Context<'_, Self>) {
        if !self.crumbs.is_empty() {
            // Backing out of the levels the wheel came down keeps the tile the
            // reader picked in hand, so scrolling the other way resumes the
            // walk instead of stranding them where they turned around.
            let keep = self.drill_path.is_some();
            if let Some(parent_crumbs) = self.parent_crumbs() {
                self.ascend_to(parent_crumbs, keep, cx);
            }
            return;
        }
        if let Some(parent) = self.root_path.parent().map(Path::to_path_buf) {
            self.widen_to(parent, cx);
        }
    }

    /// Make `ancestor`, a directory above the current root, the root.
    ///
    /// The directory we leave shrinks back into its tile when that tile is
    /// drawn at the new level; from further up it is too small to track, and
    /// the new level simply lands.
    fn ascend_to(
        &mut self,
        ancestor: Vec<usize>,
        keep_selection: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.remember();
        // The region we are looking at now, and where it sits in the layout
        // we are going back to.
        let area = self.treemap_size.get();
        let child_crumbs = self.crumbs.clone();
        let src = self.view.visible_base(area);
        self.crumbs.clone_from(&ancestor);
        self.legend_focus = None;
        self.drill = None;
        // Walking back out along the path the wheel came down holds on to the
        // target and to the walk; any other way up selects what is entered.
        if !keep_selection {
            self.drill_path = None;
        }
        self.forget_hover();
        self.cache = None;
        self.selected = if keep_selection {
            self.selected
                .clone()
                .filter(|selected| {
                    selected.starts_with(&ancestor) && *selected != ancestor
                })
                .or_else(|| Some(ancestor.clone()))
        } else {
            Some(ancestor)
        };
        self.view = View::IDENTITY;
        self.remember_dir();
        self.transition = self
            .tile_body(&child_crumbs)
            .filter(|rect| rect.w > 1.0 && rect.h > 1.0)
            .map(|dst| LayoutTransition::new(src, dst));
        cx.notify();
    }

    /// The crumbs of the parent of the current root, if any.
    pub fn parent_crumbs(&self) -> Option<Vec<usize>> {
        if self.crumbs.is_empty() {
            None
        } else {
            Some(self.crumbs[..self.crumbs.len() - 1].to_vec())
        }
    }

    /// Jump straight to a crumb from the breadcrumb bar.
    ///
    /// A jump can skip several levels, so there is no single region to move:
    /// it lands immediately, the way selecting a folder does.
    pub fn go_to(&mut self, crumbs: Vec<usize>, cx: &mut Context<'_, Self>) {
        self.crumb_menu = None;
        // A reveal in the directory on screen goes nowhere.
        if crumbs != self.crumbs {
            self.remember();
        }
        self.crumbs.clone_from(&crumbs);
        self.legend_focus = None;
        self.drill = None;
        self.drill_path = None;
        self.selected = Some(crumbs);
        self.forget_hover();
        self.view = View::IDENTITY;
        self.transition = None;
        self.cache = None;
        cx.notify();
    }

    /// Note the directory on screen as one to come back to, before leaving
    /// it. A new departure ends whatever was ahead, as in a browser.
    fn remember(&mut self) {
        if self.tree.is_none() {
            return;
        }
        let here = self.current_path();
        if self.history.back.last() != Some(&here) {
            self.history.back.push(here);
        }
        if self.history.back.len() > HISTORY_DEPTH {
            self.history.back.remove(0);
        }
        self.history.forward.clear();
    }

    /// Drop what a new tree no longer holds: a removed directory, or one
    /// outside a new root. What is left always resolves, so `<` and `>` are
    /// enabled exactly when they would go somewhere.
    fn prune_history(&mut self) {
        let mut history = std::mem::take(&mut self.history);
        history
            .back
            .retain(|path| self.crumbs_for_path(path).is_some());
        history
            .forward
            .retain(|path| self.crumbs_for_path(path).is_some());
        self.history = history;
    }

    /// Whether `<` would go anywhere: what drives its button's disabled state.
    pub fn can_go_back(&self) -> bool {
        self.history_target(true).is_some()
    }

    /// Whether `>` would go anywhere.
    pub fn can_go_forward(&self) -> bool {
        self.history_target(false).is_some()
    }

    /// `<`: the directory on screen before this one.
    pub fn go_back(&mut self, cx: &mut Context<'_, Self>) {
        self.step_history(true, cx);
    }

    /// `>`: undo a `<`.
    pub fn go_forward(&mut self, cx: &mut Context<'_, Self>) {
        self.step_history(false, cx);
    }

    /// Where `<` (or `>`) would go, and its place on that stack: the newest
    /// entry that is somewhere else. An entry can be where we already are,
    /// after a widening that was superseded; it is skipped rather than spend
    /// a click on nothing. Every other entry resolves, being pruned whenever
    /// a tree lands.
    pub fn history_target(&self, back: bool) -> Option<(usize, Vec<usize>)> {
        self.tree.as_ref()?;
        let stack = if back {
            &self.history.back
        } else {
            &self.history.forward
        };
        stack.iter().enumerate().rev().find_map(|(at, path)| {
            self.crumbs_for_path(path)
                .filter(|crumbs| *crumbs != self.crumbs)
                .map(|crumbs| (at, crumbs))
        })
    }

    fn step_history(&mut self, back: bool, cx: &mut Context<'_, Self>) {
        let Some((at, target)) = self.history_target(back) else {
            return;
        };
        let here = self.current_path();
        let mut history = std::mem::take(&mut self.history);
        let (from, to) = if back {
            (&mut history.back, &mut history.forward)
        } else {
            (&mut history.forward, &mut history.back)
        };
        from.truncate(at);
        to.push(here);
        // The move is an ordinary one, animation and all; it records itself
        // like any other, so the stacks are put back afterwards.
        self.travel(target, cx);
        self.history = history;
        cx.notify();
    }

    /// Go to `target` with the motion that fits: grow into a directory
    /// below, shrink back out to one above, or land on one beside.
    fn travel(&mut self, target: Vec<usize>, cx: &mut Context<'_, Self>) {
        let enterable = self
            .node_at(&target)
            .is_some_and(|node| node.is_dir() && !node.children.is_empty());
        if target.len() > self.crumbs.len()
            && target.starts_with(&self.crumbs)
            && enterable
        {
            let from =
                self.tile_body(&target).map(|rect| self.view.project(rect));
            self.enter(target, from, false, cx);
        } else if target.len() < self.crumbs.len()
            && self.crumbs.starts_with(&target)
        {
            self.ascend_to(target, false, cx);
        } else {
            self.go_to(target, cx);
        }
    }

    /// Show `crumbs` in its directory, selected: what a "worth a look" row
    /// or a found name does.
    pub fn reveal(&mut self, crumbs: Vec<usize>, cx: &mut Context<'_, Self>) {
        let parent = crumbs[..crumbs.len().saturating_sub(1)].to_vec();
        self.go_to(parent, cx);
        self.selected = Some(crumbs);
        self.pointer_active = false;
        cx.notify();
    }

    /// Select the tile at `crumbs` without changing the root.
    pub fn select(
        &mut self,
        crumbs: Option<Vec<usize>>,
        cx: &mut Context<'_, Self>,
    ) {
        self.selected = crumbs;
        // Any other way of selecting drops what the merged tail stood for,
        // and starts the walk down to the new selection from the top.
        self.others_pick = None;
        self.drill = None;
        self.drill_path = None;
        self.widen_keep = None;
        cx.notify();
    }

    /// Select what a click landed on. This is the one way of selecting that
    /// lets the wheel walk down to the selection: the click says which path
    /// is in hand, and each notch then goes one level further in.
    pub fn select_by_click(
        &mut self,
        crumbs: Option<Vec<usize>>,
        cx: &mut Context<'_, Self>,
    ) {
        let path = crumbs.as_deref().and_then(|crumbs| self.path_at(crumbs));
        self.select(crumbs, cx);
        self.drill_path = path;
    }

    /// Move the selection geometrically, falling back to the parent at an edge.
    /// The tile a key acts on: under the pointer if the pointer moved last,
    /// otherwise the keyboard selection.
    pub fn action_target(&self) -> Option<Vec<usize>> {
        if self.pointer_active {
            // The merged tail stands for its first child, exactly as it does
            // under the mouse: marking the directory it is drawn in would
            // mark everything the reader happens to be looking at.
            if let Some((_, first)) = &self.hovered_merged {
                return Some(first.clone());
            }
            self.hovered.clone().or_else(|| self.selected.clone())
        } else {
            self.selected.clone()
        }
    }

    /// Make the pointed-at tile the selection before a key acts, so marking,
    /// opening and arrow movement all start from what the user is looking at.
    fn adopt_pointer_target(&mut self) {
        if self.pointer_active
            && let Some(hovered) = self.hovered.clone()
        {
            // Over the merged tail the pointer is on a tile that stands for
            // its first child, so that child is what a key acts on.
            self.selected = Some(match self.hovered_merged.clone() {
                Some((_, first)) => first,
                None => hovered,
            });
        }
    }

    /// After the layout changes under a still pointer, its hover is stale
    /// until the pointer moves again.
    fn forget_hover(&mut self) {
        self.hovered = None;
        self.hovered_merged = None;
        self.pointer_active = false;
    }

    pub fn move_selection(
        &mut self,
        direction: Direction,
        cx: &mut Context<'_, Self>,
    ) {
        self.pointer_active = false;
        let area = self.treemap_size.get();
        let _ = area;
        let Some(tiles) = self.layout().map(<[Tile]>::to_vec) else {
            return;
        };
        let Some(current) = self.selected.clone() else {
            if let Some(first) = tiles.first() {
                let crumbs = first.crumbs().to_vec();
                self.select(Some(crumbs), cx);
            }
            return;
        };
        let Some(from) = tiles
            .iter()
            .find(|tile| tile.crumbs() == current.as_slice())
            .map(|tile| self.view.project(tile.rect))
        else {
            return;
        };

        // Same-depth neighbours only: stepping into a child by arrow key would
        // make the depth of the selection impossible to predict.
        let depth = current.len();
        let mut best: Option<(f32, Vec<usize>)> = None;
        for tile in &tiles {
            let crumbs = tile.crumbs();
            if crumbs.len() != depth || crumbs == current.as_slice() {
                continue;
            }
            let rect = self.view.project(tile.rect);
            let Some(gap) = direction.gap(&from, &rect) else {
                continue;
            };
            let offset = direction.offset(&from, &rect);
            let score = offset.mul_add(2.5, gap);
            if best.as_ref().is_none_or(|(existing, _)| score < *existing) {
                best = Some((score, crumbs.to_vec()));
            }
        }

        if let Some((_, crumbs)) = best {
            self.select(Some(crumbs), cx);
        } else if direction.is_backwards()
            && let Some(parent) = self.parent_crumbs()
        {
            self.select(Some(parent), cx);
        }
    }

    /// Select the next sibling in the current sort order: by default the
    /// next-largest by the active metric. Scanning a directory for space is
    /// exactly this walk.
    pub fn cycle_sibling(&mut self, step: isize, cx: &mut Context<'_, Self>) {
        self.pointer_active = false;
        let siblings = self.ranked_siblings();
        if siblings.is_empty() {
            return;
        }
        let current = self.selected.as_ref().and_then(|selected| {
            siblings
                .iter()
                .position(|crumbs| crumbs.as_slice() == selected.as_slice())
        });
        let next = match current {
            Some(index) => {
                let len = siblings.len().cast_signed();
                (((index.cast_signed() + step) % len + len) % len) as usize
            }
            None if step >= 0 => 0,
            None => siblings.len() - 1,
        };
        self.select(Some(siblings[next].clone()), cx);
    }

    fn ranked_siblings(&self) -> Vec<Vec<usize>> {
        let parent = self.selected.as_ref().map_or_else(
            || self.crumbs.clone(),
            |selected| {
                if selected.len() <= self.crumbs.len() {
                    self.crumbs.clone()
                } else {
                    selected[..selected.len() - 1].to_vec()
                }
            },
        );
        let Some(node) = self.node_at(&parent) else {
            return Vec::new();
        };
        let sort = self.sort;
        let mut indices: Vec<usize> = (0..node.children.len()).collect();
        indices.sort_by(|&left, &right| {
            sort.cmp_nodes(&node.children[left], &node.children[right])
        });
        indices
            .into_iter()
            .map(|index| {
                let mut crumbs = parent.clone();
                crumbs.push(index);
                crumbs
            })
            .collect()
    }

    /// Mark or unmark the current selection.
    pub fn toggle_mark_selected(&mut self, cx: &mut Context<'_, Self>) {
        let Some(crumbs) = self.selected.clone() else {
            return;
        };
        if crumbs.is_empty() {
            self.notice = Some((
                "扫描根目录不能删除；请先进入一个子目录".into(),
                Status::Warning,
            ));
            cx.notify();
            return;
        }
        self.toggle_mark(&crumbs, cx);
    }

    /// Mark or unmark the node at `crumbs`.
    ///
    /// A mark covers everything beneath it, since removing a directory takes
    /// its contents with it: marking a directory absorbs the marks already
    /// inside it, and a path inside a marked directory cannot be marked or
    /// kept on its own — it says which mark it goes with instead.
    pub fn toggle_mark(
        &mut self,
        crumbs: &[usize],
        cx: &mut Context<'_, Self>,
    ) {
        let Some(target) = self.target_at(crumbs) else {
            return;
        };
        self.notice = None;
        if !self.marks.contains(&target.path)
            && let Some(ancestor) = self.marked_ancestor(&target.path)
        {
            self.notice = Some((
                format!(
                    "{} 会随已标记的 {} 一起处理；要保留它就取消那个标记",
                    display_path(&target.path, self.home.as_deref()),
                    display_path(&ancestor, self.home.as_deref())
                ),
                Status::Warning,
            ));
            cx.notify();
            return;
        }
        let path = target.path.clone();
        if self.marks.toggle(target) {
            self.space_baseline = self.space_baseline.or(self.space);
            let inside: Vec<PathBuf> = self
                .marks
                .items()
                .iter()
                .filter(|item| {
                    item.path != path && item.path.starts_with(&path)
                })
                .map(|item| item.path.clone())
                .collect();
            for inner in &inside {
                self.marks.remove(inner);
            }
            if !inside.is_empty() {
                self.notice = Some((
                    format!(
                        "{} 已覆盖其内的 {} 项标记",
                        display_path(&path, self.home.as_deref()),
                        inside.len(),
                    ),
                    Status::Neutral,
                ));
            }
        }
        cx.notify();
    }

    /// The marked directory `path` is inside, if any; never `path` itself.
    pub fn marked_ancestor(&self, path: &Path) -> Option<PathBuf> {
        self.marks
            .items()
            .iter()
            .filter(|item| item.path != path && path.starts_with(&item.path))
            .map(|item| item.path.clone())
            .min_by_key(|ancestor| ancestor.as_os_str().len())
    }

    pub fn target_at(&self, crumbs: &[usize]) -> Option<Target> {
        let node = self.node_at(crumbs)?;
        let path = self.path_at(crumbs)?;
        Some(Target {
            hidden: is_hidden(&path),
            path,
            bytes: node.value(self.options.metric),
            is_dir: node.is_dir(),
        })
    }

    pub fn unmark(&mut self, path: &Path, cx: &mut Context<'_, Self>) {
        self.marks.remove(path);
        cx.notify();
    }

    pub fn clear_marks(&mut self, cx: &mut Context<'_, Self>) {
        self.marks.clear();
        self.notice = None;
        cx.notify();
    }

    /// The plan the review screen shows and the removal runs.
    pub fn plan(&self) -> Plan {
        plan(self.marks.items(), &self.root_path)
    }

    // ── layout and hit-testing ──────────────────────────────────────────

    /// Resolve everything the mosaic needs for this frame.
    ///
    /// Runs once per render, before the paint callbacks: painting then only has
    /// to draw, and the marked/hidden/selected state of every tile is decided
    /// here, where the tree and the marks are both at hand.
    pub fn prepare(&mut self) -> Mosaic {
        let metric = self.options.metric;
        let view = self.view;
        let hovered = self.hovered.clone();
        let selected = self.selected.clone();

        // Marks are paths; the mosaic thinks in crumbs. Resolve once per frame
        // rather than building a path for every tile.
        let mut marked: FxHashSet<Vec<usize>> = FxHashSet::default();
        for item in self.marks.items() {
            if let Some(crumbs) = self.crumbs_for_path(&item.path) {
                marked.insert(crumbs);
            }
        }

        let Some(tiles) = self.layout().map(<[Tile]>::to_vec) else {
            self.legend = if self.color_mode == ColorMode::Age {
                Self::age_legend()
            } else {
                Vec::new()
            };
            self.legend_focus = None;
            self.tile_colors.clear();
            self.tile_types.clear();
            return Mosaic {
                view,
                ..Mosaic::default()
            };
        };

        let mode = self.color_mode;
        if mode == ColorMode::Type {
            let mut wanted: FxHashSet<Vec<usize>> = FxHashSet::default();
            for tile in &tiles {
                if let TileKind::Node { crumbs } = &tile.kind
                    && self.node_at(crumbs).is_some_and(Node::is_dir)
                {
                    wanted.insert(crumbs.clone());
                }
            }
            self.ensure_type_cache(&wanted);
        }

        let legend = match mode {
            ColorMode::Type => self
                .type_cache
                .as_ref()
                .map(|cache| cache.legend.clone())
                .unwrap_or_default(),
            ColorMode::Age => Self::age_legend(),
        };
        // A focus only means something in the type view, and only for a type
        // the legend still lists after this directory or scan changed.
        let focus = self.legend_focus.filter(|key| {
            mode == ColorMode::Type
                && legend.iter().any(|item| item.color == *key)
        });
        self.legend_focus = focus;
        let now = self.scanned_at;
        let mut decorations = Vec::with_capacity(tiles.len());
        let mut labels = Vec::new();
        let viewport = self.treemap_size.get();
        let viewport_w = viewport.width.as_f32();
        let viewport_h = viewport.height.as_f32();
        let mut tile_colors: FxHashMap<Vec<usize>, ColorKey> =
            FxHashMap::default();
        let mut tile_types: FxHashMap<Vec<usize>, String> =
            FxHashMap::default();
        for tile in &tiles {
            let crumbs = tile.crumbs();
            let node = match &tile.kind {
                TileKind::Node { crumbs } => self.node_at(crumbs),
                TileKind::Others { .. } => None,
            };
            let (color, type_label) = match mode {
                ColorMode::Type => self.type_color_and_label(crumbs, node),
                ColorMode::Age => {
                    let bucket = match node {
                        Some(n) if n.modified > 0 => palette::age_bucket(
                            now.saturating_sub(n.modified) / 60,
                        )
                            as u8,
                        _ => (ColorKey::AGE_BUCKETS - 1) as u8,
                    };
                    let label = match node {
                        Some(n) if n.is_dir() => "文件夹".to_string(),
                        Some(n) => file_kinds::describe(&n.name),
                        None => "其他".to_string(),
                    };
                    (ColorKey::Age(bucket), label)
                }
            };
            let tone = match mode {
                ColorMode::Type => match focus {
                    Some(key) if key == color => Tone::Vivid,
                    Some(_) => Tone::Deep,
                    None => Tone::Normal,
                },
                ColorMode::Age => color.tone(),
            };
            let legend_dim = focus.is_some_and(|key| key != color);
            tile_colors.insert(crumbs.to_vec(), color);
            tile_types.insert(crumbs.to_vec(), type_label);
            let filtered = match self.matches.as_deref().map(|m| m.keep(crumbs))
            {
                None | Some(Some(Keep::Whole)) => Filtered::Shown,
                Some(Some(Keep::Partial { .. })) => Filtered::Holds,
                Some(None) => Filtered::Out,
            };
            let is_marked = marked.contains(crumbs);
            // Everything inside a marked directory goes with it, so it is
            // drawn marked too.
            let is_covered = !marked.is_empty()
                && (1..crumbs.len())
                    .any(|length| marked.contains(&crumbs[..length]));
            // Selecting the child the merged tile stands for outlines the
            // tile itself: the child has no rectangle of its own to draw on.
            let stands_for_selection = matches!(
                &tile.kind,
                TileKind::Others { first, .. }
                    if selected.as_deref() == Some(first.as_slice())
            );
            decorations.push(TileDeco {
                rect: self.animated_rect(tile.rect),
                depth: tile.depth,
                color,
                tone,
                reclaimable: node.is_some_and(|n| n.reclaim.is_some()),
                filtered,
                unreadable: node.is_some_and(|n| n.read_error),
                marked: is_marked,
                covered: is_covered,
                hovered: hovered.as_deref() == Some(crumbs),
                selected: stands_for_selection
                    || selected.as_deref() == Some(crumbs),
            });

            // Labels are chosen in screen space: zooming in makes room for
            // more of them, which is the point of zooming in. Their type
            // stops growing at the label zoom cap, so extra zoom reveals
            // more text and more tiles.
            let drawn = self.animated_rect(tile.rect);
            let screen = view.project(
                tile.header
                    .map_or(drawn, |header| self.animated_rect(header)),
            );
            if screen.w < LABEL_MIN_W_REMS * self.rem
                || screen.h < LABEL_MIN_H_REMS * self.rem
            {
                continue;
            }
            // Only labels that can land on screen compete for the per-frame
            // shaping budget: a zoomed-in view of a deep branch must not be
            // crowded out by bigger tiles panned out of sight.
            if !label_visible(screen, viewport_w, viewport_h) {
                continue;
            }
            match &tile.kind {
                TileKind::Node { crumbs } => {
                    let Some(node) = self.node_at(crumbs) else {
                        continue;
                    };
                    labels.push(Label {
                        text: node.name.to_string(),
                        rect: self.animated_rect(tile.rect),
                        header: tile
                            .header
                            .map(|header| self.animated_rect(header)),
                        depth: tile.depth,
                        dim: filtered == Filtered::Out || legend_dim,
                        marked: is_marked || is_covered,
                        size_text: crate::widgets::short_value(node, metric),
                    });
                }
                TileKind::Others { count, .. } => labels.push(Label {
                    text: format!("+{count} 项"),
                    rect: self.animated_rect(tile.rect),
                    header: None,
                    depth: tile.depth,
                    dim: self.matches.is_some() || legend_dim,
                    marked: false,
                    size_text: String::new(),
                }),
            }
        }

        labels.sort_by(|left, right| {
            // Rank by what is actually drawn: a directory's band is a sliver
            // of its tile, so using the whole rectangle lets every ancestor
            // crowd out the files inside it.
            let left_rect = label_region(left);
            let right_rect = label_region(right);
            let left_area = left_rect.w * left_rect.h;
            let right_area = right_rect.w * right_rect.h;
            right_area.total_cmp(&left_area)
        });
        labels.truncate(MAX_LABELS);

        self.tile_colors = tile_colors;
        self.tile_types = tile_types;
        self.legend = legend;

        Mosaic {
            tiles: decorations,
            labels,
            view,
        }
    }

    /// The age buckets, newest first.
    fn age_legend() -> Vec<LegendItem> {
        palette::AGE_BUCKETS
            .iter()
            .enumerate()
            .map(|(bucket, (_, label))| LegendItem {
                color: ColorKey::Age(bucket as u8),
                label: (*label).to_string(),
            })
            .collect()
    }

    /// The colour and type label of a drawn tile in the file-type view.
    fn type_color_and_label(
        &self,
        crumbs: &[usize],
        node: Option<&Node>,
    ) -> (ColorKey, String) {
        let Some(node) = node else {
            return (ColorKey::Other, "其他".to_string());
        };
        if node.is_dir() {
            let Some(cache) = &self.type_cache else {
                return (ColorKey::Other, "文件夹".to_string());
            };
            return match cache.dominant.get(crumbs) {
                Some(raw) => (cache.alloc.resolve(raw), TypeAlloc::label(raw)),
                None => (ColorKey::Other, "文件夹".to_string()),
            };
        }
        let raw = file_kinds::raw_type(&node.name);
        if let Some(cache) = &self.type_cache {
            (cache.alloc.resolve(&raw), TypeAlloc::label(&raw))
        } else {
            let color = match raw {
                RawType::Fixed(kind) => ColorKey::Fixed(kind),
                _ => ColorKey::Other,
            };
            (color, file_kinds::describe(&node.name))
        }
    }

    /// Sum the types under the directory on screen, and record the dominant
    /// type of each drawn directory, unless the cache is still good.
    fn ensure_type_cache(&mut self, wanted: &FxHashSet<Vec<usize>>) {
        let Some(tree) = self.tree.clone() else {
            return;
        };
        let tree_id = Arc::as_ptr(&tree) as usize;
        let signature = wanted_signature(wanted);
        if let Some(cache) = &self.type_cache
            && cache.crumbs == self.crumbs
            && cache.tree == tree_id
            && cache.scanned_at == self.scanned_at
            && cache.wanted == signature
        {
            return;
        }
        let Some(root) = tree.resolve(&self.crumbs) else {
            return;
        };
        let mut totals: FxHashMap<RawType, u64> = FxHashMap::default();
        let mut dominant: FxHashMap<Vec<usize>, RawType> = FxHashMap::default();
        let mut crumbs = self.crumbs.clone();
        collect_types(root, &mut crumbs, wanted, &mut totals, &mut dominant);
        let mut totals: Vec<(RawType, u64)> = totals.into_iter().collect();
        totals.sort_by(|(left_raw, left_bytes), (right_raw, right_bytes)| {
            right_bytes.cmp(left_bytes).then_with(|| {
                file_kinds::order_key(left_raw)
                    .cmp(&file_kinds::order_key(right_raw))
            })
        });
        let alloc = TypeAlloc::from_totals(&totals);
        let legend = alloc.legend();
        self.type_cache = Some(TypeCache {
            crumbs: self.crumbs.clone(),
            tree: tree_id,
            scanned_at: self.scanned_at,
            wanted: signature,
            dominant,
            alloc,
            legend,
        });
    }

    /// Crumbs for an absolute path, if the tree still contains it.
    #[allow(
        clippy::unnecessary_wraps,
        reason = "a marked path may have been removed from the tree already"
    )]
    pub fn crumbs_for_path(&self, path: &Path) -> Option<Vec<usize>> {
        // The path is relative to the scanned root, so the walk starts there,
        // not at the directory currently drawn.
        let relative = path.strip_prefix(&self.root_path).ok()?;
        let tree = self.tree.clone()?;
        let mut node: &Node = &tree;
        let mut crumbs = Vec::new();
        for component in relative.components() {
            let name = component.as_os_str().to_string_lossy();
            let index = node
                .children
                .iter()
                .position(|child| child.name.as_ref() == name)?;
            crumbs.push(index);
            node = node.child(index)?;
        }
        Some(crumbs)
    }

    /// Tiles for the current root and viewport size, computed once per change.
    pub fn layout(&mut self) -> Option<&[Tile]> {
        // A 17 px band at the default rem, scaled so zoom keeps the band's
        // relationship to the label inside it.
        self.layout_options.header = HEADER_REMS * self.rem;
        self.layout_options.header_inner = HEADER_INNER_REMS * self.rem;
        // A filter is about the directory it was typed in: above it, it
        // would hide everything beside that directory, so it lapses.
        if self
            .matches
            .as_ref()
            .is_some_and(|matches| !self.crumbs.starts_with(&matches.base))
        {
            self.clear_filter();
        }
        let area = self.treemap_size.get();
        let key = LayoutKey {
            crumbs: self.crumbs.clone(),
            width: area.width.as_f32().round(),
            height: area.height.as_f32().round(),
            options: self.layout_options.clone(),
            filter: self.filter_epoch,
            sort: self.sort,
        };
        if key.width < 1.0 || key.height < 1.0 {
            return None;
        }
        let stale = self.cache.as_ref().is_none_or(|cache| cache.key != key);
        if stale {
            let tree = self.tree.clone()?;
            let node = tree.resolve(&self.crumbs)?;
            let rect = Rect::new(0.0, 0.0, key.width, key.height);
            let filter =
                self.matches.as_deref().filter(|_| self.filter_applied);
            let tiles = layout_ordered(
                node,
                &key.crumbs,
                rect,
                self.options.metric,
                &key.options,
                filter,
                layout_order(self.sort),
            );
            self.cache = Some(LayoutCache { key, tiles });
        }
        self.cache.as_ref().map(|cache| cache.tiles.as_slice())
    }

    /// Base-space rect of the tile at `crumbs`, if it is currently drawn.
    #[cfg(test)]
    pub fn tile_rect(&mut self, crumbs: &[usize]) -> Option<Rect> {
        self.layout()?
            .iter()
            .find(|tile| tile.crumbs() == crumbs)
            .map(|tile| tile.rect)
    }

    /// The deepest tile under a viewport point.
    pub fn tile_at(&mut self, x: f32, y: f32) -> Option<Vec<usize>> {
        self.tile_under(x, y).map(|(crumbs, _)| crumbs)
    }

    /// The tile under a viewport point, with what the merged tail holds when
    /// that is the tile the point is on.
    fn under(&mut self, x: f32, y: f32) -> Option<Under> {
        let (base_x, base_y) = self.view.unproject(x, y);
        let tiles = self.layout()?;
        let tile = hit(tiles, base_x, base_y)?;
        let merged = match &tile.kind {
            TileKind::Others { count, first, .. } => {
                Some((*count, first.clone()))
            }
            TileKind::Node { .. } => None,
        };
        Some(Under {
            crumbs: tile.crumbs().to_vec(),
            merged,
        })
    }

    /// The tile under a viewport point and, when it is the merged tail, the
    /// child that tail stands for.
    fn tile_under(
        &mut self,
        x: f32,
        y: f32,
    ) -> Option<(Vec<usize>, Option<Vec<usize>>)> {
        let under = self.under(x, y)?;
        Some((under.crumbs, under.merged.map(|(_, first)| first)))
    }

    // ── view ────────────────────────────────────────────────────────────

    /// Zoom toward a point.
    ///
    /// When `descend` is set the wheel stops magnifying at the point where the
    /// directory under the pointer exactly fits the viewport, and the next
    /// notch goes inside it. That ceiling is what keeps the two gestures
    /// continuous: at the moment the level changes, the tiles inside the
    /// directory are already as large as they will be, so entering makes them
    /// grow rather than shrink.
    pub fn zoom_at(
        &mut self,
        x: f32,
        y: f32,
        factor: f32,
        descend: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let area = self.treemap_size.get();

        // Zooming out lets go of whatever was in hand on the way in.
        if factor < 1.0 {
            // Backing off the zoom only loses the notch count: the path the
            // reader clicked is still in hand, so zooming back in resumes it.
            self.drill = None;
        }

        // At the bottom of the zoom, zooming out goes up a level.
        if factor < 1.0 && self.view.scale <= View::MIN_SCALE + f32::EPSILON {
            if descend {
                self.ascend_or_widen(cx);
            }
            return;
        }

        // On the tile the reader clicked, zooming walks the path down to it,
        // one level per notch — click a deep tile, scroll, arrive — instead of
        // magnifying that small tile first and only then going inside.
        if descend
            && factor > 1.0
            && let Some(target) = self.drill_target()
        {
            let steps = match self.drill.take() {
                Some((hint, steps)) if hint == target => {
                    steps.saturating_add(1)
                }
                _ => 1,
            };
            if steps >= View::DRILL_NOTCHES {
                let from =
                    self.tile_body(&target).map(|rect| self.view.project(rect));
                self.enter(target, from, true, cx);
                return;
            }
            self.drill = Some((target, steps));
        }

        // One directory decides both how far the wheel magnifies and where it
        // then goes: the deepest one under the pointer. At the ceiling its
        // contents fill the view, so going inside continues the same motion.
        let target = if descend {
            self.step_target(x, y)
        } else {
            None
        };
        let body = target.as_ref().and_then(|crumbs| self.tile_body(crumbs));
        let ceiling = match body {
            Some(rect) => (View::fit_scale(rect, area) * View::DESCEND_FILL)
                .clamp(View::MIN_SCALE, View::DESCEND_CAP),
            None => View::MAX_SCALE,
        };

        if factor > 1.0
            && self.view.scale >= ceiling - f32::EPSILON
            && let Some(target) = target
        {
            let from = body.map(|rect| self.view.project(rect));
            // Going in is a change of view too: a file highlighted inside the
            // directory stays highlighted, the way it does when walking down
            // a clicked path.
            self.enter(target, from, true, cx);
            return;
        }

        self.view = self.view.zoomed_at(x, y, factor, ceiling).clamped(area);
        cx.notify();
    }

    pub fn reset_view(&mut self, cx: &mut Context<'_, Self>) {
        self.view = View::default();
        cx.notify();
    }

    /// Change how many levels are drawn, which is the other meaning of zoom in
    /// a treemap: seeing further in without changing what is on screen.
    pub fn adjust_depth(&mut self, step: i32, cx: &mut Context<'_, Self>) {
        let depth = (self.layout_options.max_depth.cast_signed() + step)
            .clamp(1, 6) as u32;
        self.layout_options.max_depth = depth;
        self.cache = None;
        self.legend_focus = None;
        cx.notify();
    }

    pub fn toggle_metric(&mut self, cx: &mut Context<'_, Self>) {
        // Children are ordered by the metric, so every crumb moves. Keep the
        // paths and find them again in the reordered tree.
        let directory = self.current_path();
        let selected = self.selected.as_deref().and_then(|c| self.path_at(c));
        self.options.metric = self.options.metric.toggled();
        if let Some(tree) = &self.tree {
            let mut tree = (**tree).clone();
            disktree_core::tree::aggregate(&mut tree, self.options.metric);
            discard(self.tree.replace(Arc::new(tree)));
            let metric = self.options.metric;
            self.marks.refresh(
                &self.root_path,
                self.tree.as_ref().unwrap(),
                metric,
            );
        }
        self.crumbs = self.crumbs_for_path(&directory).unwrap_or_default();
        self.selected = selected.and_then(|path| self.crumbs_for_path(&path));
        self.forget_hover();
        self.crumb_menu = None;
        self.transition = None;
        self.refresh_insights();
        self.clear_filter();
        self.cache = None;
        cx.notify();
    }

    /// The Name | Size | Files | Age choice: how children are ordered (in the
    /// mosaic, the sibling list and the Tab walk), what areas measure, and
    /// what colour says. Size sizes tiles by bytes and Files by file count;
    /// Name and Age are not sizes, so their tiles share the area equally and
    /// the order alone places them — equal tiles stay big enough to read.
    /// Name and Size colour by file type, Files by file type, Age by age.
    /// Picking a segment takes its usual end: Name A to Z, the rest largest,
    /// most or newest first.
    pub fn set_mode(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let (metric, color, key, desc) = match index {
            2 => (Metric::Files, ColorMode::Type, SortKey::Files, true),
            3 => (Metric::Bytes, ColorMode::Age, SortKey::Modified, true),
            0 => (Metric::Bytes, ColorMode::Type, SortKey::Name, false),
            _ => (Metric::Bytes, ColorMode::Type, SortKey::Bytes, true),
        };
        self.color_mode = color;
        self.legend_focus = None;
        self.sort = Sort { key, desc };
        if self.options.metric != metric {
            self.toggle_metric(cx);
        }
        self.cache = None;
        cx.notify();
    }

    /// Click a legend entry: focus that type, or restore every type when the
    /// focused entry is clicked again.
    pub fn toggle_legend_focus(
        &mut self,
        key: ColorKey,
        cx: &mut Context<'_, Self>,
    ) {
        if self.color_mode != ColorMode::Type
            || !self.legend.iter().any(|item| item.color == key)
        {
            return;
        }
        self.legend_focus = if self.legend_focus == Some(key) {
            None
        } else {
            Some(key)
        };
        cx.notify();
    }

    /// Click outside the mosaic or its legend: drop the focused type.
    pub fn clear_legend_focus(&mut self, cx: &mut Context<'_, Self>) {
        if self.legend_focus.take().is_some() {
            cx.notify();
        }
    }

    /// The Name | Size | Files | Age segment currently on.
    pub const fn mode_index(&self) -> usize {
        if matches!(self.sort.key, SortKey::Name) {
            return 0;
        }
        match (self.color_mode, self.options.metric) {
            (ColorMode::Age, _) => 3,
            (ColorMode::Type, Metric::Bytes) => 1,
            (ColorMode::Type, Metric::Files) => 2,
        }
    }

    /// A click on the Name | Size | Files | Age control: another segment
    /// takes its usual end, the segment already on turns round.
    pub fn pick_sort(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if index == self.mode_index() {
            self.sort.desc = !self.sort.desc;
            self.legend_focus = None;
            cx.notify();
        } else {
            self.set_mode(index, cx);
        }
    }

    // ── removal ─────────────────────────────────────────────────────────

    /// The review screen's commit: move to the trash at once, or ask first for
    /// a permanent deletion, which cannot be undone.
    pub fn commit(&mut self, cx: &mut Context<'_, Self>) {
        if self.plan().is_empty() {
            return;
        }
        match self.removal_mode {
            RemovalMode::Trash => self.begin_removal(cx),
            RemovalMode::Permanent => {
                self.confirm_open = true;
                self.focus_request = Some(FocusTarget::Dialog);
                cx.notify();
            }
        }
    }

    /// The alert dialog's `Delete`.
    pub fn confirm_delete(&mut self, cx: &mut Context<'_, Self>) {
        self.confirm_open = false;
        self.focus_request = Some(FocusTarget::Root);
        self.begin_removal(cx);
    }

    /// The alert dialog's `Cancel`, or Escape.
    pub fn cancel_delete(&mut self, cx: &mut Context<'_, Self>) {
        self.confirm_open = false;
        self.focus_request = Some(FocusTarget::Root);
        cx.notify();
    }

    /// Move focus if something asked for it. Called wherever a window is in
    /// hand: the key listener and the click listeners.
    pub fn apply_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match self.focus_request.take() {
            Some(FocusTarget::Root) => window.focus(&self.focus, cx),
            Some(FocusTarget::Dialog) => window.focus(&self.confirm_focus, cx),
            None => {}
        }
    }

    /// `ctrl =`, `ctrl -` and `ctrl 0`: interface zoom. Changes the window's
    /// `rem`, which every size in this app is expressed in, so hierarchy and
    /// spacing keep their proportions at every step.
    pub fn zoom_interface(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
    ) -> bool {
        let keystroke = &event.keystroke;
        if !(keystroke.modifiers.control || keystroke.modifiers.platform) {
            return false;
        }
        let steps = crate::ui::ZOOM_STEPS;
        let current = window.rem_size().as_f32() / crate::ui::BASE_REM;
        let index = steps
            .iter()
            .position(|step| (step - current).abs() < 0.01)
            .unwrap_or(2);
        let next = match keystroke.key.as_str() {
            "=" | "+" => (index + 1).min(steps.len() - 1),
            "-" => index.saturating_sub(1),
            "0" => 2,
            _ => return false,
        };
        window.set_rem_size(px(crate::ui::BASE_REM * steps[next]));
        self.cache = None;
        true
    }

    pub fn begin_removal(&mut self, cx: &mut Context<'_, Self>) {
        let plan = self.plan();
        if plan.is_empty() {
            self.notice = Some(("没有标记任何项".into(), Status::Warning));
            cx.notify();
            return;
        }
        // This window quits once the prompt is answered yes, and quitting
        // would stop a permanent delete halfway.
        if self.restarting {
            self.notice = Some((
                "正在以管理员身份重启，此时无法删除".into(),
                Status::Warning,
            ));
            cx.notify();
            return;
        }
        self.space_baseline = self.space.or(self.space_baseline);
        self.run_epoch += 1;
        let epoch = self.run_epoch;
        self.run_summary = RunSummary {
            total: plan.targets.len(),
            ..RunSummary::default()
        };
        self.run_log.clear();
        self.screen = Screen::Running;
        self.run = Some(disktree_core::removal::spawn(plan, self.removal_mode));
        Self::poll_removal(epoch, cx);
        cx.notify();
    }

    fn poll_removal(epoch: u64, cx: &Context<'_, Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(60))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| this.poll_removal_once(epoch, cx))
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    /// Drain the removal channel once. Returns whether the run should keep
    /// being polled. Driven by the poll task above, and by the tests, which
    /// cannot wait on the test clock while a real worker thread runs.
    pub(crate) fn poll_removal_once(
        &mut self,
        epoch: u64,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if epoch != self.run_epoch {
            return false;
        }
        let Some(run) = &self.run else {
            return false;
        };
        let mut finished = false;
        while let Some(event) = run.poll() {
            match event {
                RemovalEvent::Start { total } => self.run_summary.total = total,
                RemovalEvent::Item {
                    path,
                    bytes,
                    outcome,
                } => {
                    if outcome.is_ok() {
                        self.run_summary.removed += 1;
                        self.run_summary.bytes += bytes;
                    } else {
                        self.run_summary.failed += 1;
                    }
                    self.run_log.push((path, outcome));
                }
                RemovalEvent::Done {
                    removed,
                    bytes,
                    failed,
                } => {
                    self.run_summary.removed = removed;
                    self.run_summary.bytes = bytes;
                    self.run_summary.failed = failed;
                    finished = true;
                }
            }
        }
        if finished {
            self.run = None;
            self.marks.clear();
            self.screen = Screen::Done;
            // The tree on screen is now wrong, but only where the removal
            // happened: walk that directory again and splice it back in, so
            // the reader stays where they were. A full rescan here used to
            // drop them at the scanned root — and walked the whole drive to
            // account for one deleted folder.
            self.refresh_here(cx);
        }
        cx.notify();
        !finished
    }

    /// Descend to a path found by the search field.
    /// Recompute what the find text matches in the directory on screen.
    ///
    /// Off the UI thread: a whole disk is millions of names, a few hundred
    /// milliseconds to search, and typing must not wait for it. Each
    /// keystroke supersedes the search before it.
    pub fn refresh_matches(&mut self, cx: &Context<'_, Self>) {
        self.find_epoch += 1;
        let epoch = self.find_epoch;
        let needle = self.find.clone();
        let Some(tree) =
            self.tree.clone().filter(|_| !needle.trim().is_empty())
        else {
            self.matches = None;
            self.filter_applied = false;
            self.finding = false;
            self.filter_epoch += 1;
            return;
        };
        self.finding = true;
        let base = self.crumbs.clone();
        let task = cx.background_executor().spawn(async move {
            tree.resolve(&base)
                .and_then(|node| filter(node, &base, &needle))
        });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |this, cx| {
                if epoch != this.find_epoch {
                    return;
                }
                this.finding = false;
                this.matches = found.map(Arc::new);
                this.filter_epoch += 1;
                if std::mem::take(&mut this.apply_pending) {
                    this.apply_filter(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Enter in the find field: lay out only the matches, with the largest
    /// selected so Space marks it.
    pub fn apply_filter(&mut self, cx: &mut Context<'_, Self>) {
        self.find_open = false;
        if self.finding {
            self.apply_pending = true;
            return;
        }
        let Some(matches) = self.matches.clone() else {
            return;
        };
        if matches.count == 0 {
            self.notice = Some((
                format!("此处没有匹配「{}」的内容", matches.needle),
                Status::Warning,
            ));
            cx.notify();
            return;
        }
        self.filter_applied = true;
        self.filter_epoch += 1;
        self.view = View::IDENTITY;
        self.transition = None;
        self.forget_hover();
        self.pointer_active = false;
        let tree = self.tree.clone();
        self.selected = matches
            .keep
            .iter()
            .filter(|(_, keep)| **keep == Keep::Whole)
            .filter_map(|(crumbs, _)| {
                let node = tree.as_deref()?.resolve(crumbs)?;
                Some((node.bytes, crumbs))
            })
            .max_by_key(|(bytes, _)| *bytes)
            .map(|(_, crumbs)| crumbs.clone());
        self.notice = None;
        cx.notify();
    }

    /// Drop the find text and the filter with it.
    pub fn clear_filter(&mut self) {
        self.find_epoch += 1;
        self.finding = false;
        self.apply_pending = false;
        self.find.clear();
        self.find_open = false;
        self.matches = None;
        self.filter_applied = false;
        self.filter_epoch += 1;
    }

    // ── input ───────────────────────────────────────────────────────────

    /// Handle a key press.
    pub fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<'_, Self>,
    ) {
        self.dispatch_key(event, cx);
    }

    /// Whether a menu command may replace the tree: where `r` would, not
    /// behind the confirmation, and not under the review list or a removal
    /// that is still running.
    pub fn can_start_over(&self) -> bool {
        self.screen == Screen::Explore
            && !self.confirm_open
            && !self.volumes_open
    }

    /// Ask for a directory and scan it: an app opened from the Dock has no
    /// command line to name one.
    pub fn open_folder(cx: &Context<'_, Self>) {
        let chosen = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Scan".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            // Canonical, like a root from the command line, so a later
            // widening recognises this tree in the wider walk.
            let path = path.canonicalize().unwrap_or(path);
            // The panel does not block the window: the review list or a
            // removal may have started while it was open.
            let _ = this.update(cx, |this, cx| {
                if this.can_start_over() {
                    this.set_root(path, cx);
                }
            });
        })
        .detach();
    }

    /// Save what the plan would act on as a list of paths, one per line,
    /// wherever the user chooses: for a script, or for later.
    pub fn save_delete_list(&mut self, cx: &mut Context<'_, Self>) {
        let plan = self.plan();
        if plan.is_empty() {
            self.notice = Some(("没有可保存的内容".into(), Status::Warning));
            cx.notify();
            return;
        }
        let list = disktree_core::export::delete_list(&plan.targets);
        let count = plan.targets.len();
        let directory =
            self.home.clone().unwrap_or_else(|| self.root_path.clone());
        let chosen = cx
            .prompt_for_new_path(&directory, Some("disktree-delete-list.txt"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            let notice = match std::fs::write(&path, list) {
                Ok(()) => (
                    format!("已保存 {count} 条路径到 {}", path.display()),
                    Status::Success,
                ),
                Err(error) => (
                    format!("无法保存 {}：{error}", path.display()),
                    Status::Error,
                ),
            };
            let _ = this.update(cx, |this, cx| {
                this.notice = Some(notice);
                cx.notify();
            });
        })
        .detach();
    }

    /// Copy instructions for a coding agent to free the space by removing
    /// what the plan would act on, after checking each path.
    pub fn copy_agent_prompt(&mut self, cx: &mut Context<'_, Self>) {
        let plan = self.plan();
        if plan.is_empty() {
            self.notice = Some(("没有可复制的内容".into(), Status::Warning));
            cx.notify();
            return;
        }
        let prompt = disktree_core::export::agent_prompt(
            &plan.targets,
            &self.root_path,
            self.space,
        );
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(prompt));
        let count = plan.targets.len();
        self.notice = Some((
            format!(
                "已为你的 AI 代理复制提示词：{count} 条路径，{}",
                disktree_core::size::human_bytes(plan.bytes())
            ),
            Status::Success,
        ));
        cx.notify();
    }

    /// Show the tile a key acts on in Finder (or the file manager), selected.
    pub fn reveal_target(&mut self, cx: &mut Context<'_, Self>) {
        let crumbs =
            self.action_target().unwrap_or_else(|| self.crumbs.clone());
        let Some(path) = self.path_at(&crumbs) else {
            return;
        };
        // GPUI's reveal cannot report failure, so check what it can't.
        if std::fs::symlink_metadata(&path).is_err() {
            self.notice = Some((
                format!(
                    "{} 已不在磁盘上",
                    crate::marks::display_path(&path, self.home.as_deref())
                ),
                Status::Warning,
            ));
            cx.notify();
            return;
        }
        cx.reveal_path(&path);
    }

    /// Double click on a file: open it, the way a file manager would.
    ///
    /// A directory opens a window on itself; a file opens in whatever program
    /// owns its type. Both are the shell's `open` verb, which on Windows is
    /// what `explorer <path>` asks for.
    pub fn open_target(
        &mut self,
        crumbs: &[usize],
        cx: &mut Context<'_, Self>,
    ) {
        let Some(path) = self.path_at(crumbs) else {
            return;
        };
        let label = crate::marks::display_path(&path, self.home.as_deref());
        // Same check as `reveal_target`: the shell cannot report a path that
        // is gone, and a silent double click reads as a broken app.
        if std::fs::symlink_metadata(&path).is_err() {
            self.notice =
                Some((format!("{label} 已不在磁盘上"), Status::Warning));
            cx.notify();
            return;
        }
        if self.repeated_open(&path) {
            return;
        }
        if let Err(error) = open_with_system(&path) {
            self.notice =
                Some((format!("打不开 {label}：{error}"), Status::Warning));
        }
        cx.notify();
    }

    /// Whether this double click is the echo of one already handled. Windows
    /// sends the second button-down and the double-click message, and gpui
    /// reports both as a two-click press; without this a file would open
    /// twice on every double click.
    fn repeated_open(&mut self, path: &Path) -> bool {
        const WINDOW: std::time::Duration =
            std::time::Duration::from_millis(400);
        let now = std::time::Instant::now();
        let repeat = self
            .open_debounce
            .as_ref()
            .is_some_and(|(last, at)| last == path && now - *at < WINDOW);
        self.open_debounce = Some((path.to_path_buf(), now));
        repeat
    }

    /// Every binding, in reading order of the hint bar, so the keys and the
    /// documented list cannot drift apart.
    fn dispatch_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<'_, Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let control = event.keystroke.modifiers.control;
        let shift = event.keystroke.modifiers.shift;
        let alt = event.keystroke.modifiers.alt;

        // The alert dialog owns Enter and Escape while it is open; a key that
        // bubbles up to here must not also act on the screen behind it.
        if self.confirm_open {
            return;
        }

        // The volume picker owns its keys while open: arrows move, Enter
        // picks, Escape closes, and nothing behind it acts.
        if self.recent_open {
            match key {
                "escape" => self.close_recent(cx),
                "enter" => self.choose_recent(cx),
                "up" | "k" if !control => {
                    self.move_recent_highlight(-1, cx);
                }
                "down" | "j" if !control => {
                    self.move_recent_highlight(1, cx);
                }
                _ => {}
            }
            return;
        }

        if self.volumes_open {
            match key {
                "escape" => self.close_volumes(cx),
                "enter" => self.choose_volume(cx),
                "up" | "k" if !control => {
                    self.move_volume_highlight(-1, cx);
                }
                "down" | "j" if !control => {
                    self.move_volume_highlight(1, cx);
                }
                _ => {}
            }
            return;
        }

        // ⌘ chords belong to the menu bar (⌘Q, ⌘W, ⌘R) or to the system.
        // Read as plain letters they would act twice or by surprise: ⌘D
        // would re-scan with apparent sizes, ⌘H would hide *and* toggle.
        // Zoom (⌘= ⌘- ⌘0) is handled before this, with a window in hand.
        if event.keystroke.modifiers.platform {
            return;
        }

        if self.root_menu.is_some() && self.on_root_menu_key(key, cx) {
            return;
        }
        if self.crumb_menu.is_some() && self.on_menu_key(key, cx) {
            return;
        }
        if self.power_menu.is_some() && self.on_power_key(key, cx) {
            return;
        }

        if self.show_help {
            if matches!(key, "escape" | "?" | "/" | "q") {
                self.show_help = false;
                cx.notify();
            }
            return;
        }

        // The search field takes the keyboard while it is open. It is a field
        // of three keys on purpose: no editor state to keep in sync with the
        // tree, and Escape always means "give the keyboard back".
        if self.screen == Screen::Explore && self.find_open {
            match key {
                "escape" => self.clear_filter(),
                "enter" => self.apply_filter(cx),
                "backspace" => {
                    self.find.pop();
                    self.refresh_matches(cx);
                }
                _ => {
                    // Some platforms report only `key` for a character and
                    // leave `key_char` empty; a one-character key is a
                    // character either way.
                    let typed = event
                        .keystroke
                        .key_char
                        .as_deref()
                        .unwrap_or(event.keystroke.key.as_str());
                    if !control && typed.chars().count() == 1 {
                        self.find.push_str(typed);
                        self.refresh_matches(cx);
                    }
                }
            }
            cx.notify();
            return;
        }

        match self.screen {
            // Alt-arrows are history in every browser and file manager.
            Screen::Explore if alt && key == "left" => self.go_back(cx),
            Screen::Explore if alt && key == "right" => self.go_forward(cx),
            Screen::Explore => self.on_explore_key(key, control, shift, cx),
            Screen::Review => self.on_review_key(key, cx),
            Screen::Running => {
                if key == "escape"
                    && let Some(run) = &self.run
                {
                    run.cancel();
                    self.notice = Some((
                        "将在处理完当前项后停止".into(),
                        Status::Warning,
                    ));
                    cx.notify();
                }
            }
            Screen::Done => {
                if matches!(key, "escape" | "enter") {
                    self.screen = Screen::Explore;
                    cx.notify();
                }
            }
        }
    }

    fn on_explore_key(
        &mut self,
        key: &str,
        control: bool,
        shift: bool,
        cx: &mut Context<'_, Self>,
    ) {
        // Keys that act on "the current tile" start from the pointer when it
        // moved last.
        if matches!(
            key,
            "space"
                | "x"
                | "enter"
                | "tab"
                | "left"
                | "right"
                | "up"
                | "down"
                | "h"
                | "j"
                | "k"
                | "l"
        ) {
            self.adopt_pointer_target();
        }
        match key {
            "/" | "s" if !control => {
                self.find_open = true;
                cx.notify();
            }
            "enter" => self.descend(cx),
            "right" | "l" if !control => {
                self.move_selection(Direction::Right, cx);
            }
            "left" | "h" if !control => {
                self.move_selection(Direction::Left, cx);
            }
            "up" | "k" if !control => self.move_selection(Direction::Up, cx),
            "down" | "j" if !control => {
                self.move_selection(Direction::Down, cx);
            }
            "backspace" | "u" if !control => self.ascend(cx),
            // A filter is the first thing Escape takes away.
            "escape" if self.matches.is_some() => self.clear_filter(),
            "escape" if self.scan.is_some() => self.cancel_scan(cx),
            "escape" => {
                if self.selected.is_some() {
                    // Dropping the highlight drops the path in hand with it,
                    // or the wheel would keep walking to a tile that is no
                    // longer selected.
                    self.select(None, cx);
                } else {
                    self.ascend(cx);
                }
                cx.notify();
            }
            "space" => self.toggle_mark_selected(cx),
            "x" if !control => self.toggle_mark_selected(cx),
            "tab" => self.cycle_sibling(if shift { -1 } else { 1 }, cx),
            "c" if !control => {
                if self.marks.is_empty() {
                    self.notice = Some((
                        "请先标记一项：space 标记选中的色块".into(),
                        Status::Warning,
                    ));
                } else {
                    self.screen = Screen::Review;
                }
                cx.notify();
            }
            "[" => self.adjust_depth(-1, cx),
            "]" => self.adjust_depth(1, cx),
            "-" => {
                self.zoom_at(
                    self.half_width(),
                    self.half_height(),
                    1.0 / 1.25,
                    false,
                    cx,
                );
            }
            "=" | "+" => {
                self.zoom_at(
                    self.half_width(),
                    self.half_height(),
                    1.25,
                    false,
                    cx,
                );
            }
            "0" => self.reset_view(cx),
            "t" if !control => {
                self.pick_sort(
                    (self.mode_index() + 1) % SortKey::ALL.len(),
                    cx,
                );
            }
            "r" if !control && shift => self.start_scan(cx),
            "r" if !control => self.rescan_here(cx),
            "g" if !control => self.go_to_disk(cx),
            "v" if !control && !shift => self.open_volumes(cx),
            "v" if !control && shift => self.open_recent(cx),
            "i" if !control => {
                self.options.include_hidden = !self.options.include_hidden;
                self.start_scan(cx);
            }
            "d" if !control => {
                self.options.apparent_size = !self.options.apparent_size;
                self.start_scan(cx);
            }
            "p" if !control => {
                self.show_selection = !self.show_selection;
                cx.notify();
            }
            "o" if !control => self.reveal_target(cx),
            "?" => {
                self.show_help = true;
                cx.notify();
            }
            "q" if !control => cx.quit(),
            _ => {}
        }
    }

    fn on_review_key(&mut self, key: &str, cx: &mut Context<'_, Self>) {
        match key {
            "escape" => {
                self.screen = Screen::Explore;
                cx.notify();
            }
            "enter" => self.commit(cx),
            "!" => self.clear_marks(cx),
            "p" => {
                self.removal_mode = RemovalMode::Permanent;
                cx.notify();
            }
            "m" => {
                self.removal_mode = RemovalMode::Trash;
                cx.notify();
            }
            "s" => self.save_delete_list(cx),
            "a" => self.copy_agent_prompt(cx),
            "?" => {
                self.show_help = true;
                cx.notify();
            }
            _ => {}
        }
    }

    fn half_width(&self) -> f32 {
        self.treemap_size.get().width.as_f32() / 2.0
    }

    fn half_height(&self) -> f32 {
        self.treemap_size.get().height.as_f32() / 2.0
    }

    /// Mouse moved over the treemap.
    pub fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<'_, Self>,
    ) {
        // A middle-button drag pans, and while one is running nothing is
        // hovered: the mosaic under the pointer is moving, not being read.
        if self.pan_move(event, cx) {
            return;
        }
        // A dialog owns the pointer: the mosaic behind it is out of reach, so
        // nothing is hovered while one is open and the side panel keeps
        // showing the selection instead of whatever the pointer passes over.
        if self.recent_open
            || self.volumes_open
            || self.confirm_open
            || self.show_help
        {
            self.on_mouse_leave(cx);
            return;
        }
        let origin = self.treemap_origin.get();
        let local = Point::new(
            event.position.x - origin.x,
            event.position.y - origin.y,
        );
        // Moves are delivered here even when the pointer is elsewhere in the
        // window. Outside the mosaic there is nothing to hover, and a stale
        // tooltip would cover whatever the pointer went to — the panel's
        // resize handle, for one.
        let area = self.treemap_size.get();
        let inside = local.x >= px(0.)
            && local.y >= px(0.)
            && local.x < area.width
            && local.y < area.height;
        if !inside {
            if self.pointer.is_some() || self.hovered.is_some() {
                self.on_mouse_leave(cx);
            }
            return;
        }
        self.pointer = Some(local);
        self.pointer_active = true;
        let under = self.under(local.x.as_f32(), local.y.as_f32());
        let previous = self.hovered.clone();
        self.hovered = under.as_ref().map(|under| under.crumbs.clone());
        self.hovered_merged = under.and_then(|under| under.merged);
        // The cursor tooltip is positioned from `pointer`, so a move *within*
        // one tile still has to repaint — otherwise the tooltip sticks where
        // the tile was first entered until the hover target changes.
        if self.hovered != previous || self.hovered.is_some() {
            cx.notify();
        }
    }

    pub fn on_mouse_leave(&mut self, cx: &mut Context<'_, Self>) {
        self.pointer = None;
        self.pointer_active = false;
        self.hovered_merged = None;
        if self.hovered.take().is_some() {
            cx.notify();
        }
    }

    /// Click: select, then act on a repeat click, like a file manager.
    pub fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        cx: &mut Context<'_, Self>,
    ) {
        let origin = self.treemap_origin.get();
        let x = (event.position.x - origin.x).as_f32();
        let y = (event.position.y - origin.y).as_f32();
        let crumbs = self.tile_at(x, y);

        match event.button {
            MouseButton::Left if event.click_count >= 2 => {
                if let Some((crumbs, first)) = self.tile_under(x, y) {
                    // What the tile stands for: itself, or — for the merged
                    // tail — the first child it swallowed.
                    let target = first.unwrap_or(crumbs);
                    let is_dir =
                        self.node_at(&target).is_some_and(Node::is_dir);
                    self.select(Some(target.clone()), cx);
                    if is_dir {
                        self.descend(cx);
                    } else {
                        // A file has nowhere to descend into, so the double
                        // click does what a file manager does with a file:
                        // hands it to whatever program owns its type.
                        self.open_target(&target, cx);
                    }
                }
            }
            MouseButton::Left
                if event.modifiers.control || event.modifiers.platform =>
            {
                if let Some(crumbs) = crumbs {
                    self.toggle_mark(&crumbs, cx);
                }
            }
            MouseButton::Left => {
                // A click on the merged tail selects what it stands for, so
                // the keyboard and `enter` act on a real entry rather than on
                // the directory the tile is drawn in.
                if let Some((_, first)) = self.tile_under(x, y)
                    && let Some(first) = first
                {
                    self.select_by_click(Some(first.clone()), cx);
                    self.others_pick = Some(first);
                    return;
                }
                let activate = crumbs.as_ref().is_some_and(|crumbs| {
                    self.selected.as_ref() == Some(crumbs)
                        && self.node_at(crumbs).is_some_and(Node::is_dir)
                });
                if activate {
                    // A second click on the selection opens it, like a file
                    // manager, without needing a double click.
                    self.descend(cx);
                    return;
                }
                if crumbs.is_none() {
                    // Empty mosaic ground, outside every tile: a second way
                    // to drop a focused legend type besides clicking it again.
                    self.clear_legend_focus(cx);
                }
                self.select_by_click(crumbs, cx);
            }
            MouseButton::Middle => {
                // Held down this pans; released without travelling it marks,
                // which is what a middle click has always done here. Which of
                // the two it was is settled in `on_mouse_up`.
                self.pan = Some(Pan {
                    start: event.position,
                    origin_x: self.view.origin_x,
                    origin_y: self.view.origin_y,
                    moved: false,
                });
            }
            // What `o` does, for the tile under the pointer: select it, then
            // show it in Finder, File Explorer or the file manager.
            MouseButton::Right => {
                if let Some(crumbs) = crumbs {
                    self.select(Some(crumbs), cx);
                    self.reveal_target(cx);
                }
            }
            // Buttons 8 and 9. gpui-pre maps them on X11, Wayland and
            // Windows; a mouse with no side buttons never sends them, and
            // then the header `<` / `>` and alt-arrows are the whole story.
            MouseButton::Navigate(NavigationDirection::Back)
                if self.screen == Screen::Explore =>
            {
                self.go_back(cx);
            }
            MouseButton::Navigate(NavigationDirection::Forward)
                if self.screen == Screen::Explore =>
            {
                self.go_forward(cx);
            }
            // Side buttons off the explore screen.
            MouseButton::Navigate(_) => {}
        }
    }

    /// Update an in-flight middle-button drag. Returns whether the move was
    /// part of one, in which case the mosaic is not hovered.
    fn pan_move(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let Some(pan) = self.pan else {
            return false;
        };
        // A release outside the mosaic never reaches `on_mouse_up`; the next
        // move without the button down ends the drag here instead, so a stale
        // press cannot pan on its own.
        if event.pressed_button != Some(MouseButton::Middle) {
            self.pan = None;
            return false;
        }
        let dx = (event.position.x - pan.start.x).as_f32();
        let dy = (event.position.y - pan.start.y).as_f32();
        if !pan.moved && dx.hypot(dy) < PAN_SLOP {
            return true;
        }
        let scale = self.view.scale.max(View::MIN_SCALE);
        self.view.origin_x = pan.origin_x - dx / scale;
        self.view.origin_y = pan.origin_y - dy / scale;
        self.view = self.view.clamped(self.treemap_size.get());
        self.pan = Some(Pan { moved: true, ..pan });
        cx.notify();
        true
    }

    /// Release in the mosaic: a middle button that never travelled marks the
    /// tile it went down on, the way a middle click always has; one that
    /// panned is already finished and does nothing more.
    pub fn on_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        cx: &mut Context<'_, Self>,
    ) {
        if event.button != MouseButton::Middle {
            return;
        }
        let Some(pan) = self.pan.take() else {
            return;
        };
        if pan.moved {
            return;
        }
        let origin = self.treemap_origin.get();
        let x = (event.position.x - origin.x).as_f32();
        let y = (event.position.y - origin.y).as_f32();
        if let Some(crumbs) = self.tile_at(x, y) {
            self.toggle_mark(&crumbs, cx);
        }
    }

    pub fn on_scroll_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        cx: &mut Context<'_, Self>,
    ) {
        let origin = self.treemap_origin.get();
        let x = (event.position.x - origin.x).as_f32();
        let y = (event.position.y - origin.y).as_f32();
        let lines = match event.delta {
            ScrollDelta::Lines(delta) => delta.y,
            ScrollDelta::Pixels(delta) => delta.y.as_f32() / 24.0,
        };
        if lines.abs() < f32::EPSILON {
            return;
        }
        if event.modifiers.shift {
            // Pan instead of zoom, for looking around a magnified view.
            self.view.origin_y =
                (self.view.origin_y - lines * 40.0 / self.view.scale).max(0.0);
            cx.notify();
            return;
        }
        // Ctrl turns a notch into a level: in one directory, or out one. The
        // plain wheel only magnifies, so the view stays under the reader's
        // hand and the walk out and in has a key of its own.
        if event.modifiers.control {
            if lines > 0.0 {
                self.step_in(x, y, cx);
            } else {
                self.step_out(cx);
            }
            return;
        }
        // One notch is the same step the keyboard's `+` and `-` take, so the
        // wheel and the keys agree on how far a step goes.
        let factor = if lines > 0.0 { 1.25 } else { 1.0 / 1.25 };
        self.zoom_at(x, y, factor, false, cx);
    }

    /// One level out, the way ctrl and the wheel send a notch.
    pub fn step_out(&mut self, cx: &mut Context<'_, Self>) {
        self.ascend_or_widen(cx);
    }

    /// One level in, the way ctrl and the wheel send a notch: into the
    /// directory under the pointer. The selection does not steer the wheel.
    pub fn step_in(&mut self, x: f32, y: f32, cx: &mut Context<'_, Self>) {
        let Some(target) = self.step_target(x, y) else {
            return;
        };
        let from = self.tile_body(&target).map(|rect| self.view.project(rect));
        self.enter(target, from, true, cx);
    }

    /// Advance the layout transition, if one is running.
    pub fn tick_transition(&mut self, window: &Window) {
        if let Some(transition) = self.transition {
            let (_, running) = transition.sample(Rect::default());
            if running {
                window.request_animation_frame();
            } else {
                self.transition = None;
            }
        }
    }

    /// A tile's rectangle for this frame: mid-transition it is on its way from
    /// where it was to where it is.
    fn animated_rect(&self, rect: Rect) -> Rect {
        match self.transition {
            Some(transition) => transition.sample(rect).0,
            None => rect,
        }
    }
}

/// A direction for geometric selection movement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    const fn is_backwards(self) -> bool {
        matches!(self, Self::Left | Self::Up)
    }

    /// Distance from `from` to `rect` along the axis, if `rect` lies that way.
    fn gap(self, from: &Rect, rect: &Rect) -> Option<f32> {
        let epsilon = 0.5;
        match self {
            Self::Right => {
                let gap = rect.x - from.right();
                (gap >= -epsilon).then_some(gap.max(0.0))
            }
            Self::Left => {
                let gap = from.x - rect.right();
                (gap >= -epsilon).then_some(gap.max(0.0))
            }
            Self::Down => {
                let gap = rect.y - from.bottom();
                (gap >= -epsilon).then_some(gap.max(0.0))
            }
            Self::Up => {
                let gap = from.y - rect.bottom();
                (gap >= -epsilon).then_some(gap.max(0.0))
            }
        }
    }

    /// How far off the direction's axis `rect` sits, so the nearest tile in the
    /// direction wins rather than any tile in that half-plane.
    fn offset(self, from: &Rect, rect: &Rect) -> f32 {
        let overlap =
            |a_start: f32, a_end: f32, b_start: f32, b_end: f32| -> f32 {
                (a_end.min(b_end) - a_start.max(b_start)).max(0.0)
            };
        match self {
            Self::Left | Self::Right => {
                let shared =
                    overlap(from.y, from.bottom(), rect.y, rect.bottom());
                (from.h.min(rect.h) - shared).max(0.0)
            }
            Self::Up | Self::Down => {
                let shared =
                    overlap(from.x, from.right(), rect.x, rect.right());
                (from.w.min(rect.w) - shared).max(0.0)
            }
        }
    }
}

/// What a point in the treemap is over.
struct Under {
    /// The tile's own crumbs — the parent's, for the merged tail, which is
    /// drawn in the rectangle of the directory it summarizes.
    crumbs: Vec<usize>,
    /// How many children the merged tail stands for, and the first of them.
    merged: Option<(usize, Vec<usize>)>,
}

/// A tile's label, resolved for painting.
#[derive(Clone, Debug)]
pub struct Label {
    pub text: String,
    /// Base-space rectangle; the view transform is applied while painting.
    pub rect: Rect,
    /// The band this label belongs in, when its tile reserved one. A parent's
    /// name goes in its own band, never over its children.
    pub header: Option<Rect>,
    /// Nesting depth in this view: the first level is set in bold.
    pub depth: u32,
    /// Filtered out while typing: drawn quietly.
    pub dim: bool,
    pub marked: bool,
    pub size_text: String,
}

/// The part of a tile a label actually occupies: its band when it has one,
/// otherwise the tile itself.
fn label_region(label: &Label) -> Rect {
    label.header.unwrap_or(label.rect)
}

/// Whether a projected label rectangle can touch the treemap viewport. A
/// zero-sized viewport means the first frame has not been measured yet; keep
/// everything until then.
fn label_visible(screen: Rect, viewport_w: f32, viewport_h: f32) -> bool {
    viewport_w <= 0.0
        || viewport_h <= 0.0
        || (screen.x + screen.w > 0.0
            && screen.x < viewport_w
            && screen.y + screen.h > 0.0
            && screen.y < viewport_h)
}

/// How many labels one frame will shape.
const MAX_LABELS: usize = 150;

/// Height of a top-level directory's name band, in rem.
const HEADER_REMS: f32 = 1.375;

/// Height of the slim label row a deeper open directory keeps, in rem.
const HEADER_INNER_REMS: f32 = 1.0;

/// A trail step's label: the directory's own name, or `/` for the root.
fn crumb_label(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

impl Disktree {
    /// Start again as an administrator on the root this window is headed
    /// for, with the same options, and close this window once the prompt is
    /// accepted.
    /// Declined, nothing changes. Not while a removal runs: quitting would
    /// stop a permanent delete halfway.
    pub fn restart_as_administrator(&mut self, cx: &mut Context<'_, Self>) {
        if self.restarting || self.run.is_some() {
            return;
        }
        self.restarting = true;
        cx.notify();
        // While a widening scan runs, the wider root is where this window
        // ends up, and the drive the offer is about: reopening the folder
        // still on screen would walk it again. `scan_root` equals
        // `root_path` for any other scan, and is stale once none runs.
        let root = if self.scan.is_some() {
            &self.scan_root
        } else {
            &self.root_path
        };
        let mut args =
            restart_args(&self.options, self.layout_options.max_depth, root);
        if let Some(preset) = self.power_choice {
            args.extend(["--power-efficiency".into(), preset.key().into()]);
        }
        // Off the UI thread: the prompt runs its own message loop, which
        // would re-enter this window while it is still being handled.
        let restart = cx.background_executor().spawn(async move {
            disktree_core::access::restart_as_administrator(&args)
        });
        cx.spawn(async move |this, cx| {
            let outcome = restart.await;
            let _ = this.update(cx, |this, cx| match outcome {
                Ok(()) => cx.quit(),
                Err(error) => {
                    this.restarting = false;
                    this.notice = Some((
                        format!("仍未获得管理员权限：{error}"),
                        Status::Warning,
                    ));
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// Hand `path` to the desktop, the way a file manager's double click does:
/// a directory opens a window on itself, a file opens in the program that
/// owns its type. Each platform's opener takes the path as one argument, so
/// names with spaces and brackets need no quoting here.
fn open_with_system(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    const OPENER: &str = "explorer";
    #[cfg(target_os = "macos")]
    const OPENER: &str = "open";
    #[cfg(not(any(windows, target_os = "macos")))]
    const OPENER: &str = "xdg-open";

    std::process::Command::new(OPENER)
        .arg(path)
        .spawn()
        .map(|_child| ())
}

/// The command line that reopens `root` with `options` and `depth`, in the
/// flags `parse_args` reads.
pub fn restart_args(
    options: &ScanOptions,
    depth: u32,
    root: &Path,
) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = Vec::new();
    for (on, flag) in [
        (options.apparent_size, "--apparent-size"),
        (options.follow_links, "--follow-links"),
        (!options.include_hidden, "--no-hidden"),
        (!options.one_filesystem, "--cross-filesystems"),
        (options.metric == Metric::Files, "--metric"),
    ] {
        if on {
            args.push(flag.into());
        }
    }
    if options.metric == Metric::Files {
        args.push("files".into());
    }
    args.push("--scan-threads".into());
    args.push(options.threads.max_threads.to_string().into());
    args.push(if options.threads.adaptive {
        "--adaptive-threads".into()
    } else {
        "--fixed-threads".into()
    });
    args.push("--thread-throughput-percent".into());
    args.push(
        format!("{:.0}", options.threads.retained_throughput * 100.0).into(),
    );
    args.push("--thread-system-cpu-percent".into());
    args.push(
        format!(
            "{:.0}",
            options.threads.system_cpu_limit.unwrap_or(0.0) * 100.0
        )
        .into(),
    );
    args.push("--depth".into());
    args.push(depth.to_string().into());
    args.push(root.as_os_str().to_owned());
    args
}

/// Now, in Unix seconds.
pub fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        })
}

/// Let go of a tree off the UI thread: freeing a disk's millions of nodes
/// takes a good part of a second, and nothing waits on it.
fn discard(tree: Option<Arc<Node>>) {
    if let Some(tree) = tree {
        // When no thread can be made, the closure is dropped here instead,
        // and the tree is freed in place rather than taking the window down.
        let _ = std::thread::Builder::new().spawn(move || drop(tree));
    }
}

/// The node `crumbs` point at, as somewhere to write.
fn node_at_mut<'a>(
    root: &'a mut Node,
    crumbs: &[usize],
) -> Option<&'a mut Node> {
    let mut node = root;
    for &index in crumbs {
        node = node.children.get_mut(index)?;
    }
    Some(node)
}

/// The directory that holds `root`, when one does: a drive's own root has no
/// parent, and neither has a bare relative name.
pub fn root_parent_of(root: &Path) -> Option<&Path> {
    let parent = root.parent()?;
    (!parent.as_os_str().is_empty() && parent != root).then_some(parent)
}

/// Smallest tile, in rem, that gets a label: below this a name cannot be read.
const LABEL_MIN_W_REMS: f32 = 3.375;
const LABEL_MIN_H_REMS: f32 = 0.9375;

/// How a tile stands against the find text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filtered {
    /// It matches, is inside a match, or nothing is being found.
    Shown,
    /// It holds matches: its fill steps back, its name stays readable.
    Holds,
    /// Nothing in it matches.
    Out,
}

/// The rows the recent picker offers: the directory the last run stopped in
/// first, then the roots scanned. The root already on screen is dropped, the
/// same path is never listed twice, a directory that is gone is not offered,
/// and the last-run row counts against the same ten.
pub fn recent_rows(
    last: Option<PathBuf>,
    scanned: Vec<PathBuf>,
    here: &Path,
) -> (Option<PathBuf>, Vec<PathBuf>) {
    let last = last.filter(|path| path.is_dir() && path != here);
    let mut roots: Vec<PathBuf> = Vec::new();
    for root in scanned {
        if root.as_path() == here || last.as_ref() == Some(&root) {
            continue;
        }
        if roots.contains(&root) {
            continue;
        }
        roots.push(root);
    }
    roots.truncate(crate::location::RECENT_MAX - usize::from(last.is_some()));
    (last, roots)
}

/// Where keyboard focus should go once a window is available.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusTarget {
    /// The treemap and screens, which own every key binding.
    Root,
    /// The permanent-deletion alert dialog.
    Dialog,
}

impl Render for Disktree {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl gpui_kit::IntoElement {
        // Watch the window coming back to the front, once, from the first
        // frame: whatever changed in another program then shows up here
        // without `r`.
        if self.activation.is_none() {
            self.activation = Some(cx.observe_window_activation(
                window,
                |this, window, cx| {
                    if window.is_window_active() {
                        this.reload_if_changed(cx);
                    }
                },
            ));
        }
        self.rem = window.rem_size().as_f32();
        self.tick_transition(window);
        // The titlebar names the directory on screen, however it got there:
        // a key, a click, a rescan or a folder chosen from the menu.
        let title = format!(
            "disktree · {}",
            crate::marks::display_path(
                &self.current_path(),
                self.home.as_deref()
            )
        );
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }
        crate::views::root(self, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> View {
        View {
            scale: 2.0,
            origin_x: 100.0,
            origin_y: 50.0,
        }
    }

    #[test]
    fn recent_rows_lead_with_the_last_run_and_never_repeat() {
        let temp = tempfile::TempDir::new().expect("tempdir");
        let here = temp.path().join("here");
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        for dir in [&here, &a, &b] {
            std::fs::create_dir(dir).expect("mkdir");
        }
        let (last, roots) = recent_rows(
            Some(b.clone()),
            vec![b.clone(), here.clone(), a.clone(), a.clone()],
            &here,
        );
        assert_eq!(last, Some(b));
        assert_eq!(
            roots,
            vec![a],
            "the last-run row is not repeated, the root on screen is dropped, \
             a directory listed twice shows once"
        );
    }

    #[test]
    fn recent_rows_keep_ten_rows_and_drop_gone_directories() {
        let temp = tempfile::TempDir::new().expect("tempdir");
        let here = temp.path().join("here");
        std::fs::create_dir(&here).expect("mkdir");
        let mut scanned: Vec<PathBuf> = Vec::new();
        for n in 0..12 {
            let dir = temp.path().join(format!("r{n}"));
            std::fs::create_dir(&dir).expect("mkdir");
            scanned.push(dir);
        }
        let (last, roots) =
            recent_rows(Some(scanned[0].clone()), scanned.clone(), &here);
        assert_eq!(last, Some(scanned[0].clone()));
        assert_eq!(roots.len(), 9, "ten rows, the last-run one included");
        assert_eq!(roots[0], scanned[1]);
        let (gone, _) =
            recent_rows(Some(temp.path().join("gone")), Vec::new(), &here);
        assert_eq!(gone, None, "a directory that is gone is not offered");
    }

    #[test]
    fn projecting_and_unprojecting_are_inverses() {
        let view = view();
        let (x, y) = view.unproject(400.0, 300.0);
        let rect = Rect::new(x, y, 10.0, 10.0);
        let screen = view.project(rect);
        assert!((screen.x - 400.0).abs() < 0.001);
        assert!((screen.y - 300.0).abs() < 0.001);
        assert!((screen.w - 20.0).abs() < 0.001);
    }

    #[test]
    fn zooming_keeps_the_point_under_the_cursor_still() {
        let view = View::IDENTITY;
        let (before_x, before_y) = view.unproject(300.0, 200.0);
        let zoomed = view.zoomed_at(300.0, 200.0, 2.0, View::MAX_SCALE);
        let rect = Rect::new(before_x, before_y, 1.0, 1.0);
        let screen = zoomed.project(rect);
        assert!((screen.x - 300.0).abs() < 0.01, "{screen:?}");
        assert!((screen.y - 200.0).abs() < 0.01, "{screen:?}");
    }

    #[test]
    fn clamping_never_leaves_a_margin() {
        let area = size(px(800.), px(600.));
        let clamped = View {
            scale: 2.0,
            origin_x: -500.0,
            origin_y: 900.0,
        }
        .clamped(area);
        assert!(clamped.origin_x.abs() < f32::EPSILON);
        assert!((clamped.origin_y - 300.0).abs() < f32::EPSILON);

        let identity = View {
            scale: 1.0,
            origin_x: 40.0,
            origin_y: 40.0,
        }
        .clamped(area);
        assert!(identity.origin_x.abs() < f32::EPSILON);
        assert!(identity.origin_y.abs() < f32::EPSILON);
    }

    #[test]
    fn a_transition_starts_where_the_region_was_and_ends_where_it_is() {
        // A region that occupied the whole viewport, landing in the top-left
        // quarter of the new layout: everything inside it must start twice as
        // large and centred where it was.
        let transition = LayoutTransition::new(
            Rect::new(0.0, 0.0, 800.0, 600.0),
            Rect::new(0.0, 0.0, 400.0, 300.0),
        );
        // A tile inside the destination, at the far corner.
        let tile = Rect::new(200.0, 150.0, 200.0, 150.0);
        let (_, running) = transition.sample(tile);
        assert!(running, "the transition is in flight");
        let origin = transition.origin_of(tile);
        assert!((origin.x - 400.0).abs() < 0.001, "{origin:?}");
        assert!((origin.y - 300.0).abs() < 0.001, "{origin:?}");
        assert!((origin.w - 400.0).abs() < 0.001, "{origin:?}");
        assert!((origin.h - 300.0).abs() < 0.001, "{origin:?}");

        let finished = LayoutTransition {
            started: Instant::now()
                .checked_sub(Duration::from_millis(500))
                .expect("a moment on a running machine"),
            ..transition
        };
        let (end, running) = finished.sample(tile);
        assert!(!running);
        assert_eq!(end, tile, "it ends exactly at the real layout");
    }

    #[test]
    fn a_transition_grows_a_tile_that_is_being_entered() {
        // Entering a child: the child's region becomes the viewport, so
        // everything inside it gets bigger, never smaller.
        let transition = LayoutTransition::new(
            Rect::new(100.0, 100.0, 200.0, 200.0),
            Rect::new(0.0, 0.0, 800.0, 600.0),
        );
        let tile = Rect::new(400.0, 300.0, 100.0, 100.0);
        let origin = transition.origin_of(tile);
        assert!(origin.w < tile.w, "it starts smaller: {origin:?}");
        assert!(
            origin.x > 100.0 && origin.x < 300.0,
            "and where the child was: {origin:?}"
        );
    }

    #[test]
    fn labels_rank_by_what_is_drawn_and_drop_offscreen_ones() {
        let dir = Label {
            text: "目录".into(),
            rect: Rect::new(0.0, 0.0, 1_000.0, 1_000.0),
            header: Some(Rect::new(0.0, 0.0, 200.0, 20.0)),
            depth: 0,
            dim: false,
            marked: false,
            size_text: "1 MiB".into(),
        };
        let file = Label {
            text: "文件.txt".into(),
            rect: Rect::new(0.0, 0.0, 80.0, 60.0),
            header: None,
            depth: 3,
            dim: false,
            marked: false,
            size_text: "10 KiB".into(),
        };
        let dir_region = label_region(&dir);
        let file_region = label_region(&file);
        assert!(
            file_region.w * file_region.h > dir_region.w * dir_region.h,
            "a file's whole tile outranks a directory's thin band"
        );

        assert!(label_visible(
            Rect::new(-40.0, 0.0, 80.0, 20.0),
            800.0,
            600.0
        ));
        assert!(!label_visible(
            Rect::new(820.0, 0.0, 80.0, 20.0),
            800.0,
            600.0
        ));
        assert!(!label_visible(
            Rect::new(0.0, 620.0, 80.0, 20.0),
            800.0,
            600.0
        ));
        assert!(
            label_visible(Rect::new(0.0, 0.0, 80.0, 20.0), 0.0, 0.0),
            "an unmeasured first frame keeps every label"
        );
    }

    #[test]
    fn directions_only_see_gaps_on_their_own_side() {
        let from = Rect::new(100.0, 100.0, 50.0, 50.0);
        let right = Rect::new(200.0, 100.0, 50.0, 50.0);
        let left = Rect::new(0.0, 100.0, 50.0, 50.0);
        assert!(Direction::Right.gap(&from, &right).is_some());
        assert!(Direction::Right.gap(&from, &left).is_none());
        assert!(Direction::Left.gap(&from, &left).is_some());
        assert!(Direction::Down.gap(&from, &right).is_none());
        assert_eq!(Direction::Right.gap(&from, &right), Some(50.0));
        // Aligned neighbours have no perpendicular offset; stacked ones do.
        assert!(Direction::Right.offset(&from, &right).abs() < f32::EPSILON);
        assert!(
            Direction::Right
                .offset(&from, &Rect::new(200.0, 160.0, 20.0, 20.0))
                > 0.0
        );
    }
}
