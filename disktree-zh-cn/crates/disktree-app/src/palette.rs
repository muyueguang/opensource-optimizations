//! Colour that means something.
//!
//! A tile's hue says what kind of data it is: in the name, size and file-count
//! views a file's type (picture, document, Thunder's temporary download, …),
//! and in the time view how long since it was written. Common file types carry
//! fixed, low-saturation hues; unrecognised extensions are handed colours from
//! a small dynamic palette per directory.
//!
//! Every file type has one base colour: the same kind everywhere in the mosaic
//! reads the same, whatever its size or sibling rank. The type legend can be
//! clicked to focus one kind: the selected kind takes [`Tone::Vivid`], every
//! other kind steps back to [`Tone::Deep`], and clicking the entry again or an
//! empty area restores the base colours. The time view keeps its eleven age
//! buckets across the same vivid-to-deep ramp.
//!
//! Reclaimable space is a hatch, not a colour, so "what is it" and "can it go"
//! are read independently.
//!
//! One strong colour is kept apart: the highlight, the theme's warning amber.
//! It marks the selection, the main action, reclaimable totals and the free
//! space after a removal, and nothing else, so the eye goes straight to it.
//!
//! Lightness, saturation and the surface every fill is pulled toward come
//! from the active Omarchy theme, so the mosaic sits inside it, light or dark.

use disktree_core::classify::Category;
use gpui_kit::base::ThemeAppearance;
use gpui_kit::{Hsla, Rgba};
use gpui_omarchy::Theme;

use crate::file_kinds::FixedKind;

/// How a tile's colour steps away from its base.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tone {
    /// Brighter and a little more saturated: a focused type or a recent file.
    Vivid,
    /// The plain base colour.
    Normal,
    /// Quieter and closer to the surface: other types while one is focused,
    /// or old files in the time view.
    Deep,
}

impl Tone {
    /// Vivid to deep.
    pub const ALL: [Self; 3] = [Self::Vivid, Self::Normal, Self::Deep];

    pub const fn index(self) -> usize {
        match self {
            Self::Vivid => 0,
            Self::Normal => 1,
            Self::Deep => 2,
        }
    }

    pub const fn from_index(index: usize) -> Self {
        match index {
            0 => Self::Vivid,
            1 => Self::Normal,
            _ => Self::Deep,
        }
    }
}

/// What a tile's colour stands for in the current view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColorKey {
    /// A common file type with a fixed colour.
    Fixed(FixedKind),
    /// An unknown extension given one of the dynamic palette's colours.
    Dynamic(u8),
    /// Anything without its own colour: no extension, an overflow type, the
    /// merged tail.
    Other,
    /// An [`AGE_BUCKETS`] entry in the time view.
    Age(u8),
}

impl ColorKey {
    /// How many dynamic colours unknown extensions can be handed.
    pub const DYNAMIC_COUNT: usize = 6;
    /// Time buckets in the time view, matching [`AGE_BUCKETS`].
    pub const AGE_BUCKETS: usize = 11;
    /// Colour ladders the mosaic precomputes: fixed, dynamic, other, age.
    pub const SLOTS: usize =
        FixedKind::ALL.len() + Self::DYNAMIC_COUNT + 1 + Self::AGE_BUCKETS;

    /// Where this key's ladder lives in a table of [`Self::SLOTS`] entries.
    pub const fn slot(self) -> usize {
        let fixed = FixedKind::ALL.len();
        match self {
            Self::Fixed(kind) => kind.index(),
            Self::Dynamic(index) => {
                fixed + (index as usize % Self::DYNAMIC_COUNT)
            }
            Self::Other => fixed + Self::DYNAMIC_COUNT,
            Self::Age(bucket) => {
                let bucket = bucket as usize;
                fixed
                    + Self::DYNAMIC_COUNT
                    + 1
                    + if bucket >= Self::AGE_BUCKETS {
                        Self::AGE_BUCKETS - 1
                    } else {
                        bucket
                    }
            }
        }
    }

    /// The tone this key carries when nothing is focused: age buckets climb
    /// the ramp themselves, file types keep their plain base colour.
    pub const fn tone(self) -> Tone {
        match self {
            Self::Age(bucket) => age_tone(bucket),
            Self::Fixed(_) | Self::Dynamic(_) | Self::Other => Tone::Normal,
        }
    }
}

/// How many slots belong to file-type colours, before the age buckets.
const TYPE_SLOTS: usize = FixedKind::ALL.len() + ColorKey::DYNAMIC_COUNT + 1;

/// Light-theme base colour `(hue, saturation, lightness)` of every fixed file
/// kind: the low-saturation palette chosen for long reading sessions. Hues
/// stay well apart; neutral kinds carry little saturation instead.
const fn fixed_color(kind: FixedKind) -> (f32, f32, f32) {
    match kind {
        FixedKind::Image => (0.3852, 0.2695, 0.6725),
        FixedKind::Video => (0.7614, 0.2757, 0.6373),
        FixedKind::Audio => (0.9407, 0.3191, 0.7235),
        FixedKind::Document => (0.5860, 0.4429, 0.7255),
        FixedKind::Spreadsheet => (0.1914, 0.3140, 0.6627),
        FixedKind::Presentation => (0.0741, 0.5556, 0.6824),
        FixedKind::Archive => (0.1159, 0.4659, 0.6549),
        FixedKind::Program => (0.0190, 0.4167, 0.6706),
        FixedKind::Code => (0.4830, 0.2707, 0.6451),
        FixedKind::Font => (0.6905, 0.2165, 0.8098),
        FixedKind::ThunderTemp => (0.5582, 0.3913, 0.6843),
        FixedKind::Temp => (0.1154, 0.0807, 0.6843),
    }
}

/// Hues handed to unknown extensions, each sitting in a gap between the fixed
/// colours above.
const DYNAMIC_HUES: [f32; ColorKey::DYNAMIC_COUNT] =
    [0.235, 0.30, 0.435, 0.64, 0.83, 0.985];

/// Light-theme base colour of a file-type slot.
const fn type_color(slot: usize) -> (f32, f32, f32) {
    let fixed = FixedKind::ALL.len();
    let dynamic = fixed + ColorKey::DYNAMIC_COUNT;
    if slot < fixed {
        fixed_color(FixedKind::ALL[slot])
    } else if slot < dynamic {
        (DYNAMIC_HUES[slot - fixed], 0.34, 0.68)
    } else {
        (0.60, 0.08, 0.68)
    }
}

/// Age buckets, newest first: eleven hues spanning the rainbow with a muted
/// grey-blue tail, and a vivid-to-deep tone ramp across the buckets.
const AGE_HUES: [(f32, f32); ColorKey::AGE_BUCKETS] = [
    (0.02, 1.0),   // 5 分钟内：鲜红
    (0.075, 1.0),  // 半小时内：亮橙
    (0.135, 0.95), // 1 小时内：琥珀黄
    (0.23, 0.95),  // 3 小时内：青柠绿
    (0.33, 1.0),   // 12 小时内：鲜绿
    (0.43, 1.0),   // 1 天内：青绿
    (0.53, 1.0),   // 1 周内：天青
    (0.63, 1.0),   // 本月：亮蓝
    (0.72, 0.95),  // 半年内：靛蓝
    (0.84, 0.95),  // 一年内：紫罗兰
    (0.58, 0.18),  // 更早：灰蓝
];

/// Hue and chroma of an age slot. File-type slots never come through here;
/// they read their own base colour from [`type_color`].
const fn age_slot_hue(slot: usize) -> (f32, f32) {
    let offset = slot - TYPE_SLOTS;
    let offset = if offset >= ColorKey::AGE_BUCKETS {
        ColorKey::AGE_BUCKETS - 1
    } else {
        offset
    };
    AGE_HUES[offset]
}

/// The hue a directory category is drawn in (kept for the panels, sibling
/// lists and onboarding diagrams that still speak in directory kinds), and how
/// much colour it carries.
const fn hue(category: Category) -> (f32, f32) {
    match category {
        Category::Code => (0.605, 1.0),
        Category::AgentScratch => (0.065, 1.0),
        Category::Toolchain => (0.415, 1.0),
        Category::Synced => (0.535, 1.0),
        Category::Git => (0.955, 1.0),
        Category::Media => (0.745, 1.0),
        Category::Cache => (0.125, 0.95),
        Category::Documents => (0.6, 0.18),
        Category::Other => (0.6, 0.08),
    }
}

const fn dark(theme: &Theme) -> bool {
    matches!(theme.appearance, ThemeAppearance::Dark)
}

/// Saturation of the three tones on a dark theme.
const DARK_SAT: [f32; 3] = [0.86, 0.64, 0.42];
/// Saturation of the three tones on a light theme.
const LIGHT_SAT: [f32; 3] = [0.82, 0.60, 0.38];
/// How far each tone sits below the vivid one on a dark theme.
const DARK_TONE_DROP: [f32; 3] = [0.0, 0.055, 0.11];
/// How far each tone sits above the vivid one on a light theme.
const LIGHT_TONE_RISE: [f32; 3] = [0.0, 0.06, 0.12];
/// How much deeper levels lift away from the dark background.
const DEPTH_LIFT: f32 = 0.022;
/// How much deeper levels drop away from the light background.
const DEPTH_DROP: f32 = 0.025;
/// Share of the theme surface mixed into each fill.
const SURFACE_TINT: f32 = 0.05;
/// Minimum contrast between a fill and its label.
const MIN_CONTRAST: f32 = 4.5;

/// The label colour a fill is checked against.
const fn label_base(theme: &Theme) -> Hsla {
    if dark(theme) {
        theme.bright
    } else {
        theme.foreground
    }
}

/// WCAG relative luminance of a colour.
fn luminance(color: Hsla) -> f32 {
    let rgb = color.to_rgb();
    let linear = |channel: f32| {
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126_f32.mul_add(
        linear(rgb.r),
        0.7152_f32.mul_add(linear(rgb.g), 0.0722 * linear(rgb.b)),
    )
}

/// WCAG contrast ratio between two opaque colours.
pub fn contrast_ratio(left: Hsla, right: Hsla) -> f32 {
    let (a, b) = (luminance(left), luminance(right));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The lightness at which `h` at saturation `s` still keeps label contrast,
/// leaving room for the depth steps to move away from the background.
fn readable_edge(theme: &Theme, h: f32, s: f32) -> f32 {
    let text = label_base(theme);
    let is_dark = dark(theme);
    let (mut low, mut high) = if is_dark { (0.08, 0.95) } else { (0.45, 0.97) };
    for _ in 0..16 {
        let mid = (low + high) * 0.5;
        let ratio = contrast_ratio(
            Hsla {
                h,
                s,
                l: mid,
                a: 1.0,
            },
            text,
        );
        if is_dark {
            // Lighter text on a fill: lightness has a ceiling.
            if ratio >= MIN_CONTRAST {
                low = mid;
            } else {
                high = mid;
            }
        } else {
            // Dark text on a fill: lightness has a floor.
            if ratio >= MIN_CONTRAST {
                high = mid;
            } else {
                low = mid;
            }
        }
    }
    if is_dark { low } else { high }
}

/// The fill for a tile carrying `key` at `depth` levels into the view, in the
/// key's own canonical tone.
pub fn color_fill(theme: &Theme, key: ColorKey, depth: u32) -> Hsla {
    color_fill_toned(theme, key, key.tone(), depth)
}

/// The fill for a tile carrying `key` in an explicit [`Tone`].
pub fn color_fill_toned(
    theme: &Theme,
    key: ColorKey,
    tone: Tone,
    depth: u32,
) -> Hsla {
    color_fill_slot_toned(theme, key.slot(), tone, depth)
}

/// Bring a fill back to label contrast by moving its lightness away from the
/// label text, keeping its hue and saturation.
fn ensure_label_contrast(theme: &Theme, color: Hsla) -> Hsla {
    let text = label_base(theme);
    if contrast_ratio(color, text) >= MIN_CONTRAST {
        return color;
    }
    let is_dark = dark(theme);
    let (mut low, mut high) = if is_dark {
        (0.02, color.l)
    } else {
        (color.l, 0.995)
    };
    for _ in 0..16 {
        let mid = (low + high) * 0.5;
        let candidate = Hsla {
            h: color.h,
            s: color.s,
            l: mid,
            a: 1.0,
        };
        let ok = contrast_ratio(candidate, text) >= MIN_CONTRAST;
        if is_dark {
            if ok {
                low = mid;
            } else {
                high = mid;
            }
        } else if ok {
            high = mid;
        } else {
            low = mid;
        }
    }
    Hsla {
        h: color.h,
        s: color.s,
        l: if is_dark { low } else { high },
        a: 1.0,
    }
}

/// Saturation a file type takes on a dark theme: close to the approved
/// low-saturation palette, a little raised so colours still separate on a
/// dark ground.
fn dark_type_saturation(s: f32) -> f32 {
    if s < 0.12 {
        s.max(0.10)
    } else {
        (s * 1.15).clamp(0.24, 0.56)
    }
}

/// The fill for the colour ladder in `slot`, in an explicit [`Tone`].
///
/// File-type slots keep one colour at every depth: clicking a legend entry
/// brightens that type and steps the rest back, without size or nesting
/// changing the shade. Age slots keep their depth ladder, so deeper buckets
/// remain distinct.
pub fn color_fill_slot_toned(
    theme: &Theme,
    slot: usize,
    tone: Tone,
    depth: u32,
) -> Hsla {
    if slot < TYPE_SLOTS {
        return type_fill(theme, slot, tone);
    }
    age_fill(theme, slot, tone, depth)
}

fn type_fill(theme: &Theme, slot: usize, tone: Tone) -> Hsla {
    let (h, base_s, base_l) = type_color(slot);
    if dark(theme) {
        let s = dark_type_saturation(base_s);
        let edge = readable_edge(theme, h, s);
        let fill = match tone {
            Tone::Vivid => {
                let focused_s = (s * 1.25).min(0.68);
                let focused_edge = readable_edge(theme, h, focused_s);
                mix(
                    Hsla {
                        h,
                        s: focused_s,
                        l: focused_edge,
                        a: 1.0,
                    },
                    theme.inset,
                    SURFACE_TINT,
                )
            }
            Tone::Normal => mix(
                Hsla {
                    h,
                    s,
                    l: (edge - 0.055).max(0.10),
                    a: 1.0,
                },
                theme.inset,
                SURFACE_TINT,
            ),
            // Unfocused types leave their hue behind and become a plain
            // neutral grey, so the focused type reads as the only colour.
            Tone::Deep => Hsla {
                h: 0.58,
                s: 0.03,
                l: 0.24,
                a: 1.0,
            },
        };
        return ensure_label_contrast(theme, fill);
    }
    let fill = match tone {
        Tone::Vivid => mix(
            Hsla {
                h,
                s: (base_s + 0.07).min(0.66),
                l: (base_l + 0.06).clamp(0.80, 0.86),
                a: 1.0,
            },
            theme.inset,
            SURFACE_TINT,
        ),
        Tone::Normal => mix(
            Hsla {
                h,
                s: base_s,
                l: base_l,
                a: 1.0,
            },
            theme.inset,
            SURFACE_TINT,
        ),
        // A shared warm grey: white-washing toward the cream ground made
        // unfocused types look pale and nearly identical; grey keeps them
        // quiet without competing with the brightened focus colour.
        Tone::Deep => Hsla {
            h: 0.10,
            s: 0.03,
            l: 0.76,
            a: 1.0,
        },
    };
    ensure_label_contrast(theme, fill)
}

/// The time view's fill: its own vivid-to-deep ramp and depth steps.
fn age_fill(theme: &Theme, slot: usize, tone: Tone, depth: u32) -> Hsla {
    let (h, chroma) = age_slot_hue(slot);
    let is_dark = dark(theme);
    let tone_index = tone.index();
    let step = depth.min(4) as f32;
    let s = if is_dark {
        DARK_SAT[tone_index] * chroma
    } else {
        LIGHT_SAT[tone_index] * chroma
    };
    let edge = readable_edge(theme, h, s);
    let base_l = if is_dark {
        DEPTH_LIFT.mul_add(-3.0, edge) - DARK_TONE_DROP[tone_index]
    } else {
        DEPTH_DROP.mul_add(3.0, edge) + LIGHT_TONE_RISE[tone_index]
    };
    let l = if is_dark {
        (base_l + step * DEPTH_LIFT).clamp(0.09, 0.95)
    } else {
        (base_l - step * DEPTH_DROP).clamp(0.08, 0.96)
    };
    // Pulled a little toward the theme surface, so each theme tints it
    // without washing the hue out.
    let fill = mix(Hsla { h, s, l, a: 1.0 }, theme.inset, SURFACE_TINT);
    if contrast_ratio(fill, label_base(theme)) >= MIN_CONTRAST {
        return fill;
    }
    // The depth lift can push a base fill close enough to the label colour
    // that its contrast falls short; back the lightness off just enough.
    let text = label_base(theme);
    let safe = |lightness: f32| {
        contrast_ratio(
            mix(
                Hsla {
                    h,
                    s,
                    l: lightness,
                    a: 1.0,
                },
                theme.inset,
                SURFACE_TINT,
            ),
            text,
        ) >= MIN_CONTRAST
    };
    let (mut low, mut high) = if is_dark { (0.02, l) } else { (l, 0.995) };
    for _ in 0..16 {
        let mid = (low + high) * 0.5;
        if safe(mid) {
            if is_dark {
                low = mid;
            } else {
                high = mid;
            }
        } else if is_dark {
            high = mid;
        } else {
            low = mid;
        }
    }
    mix(
        Hsla {
            h,
            s,
            l: if is_dark { low } else { high },
            a: 1.0,
        },
        theme.inset,
        SURFACE_TINT,
    )
}

/// The saturated version of `key`: the strip over a top-level tile and the
/// legend swatch, using the key's canonical tone.
pub fn color_accent(theme: &Theme, key: ColorKey) -> Hsla {
    color_accent_toned(theme, key, key.tone())
}

/// The saturated version of `key` in an explicit [`Tone`].
pub fn color_accent_toned(theme: &Theme, key: ColorKey, tone: Tone) -> Hsla {
    color_accent_slot_toned(theme, key.slot(), tone)
}

/// The saturated version of the colour ladder in `slot`, in a [`Tone`].
pub fn color_accent_slot_toned(theme: &Theme, slot: usize, tone: Tone) -> Hsla {
    if slot < TYPE_SLOTS {
        return type_accent(theme, slot, tone);
    }
    let (h, chroma) = age_slot_hue(slot);
    let tone_index = tone.index();
    let (s, l) = if dark(theme) {
        (
            [0.92, 0.78, 0.62][tone_index] * chroma,
            [0.62, 0.54, 0.44][tone_index],
        )
    } else {
        (
            [0.88, 0.72, 0.54][tone_index] * chroma,
            [0.44, 0.50, 0.56][tone_index],
        )
    };
    Hsla { h, s, l, a: 1.0 }
}

fn type_accent(theme: &Theme, slot: usize, tone: Tone) -> Hsla {
    let (h, base_s, base_l) = type_color(slot);
    if dark(theme) {
        let s = dark_type_saturation(base_s);
        let (scale, l) = match tone {
            Tone::Vivid => (1.25, 0.70),
            Tone::Normal => (1.0, 0.60),
            Tone::Deep => {
                return Hsla {
                    h: 0.58,
                    s: 0.04,
                    l: 0.36,
                    a: 1.0,
                };
            }
        };
        return Hsla {
            h,
            s: (s * scale).min(0.68),
            l,
            a: 1.0,
        };
    }
    let base = Hsla {
        h,
        s: base_s,
        l: base_l,
        a: 1.0,
    };
    match tone {
        Tone::Vivid => Hsla {
            h,
            s: (base_s + 0.07).min(0.68),
            l: (base_l + 0.06).clamp(0.76, 0.84),
            a: 1.0,
        },
        Tone::Normal => base,
        Tone::Deep => Hsla {
            h: 0.10,
            s: 0.04,
            l: 0.70,
            a: 1.0,
        },
    }
}

/// The saturated version of a category's hue: the strip over a top-level
/// directory in the panels, sibling lists and onboarding diagrams that still
/// speak in directory kinds.
pub fn category_accent(theme: &Theme, category: Category) -> Hsla {
    let (h, chroma) = hue(category);
    let (s, l) = if dark(theme) {
        (0.42 * chroma, 0.52)
    } else {
        (0.45 * chroma, 0.46)
    };
    Hsla { h, s, l, a: 1.0 }
}

/// The age ramp, newest first, in minutes: within 5 minutes, half an hour,
/// an hour, three hours, twelve hours, a day, a week, this month, half a
/// year, a year, older.
pub const AGE_BUCKETS: [(i64, &str); ColorKey::AGE_BUCKETS] = [
    (5, "5 分钟内"),
    (30, "半小时内"),
    (60, "1 小时内"),
    (180, "3 小时内"),
    (720, "12 小时内"),
    (1440, "1 天内"),
    (10_080, "1 周内"),
    (43_200, "本月"),
    (262_080, "半年内"),
    (525_600, "一年内"),
    (i64::MAX, "更早"),
];

/// Which [`AGE_BUCKETS`] entry an age in minutes falls in.
pub fn age_bucket(minutes: i64) -> usize {
    AGE_BUCKETS
        .iter()
        .position(|(limit, _)| minutes <= *limit)
        .unwrap_or(AGE_BUCKETS.len() - 1)
}

/// The vivid-to-deep tone an age bucket carries.
pub const fn age_tone(bucket: u8) -> Tone {
    let bucket = bucket as usize;
    let index = if bucket >= ColorKey::AGE_BUCKETS {
        ColorKey::AGE_BUCKETS - 1
    } else {
        bucket
    };
    Tone::from_index(index * 3 / ColorKey::AGE_BUCKETS)
}

/// The one strong colour: selection, the main action, what can be had back.
pub const fn highlight(theme: &Theme) -> Hsla {
    theme.warning
}

/// Text on a filled highlight.
pub const fn on_highlight(theme: &Theme) -> Hsla {
    if dark(theme) {
        theme.background
    } else {
        theme.bright
    }
}

/// The diagonal hatch over reclaimable space: quiet enough to leave the hue
/// readable, visible on every fill.
pub fn hatch(theme: &Theme) -> Hsla {
    if dark(theme) {
        theme.bright.opacity(0.16)
    } else {
        theme.foreground.opacity(0.18)
    }
}

/// Linear interpolation between two colours, in RGB: interpolating hue
/// would drag a colour around the wheel on its way to a grey.
pub fn mix(from: Hsla, to: Hsla, t: f32) -> Hsla {
    let t = t.clamp(0.0, 1.0);
    let lerp = |a: f32, b: f32| (b - a).mul_add(t, a);
    let (a, b) = (from.to_rgb(), to.to_rgb());
    Hsla::from(Rgba {
        r: lerp(a.r, b.r),
        g: lerp(a.g, b.g),
        b: lerp(a.b, b.b),
        a: lerp(a.a, b.a),
    })
}

/// A tile's name on top of its fill.
pub fn label_color(theme: &Theme, depth: u32) -> Hsla {
    let base = label_base(theme);
    if depth == 0 { base } else { base.opacity(0.88) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(appearance: ThemeAppearance) -> Theme {
        match appearance {
            ThemeAppearance::Dark => Theme::tokyo_night(),
            ThemeAppearance::Light => Theme::flexoki_light(),
        }
    }

    /// Two swatches read as different colours when their hues are well apart
    /// or their rendered RGB differs enough to separate side by side.
    fn apart(left: Hsla, right: Hsla) -> bool {
        let hue = (left.h - right.h).abs();
        let hue = hue.min(1.0 - hue);
        let (a, b) = (left.to_rgb(), right.to_rgb());
        let (dr, dg, db) = (a.r - b.r, a.g - b.g, a.b - b.b);
        let distance = dr.mul_add(dr, dg.mul_add(dg, db * db)).sqrt();
        hue > 0.045 || distance > 0.055
    }

    #[test]
    fn every_legend_category_has_its_own_hue() {
        let theme = theme(ThemeAppearance::Dark);
        let fills: Vec<Hsla> = Category::LEGEND
            .iter()
            .map(|&category| category_accent(&theme, category))
            .collect();
        for (index, left) in fills.iter().enumerate() {
            for right in &fills[index + 1..] {
                let apart = (left.h - right.h).abs() > 0.03
                    || (left.s - right.s).abs() > 0.1;
                assert!(apart, "{left:?} and {right:?} read as one colour");
            }
        }
    }

    #[test]
    fn every_fixed_file_kind_has_its_own_hue() {
        for appearance in [ThemeAppearance::Dark, ThemeAppearance::Light] {
            let theme = theme(appearance);
            let accents: Vec<Hsla> = FixedKind::ALL
                .iter()
                .map(|&kind| color_accent(&theme, ColorKey::Fixed(kind)))
                .collect();
            for (index, left) in accents.iter().enumerate() {
                for (offset, right) in accents[index + 1..].iter().enumerate() {
                    let other = FixedKind::ALL[index + 1 + offset];
                    assert!(
                        apart(*left, *right),
                        "{:?} and {other:?} read as one colour ({appearance:?})",
                        FixedKind::ALL[index]
                    );
                }
            }
        }
    }

    #[test]
    fn thunder_temp_sits_in_the_thunder_blue_and_apart_from_its_neighbours() {
        let theme = theme(ThemeAppearance::Dark);
        let thunder =
            color_accent(&theme, ColorKey::Fixed(FixedKind::ThunderTemp));
        assert!(
            (0.52..0.59).contains(&thunder.h),
            "Thunder's blue, got {}",
            thunder.h
        );
        assert!(thunder.s > 0.3, "it should read as blue, not grey");
        for other in [
            FixedKind::Document,
            FixedKind::Code,
            FixedKind::Font,
            FixedKind::Video,
        ] {
            let swatch = color_accent(&theme, ColorKey::Fixed(other));
            assert!(
                apart(thunder, swatch),
                "Thunder temp must stand apart from {other:?}"
            );
        }
    }

    #[test]
    fn dynamic_colours_are_apart_from_each_other_and_from_the_fixed_ones() {
        let theme = theme(ThemeAppearance::Dark);
        let dynamics: Vec<Hsla> = (0..ColorKey::DYNAMIC_COUNT as u8)
            .map(|index| color_accent(&theme, ColorKey::Dynamic(index)))
            .collect();
        for (index, left) in dynamics.iter().enumerate() {
            for right in &dynamics[index + 1..] {
                assert!(apart(*left, *right), "{left:?} and {right:?}");
            }
        }
        for (slot, dynamic) in dynamics.iter().enumerate() {
            for &kind in &FixedKind::ALL {
                let fixed = color_accent(&theme, ColorKey::Fixed(kind));
                assert!(
                    (dynamic.h - fixed.h).abs() > 0.03
                        || (dynamic.s - fixed.s).abs() > 0.1,
                    "dynamic {slot} collides with {kind:?}"
                );
            }
        }
    }

    #[test]
    fn tones_run_from_vivid_to_deep() {
        for appearance in [ThemeAppearance::Dark, ThemeAppearance::Light] {
            let theme = theme(appearance);
            let key = ColorKey::Fixed(FixedKind::Document);
            let fills: Vec<Hsla> = Tone::ALL
                .iter()
                .map(|&tone| color_fill_toned(&theme, key, tone, 0))
                .collect();
            assert!(fills[0].s > fills[1].s && fills[1].s > fills[2].s);
            assert!(
                fills[0].l > fills[1].l,
                "the focused tone should read brighter than the base"
            );
            assert!(
                fills[0].s > 0.25,
                "focused fills should still carry colour, got {}",
                fills[0].s
            );
        }
    }

    #[test]
    fn unfocused_types_recede_as_neutral_grey() {
        for appearance in [ThemeAppearance::Dark, ThemeAppearance::Light] {
            let theme = theme(appearance);
            let mut dimmed = Vec::new();
            for &kind in &FixedKind::ALL {
                let key = ColorKey::Fixed(kind);
                let fill = color_fill_toned(&theme, key, Tone::Deep, 0);
                let accent = color_accent_toned(&theme, key, Tone::Deep);
                assert!(
                    fill.s < 0.08 && accent.s < 0.08,
                    "{appearance:?} {kind:?} should drop its hue, got \
                     fill {fill:?} accent {accent:?}"
                );
                dimmed.push(fill);
                let vivid = color_fill_toned(&theme, key, Tone::Vivid, 0);
                let normal = color_fill_toned(&theme, key, Tone::Normal, 0);
                assert!(
                    vivid.l > normal.l,
                    "{appearance:?} {kind:?}: focused fill should be brighter"
                );
            }
            // Every unfocused type shares the same quiet grey.
            assert!(dimmed.windows(2).all(|pair| pair[0] == pair[1]));
            let gray = dimmed[0].to_rgb();
            let spread = (gray.r - gray.g)
                .abs()
                .max((gray.g - gray.b).abs())
                .max((gray.r - gray.b).abs());
            assert!(
                spread < 0.04,
                "{appearance:?}: dimmed fill is not neutral: {gray:?}"
            );
        }
    }

    #[test]
    fn fills_keep_label_contrast() {
        for appearance in [ThemeAppearance::Dark, ThemeAppearance::Light] {
            let theme = theme(appearance);
            let text = label_base(&theme);
            for key in [
                ColorKey::Fixed(FixedKind::Image),
                ColorKey::Fixed(FixedKind::Archive),
                ColorKey::Fixed(FixedKind::Document),
                ColorKey::Fixed(FixedKind::ThunderTemp),
                ColorKey::Fixed(FixedKind::Temp),
                ColorKey::Dynamic(0),
                ColorKey::Other,
                ColorKey::Age(0),
                ColorKey::Age(10),
            ] {
                for tone in Tone::ALL {
                    for depth in 0..=4 {
                        let fill = color_fill_toned(&theme, key, tone, depth);
                        let ratio = contrast_ratio(fill, text);
                        assert!(
                            ratio >= MIN_CONTRAST - 0.05,
                            "{appearance:?} {key:?} {tone:?} depth {depth}: \
                             contrast {ratio:.2}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn type_tiles_keep_one_colour_at_every_depth() {
        for appearance in [ThemeAppearance::Dark, ThemeAppearance::Light] {
            let theme = theme(appearance);
            for key in [
                ColorKey::Fixed(FixedKind::Image),
                ColorKey::Fixed(FixedKind::ThunderTemp),
                ColorKey::Dynamic(0),
                ColorKey::Other,
            ] {
                let top = color_fill(&theme, key, 0);
                let deep = color_fill(&theme, key, 3);
                assert_eq!(
                    top, deep,
                    "{appearance:?} {key:?} changed tone with depth"
                );
            }
        }
    }

    #[test]
    fn deeper_age_tiles_lift_away_from_the_background() {
        for appearance in [ThemeAppearance::Dark, ThemeAppearance::Light] {
            let theme = theme(appearance);
            let distance = |value: Hsla| (value.l - theme.background.l).abs();
            let key = ColorKey::Age(0);
            let top = color_fill(&theme, key, 0);
            let deep = color_fill(&theme, key, 3);
            // Away from the background: lighter on dark, darker on light.
            assert!(
                distance(deep) > distance(top) + 0.05,
                "{appearance:?} {key:?}"
            );
        }
    }

    #[test]
    fn the_highlight_is_not_part_of_the_ladder() {
        let theme = theme(ThemeAppearance::Dark);
        let highlight = highlight(&theme);
        assert!((highlight.h - theme.warning.h).abs() < 1e-6);
        assert!((highlight.s - theme.warning.s).abs() < 1e-6);
        assert!((highlight.l - theme.warning.l).abs() < 1e-6);
    }

    #[test]
    fn age_buckets_cover_every_age_in_order() {
        let checks = [
            (0, 0),
            (5, 0),
            (6, 1),
            (30, 1),
            (31, 2),
            (60, 2),
            (61, 3),
            (180, 3),
            (181, 4),
            (720, 4),
            (721, 5),
            (1440, 5),
            (1441, 6),
            (10_080, 6),
            (10_081, 7),
            (43_200, 7),
            (43_201, 8),
            (262_080, 8),
            (262_081, 9),
            (525_600, 9),
            (525_601, 10),
        ];
        for (minutes, bucket) in checks {
            assert_eq!(age_bucket(minutes), bucket, "{minutes} minutes");
        }
        let theme = theme(ThemeAppearance::Dark);
        assert!(
            color_fill(&theme, ColorKey::Age(0), 0).s
                > color_fill(&theme, ColorKey::Age(10), 0).s
        );
        assert!(
            color_fill(&theme, ColorKey::Age(0), 0).l
                > color_fill(&theme, ColorKey::Age(10), 0).l
        );
    }

    #[test]
    fn age_buckets_are_easy_to_tell_apart() {
        for appearance in [ThemeAppearance::Dark, ThemeAppearance::Light] {
            let theme = theme(appearance);
            let swatches: Vec<Hsla> = (0..AGE_BUCKETS.len())
                .map(|bucket| color_accent(&theme, ColorKey::Age(bucket as u8)))
                .collect();
            for (index, left) in swatches.iter().enumerate() {
                for right in &swatches[index + 1..] {
                    assert!(
                        apart(*left, *right),
                        "two age buckets look alike ({appearance:?}): \
                         {left:?} / {right:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn mixing_toward_a_grey_keeps_the_hue() {
        let theme = theme(ThemeAppearance::Dark);
        let orange = category_accent(&theme, Category::AgentScratch);
        let mixed = mix(orange, theme.inset, 0.3);
        assert!((mixed.h - orange.h).abs() < 0.02, "{mixed:?}");
    }

    #[test]
    fn mix_clamps_its_parameter() {
        let theme = theme(ThemeAppearance::Dark);
        let clamped_low = mix(theme.background, theme.accent, -1.0).l;
        let clamped_high = mix(theme.background, theme.accent, 2.0).l;
        assert!((clamped_low - theme.background.l).abs() < 1e-3);
        assert!((clamped_high - theme.accent.l).abs() < 1e-3);
    }
}
