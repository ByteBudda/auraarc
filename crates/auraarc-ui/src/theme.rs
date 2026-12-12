//! AuraArc design tokens and GPUI Kit theme bridge.

use gpui::{px, rgba, App, Hsla};
use gpui_component::theme::{Theme, ThemeMode};
use std::sync::atomic::{AtomicBool, Ordering};

/// Dark-side values for the Light / Dark Material Indigo token system.
/// `rgb_h` maps these canonical values to their Light equivalents when needed.
pub const BG: u32 = 0x111522;
pub const SIDE: u32 = 0x171C2A;
pub const PANEL: u32 = 0x1B2131;
pub const RAISED: u32 = 0x202638;
pub const LINE: u32 = 0x30384B;
pub const TEXT: u32 = 0xE4E8F1;
pub const SUB: u32 = 0xAAB2C4;
pub const MUTED: u32 = 0x79859D;
pub const ACCENT: u32 = 0x9999EE;
pub const ACCENT_HOVER: u32 = 0x8588DF;
pub const ACCENT_WASH: u32 = 0x292D49;
pub const ACCENT_TEXT: u32 = 0xE5E5FF;
pub const GOOD: u32 = 0x7EB79B;
pub const WARN: u32 = 0xD2AE75;
pub const BAD: u32 = 0xD4878D;

/// Compatibility aliases used by the existing page widgets while they are
/// migrated to the semantic token names.
pub const CYAN: u32 = ACCENT;
pub const VIOLET: u32 = ACCENT_HOVER;
pub const PINK: u32 = BAD;
pub const GREEN: u32 = GOOD;
pub const RED: u32 = BAD;
pub const AMBER: u32 = WARN;
pub const TEXT_DIM: u32 = SUB;
pub const TEXT_FAINT: u32 = MUTED;
pub const BG_DEEP: u32 = BG;

/// Shared width for aligned form labels.
pub const LABEL_W: f32 = 140.0;

/// Моноширинный шрифт числовых колонок. Единая точка вместо литералов
/// `"Cascadia Code"` по страницам; на не-Windows — системный аналог.
#[cfg(windows)]
pub const MONO_FONT: &str = "Cascadia Code";
#[cfg(not(windows))]
pub const MONO_FONT: &str = "DejaVu Sans Mono";

/// `false` is the product default: Light. Settings can opt into Dark.
static THEME_DARK: AtomicBool = AtomicBool::new(false);

pub fn is_dark() -> bool {
    THEME_DARK.load(Ordering::Relaxed)
}

fn light_of(color: u32) -> u32 {
    match color {
        BG => 0xE5E9F0,
        SIDE => 0xEDF0F5,
        PANEL => 0xF7F8FA,
        RAISED => 0xFFFFFF,
        LINE => 0xC9D0DC,
        TEXT => 0x252B38,
        SUB => 0x586375,
        MUTED => 0x707C8E,
        ACCENT => 0x5362A5,
        ACCENT_HOVER => 0x46558F,
        ACCENT_WASH => 0xDCE2F1,
        ACCENT_TEXT => 0x303F78,
        GOOD => 0x39775E,
        WARN => 0x8C6426,
        BAD => 0xA44750,
        // Раунд 58 (44): аудит U-1 — цвет вне таблицы не остаётся тёмным:
        // тёмные осветляются примесью белого (80%), светлые остаются как есть
        other => lighten_for_light(other),
    }
}

/// Осветление «забытого» цвета для светлой темы.
fn lighten_for_light(color: u32) -> u32 {
    let (r, g, b) = (color >> 16 & 0xFF, color >> 8 & 0xFF, color & 0xFF);
    let lum = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
    if lum >= 140.0 {
        return color; // уже светлый — не трогаем
    }
    let mix = |c: u32| -> u32 { c + ((255 - c) as f32 * 0.8) as u32 };
    (mix(r) << 16) | (mix(g) << 8) | mix(b)
}

fn themed(color: u32) -> u32 {
    if is_dark() {
        color
    } else {
        light_of(color)
    }
}

pub fn rgb_h(color: u32) -> Hsla {
    gpui::rgb(themed(color)).into()
}

/// Light cards use the slightly stronger border called out in the design spec.
pub fn card_line() -> Hsla {
    if is_dark() {
        rgb_h(LINE)
    } else {
        gpui::rgb(0xC5CDDA).into()
    }
}

/// Neutral overlay: a white wash in Dark and a text-colored wash in Light.
/// Alpha uses GPUI's `0xRRGGBBAA` representation.
pub fn glass(alpha: f32) -> Hsla {
    let alpha = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    let base = if is_dark() { 0xFFFFFF } else { 0x252B38 };
    rgba((base << 8) | alpha).into()
}

/// A semantic token with the requested opacity.
pub fn tint(color: u32, alpha: f32) -> Hsla {
    let alpha = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    rgba((themed(color) << 8) | alpha).into()
}

fn apply_aura_palette(theme: &mut Theme, dark: bool) {
    theme.font_size = px(14.0);
    theme.radius = px(8.0);
    theme.radius_lg = px(11.0);
    theme.window_radius = px(12.0);

    // The palette is centralized here so GPUI Kit components and hand-built
    // page surfaces share the same semantic roles.
    let colors = &mut theme.colors;
    colors.background = rgb_h(BG);
    colors.foreground = rgb_h(TEXT);
    colors.primary = rgb_h(ACCENT);
    colors.primary_hover = rgb_h(ACCENT_HOVER);
    colors.primary_active = rgb_h(ACCENT_HOVER);
    colors.primary_foreground = rgb_h(ACCENT_TEXT);
    colors.secondary = rgb_h(PANEL);
    colors.secondary_hover = rgb_h(RAISED);
    colors.secondary_foreground = rgb_h(TEXT);
    colors.title_bar = rgb_h(SIDE);
    colors.title_bar_border = rgb_h(LINE);
    colors.sidebar = rgb_h(SIDE);
    colors.sidebar_border = rgb_h(LINE);
    colors.sidebar_foreground = rgb_h(SUB);
    colors.border = rgb_h(LINE);
    colors.input = rgb_h(RAISED);
    colors.popover = rgb_h(RAISED);
    colors.popover_foreground = rgb_h(TEXT);
    colors.muted = rgb_h(PANEL);
    colors.muted_foreground = rgb_h(MUTED);
    colors.accent = rgb_h(ACCENT_WASH);
    colors.accent_foreground = rgb_h(ACCENT_TEXT);
    colors.ring = rgb_h(ACCENT);
    colors.selection = tint(ACCENT, if dark { 0.28 } else { 0.20 });
    colors.scrollbar = rgb_h(BG);
    colors.scrollbar_thumb = rgb_h(LINE);
    colors.scrollbar_thumb_hover = rgb_h(ACCENT_HOVER);
    colors.caret = rgb_h(ACCENT);
    colors.danger = rgb_h(BAD);
    colors.danger_hover = rgb_h(BAD);
    colors.danger_foreground = rgb_h(RAISED);
    colors.success = rgb_h(GOOD);
    colors.success_foreground = rgb_h(RAISED);
    colors.warning = rgb_h(WARN);
    colors.warning_foreground = rgb_h(RAISED);
    colors.link = rgb_h(ACCENT);
}

/// Apply the selected AuraArc theme and reapply its tokens after GPUI Kit's
/// registered theme changes.
/// Раунд 58 (44): аудит U-2 — палитра применялась дважды (update → change →
/// update): change() перезаписывает токены поверх первой палитры, достаточно
/// одного update ПОСЛЕ change.
pub fn apply_theme(dark: bool, cx: &mut App) {
    THEME_DARK.store(dark, Ordering::Relaxed);
    let mode = if dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        apply_aura_palette(theme, dark);
    });
}
