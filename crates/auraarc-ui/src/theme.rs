//! Тема AuraArc «тёмное стекло» поверх GPUI Kit (gpui-component Theme).

use gpui::{px, rgba, App, Hsla};
use gpui_component::theme::{Theme, ThemeMode};
use std::sync::atomic::{AtomicBool, Ordering};

// Палитра референса (тёмная тема — базовые значения)
pub const CYAN: u32 = 0x38C8F8;
pub const VIOLET: u32 = 0x8B7CFF;
pub const PINK: u32 = 0xFF7EB0;
pub const GREEN: u32 = 0x3ADFA0;
pub const RED: u32 = 0xFF6B7A;
pub const AMBER: u32 = 0xFFC466;
pub const TEXT: u32 = 0xECF3FF;
pub const TEXT_DIM: u32 = 0xB9C6E0;
pub const TEXT_FAINT: u32 = 0x8291B5;
pub const BG_DEEP: u32 = 0x0A1120;

/// Ширина подписи поля формы («Формат», «Каталог сохранения» и т.п.);
/// до контрола — gap(12), иначе подписи в формах «пляшут» по ширине.
pub const LABEL_W: f32 = 140.0;

// Шкалы оформления (к ним сведены страницы):
// типографика — 9 / 11.5 / 12 / 13 / 15 / 20 / 26;
// радиусы — 6 / 8 / 10 / 12 / 14.

// Светлая палитра: те же роли, но тёмный текст на белом и приглушённые
// акценты (контраст на светлом фоне; CYAN совпадает с light primary).
// UI-03: было 0x0E9FD8 — на белом это 3.1:1, мало для primary-фона кнопок
const CYAN_L: u32 = 0x0A6E97;
const VIOLET_L: u32 = 0x6A5AE0;
const PINK_L: u32 = 0xD84E7E;
const GREEN_L: u32 = 0x0E9C6C;
const RED_L: u32 = 0xD84454;
const AMBER_L: u32 = 0xA8761A;
const TEXT_L: u32 = 0x1A2438;
const TEXT_DIM_L: u32 = 0x3D4C6E;
const TEXT_FAINT_L: u32 = 0x556180;
const BG_DEEP_L: u32 = 0xEFF3FA;
/// Основа «стекла» в светлой теме — тёмная, а не белая (панели на белом).
const GLASS_BASE_L: u32 = 0x1A2438;

/// Текущий режим темы. Функции палитры читают его на каждом вызове,
/// поэтому сотни мест вызова rgb_h/tint/glass не нужно править отдельно.
/// Значение синхронизируется в apply_theme (запуск + переключатель).
static THEME_DARK: AtomicBool = AtomicBool::new(true);

pub fn is_dark() -> bool {
    THEME_DARK.load(Ordering::Relaxed)
}

/// Светлый эквивалент цвета тёмной палитры.
fn light_of(c: u32) -> u32 {
    match c {
        CYAN => CYAN_L,
        VIOLET => VIOLET_L,
        PINK => PINK_L,
        GREEN => GREEN_L,
        RED => RED_L,
        AMBER => AMBER_L,
        TEXT => TEXT_L,
        TEXT_DIM => TEXT_DIM_L,
        TEXT_FAINT => TEXT_FAINT_L,
        BG_DEEP => BG_DEEP_L,
        other => other,
    }
}

fn themed(c: u32) -> u32 {
    if is_dark() { c } else { light_of(c) }
}

pub fn rgb_h(c: u32) -> Hsla {
    gpui::rgb(themed(c)).into()
}

/// Полупрозрачное «стекло»: в тёмной теме белое, в светлой — тёмное.
/// Формат gpui::rgba — 0xRRGGBBAA.
pub fn glass(alpha: f32) -> Hsla {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    let base = if is_dark() { 0x00FF_FFFF } else { GLASS_BASE_L };
    rgba(base << 8 | a).into()
}

/// Полупрозрачный цвет палитры. Формат gpui::rgba — 0xRRGGBBAA.
pub fn tint(c: u32, alpha: f32) -> Hsla {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    rgba((themed(c) & 0x00FF_FFFF) << 8 | a).into()
}

/// Применить тему AuraArc (переключение тёмная/светлая + стеклянные правки).
/// Наложить палитру AuraArc на тему gpui-component.
fn apply_aura_palette(t: &mut Theme, dark: bool) {
    t.font_size = px(14.0);
    t.radius = px(10.0);
    t.radius_lg = px(12.0);
    t.window_radius = px(12.0);
    let c = &mut t.colors;
    if dark {
        c.background = rgb_h(BG_DEEP);
        c.foreground = rgb_h(TEXT);
        c.primary = rgb_h(CYAN);
        c.primary_hover = gpui::rgb(0x5CD2FA).into();
        c.primary_active = gpui::rgb(0x2AB1E0).into();
        c.primary_foreground = gpui::rgb(0x062A44).into();
        c.secondary = glass(0.06);
        c.secondary_hover = glass(0.10);
        c.secondary_foreground = rgb_h(TEXT);
        c.title_bar = rgba(0x0B1322E6).into();
        c.title_bar_border = glass(0.09);
        c.sidebar = glass(0.04);
        c.sidebar_border = glass(0.09);
        c.sidebar_foreground = rgb_h(TEXT_DIM);
        c.border = glass(0.09);
        // было rgba(0x080E1C99) — почти чёрная рамка/«дыра» поля
        c.input = glass(0.14);
        c.popover = rgb_h(0x101A30);
        c.popover_foreground = rgb_h(TEXT);
        c.muted = glass(0.06);
        c.muted_foreground = rgb_h(TEXT_DIM);
        c.accent = glass(0.08);
        c.accent_foreground = rgb_h(TEXT);
        c.ring = tint(CYAN, 0.85);
        c.selection = tint(CYAN, 0.22);
        // скроллбары и каретка — из палитры, а не дефолт gpui-component
        c.scrollbar = glass(0.0);
        c.scrollbar_thumb = tint(CYAN, 0.22);
        c.scrollbar_thumb_hover = tint(CYAN, 0.40);
        c.caret = rgb_h(CYAN);
        c.danger = rgb_h(RED);
        c.danger_hover = gpui::rgb(0xFF8590).into();
        c.danger_foreground = gpui::rgb(0x2A0508).into();
        c.success = rgb_h(GREEN);
        c.success_foreground = gpui::rgb(0x052A1B).into();
        c.warning = rgb_h(AMBER);
        c.warning_foreground = gpui::rgb(0x2A1E05).into();
        c.link = rgb_h(CYAN);
    } else {
        c.background = rgb_h(BG_DEEP);
        c.foreground = rgb_h(TEXT);
        c.primary = rgb_h(CYAN);
        c.primary_hover = gpui::rgb(0x2FB4E8).into();
        c.primary_active = gpui::rgb(0x0C8BC0).into();
        c.primary_foreground = gpui::rgb(0xFFFFFF).into();
        c.secondary = glass(0.05);
        c.secondary_hover = glass(0.09);
        c.secondary_foreground = rgb_h(TEXT);
        c.title_bar = rgba(0xE9EEF8F2).into();
        c.title_bar_border = rgba(0x9FB0C880).into();
        c.sidebar = glass(0.03);
        c.sidebar_border = rgba(0x9FB0C866).into();
        c.sidebar_foreground = rgb_h(TEXT_DIM);
        c.border = rgba(0x9FB0C866).into();
        // в светлой теме рамка тоже из палитры (была белая на белом)
        c.input = glass(0.14);
        c.popover = rgb_h(0xFFFFFF);
        c.popover_foreground = rgb_h(TEXT);
        c.muted = glass(0.05);
        c.muted_foreground = rgb_h(TEXT_DIM);
        c.accent = glass(0.07);
        c.accent_foreground = rgb_h(TEXT);
        c.ring = tint(CYAN, 0.85);
        c.selection = tint(CYAN, 0.18);
        // скроллбары и каретка — из палитры, а не дефолт gpui-component
        c.scrollbar = glass(0.0);
        c.scrollbar_thumb = tint(CYAN, 0.22);
        c.scrollbar_thumb_hover = tint(CYAN, 0.40);
        c.caret = rgb_h(CYAN);
        c.danger = rgb_h(RED);
        c.danger_hover = gpui::rgb(0xE25E6C).into();
        c.danger_foreground = gpui::rgb(0xFFFFFF).into();
        c.success = rgb_h(GREEN);
        c.success_foreground = gpui::rgb(0xFFFFFF).into();
        c.warning = rgb_h(AMBER);
        c.warning_foreground = gpui::rgb(0xFFFFFF).into();
        c.link = rgb_h(CYAN);
    }
}

/// Применить тему AuraArc (переключение тёмная/светлая + стеклянные правки).
pub fn apply_theme(dark: bool, cx: &mut App) {
    // Сначала режим для функций палитры — рендер уже может идти по новому флагу
    THEME_DARK.store(dark, Ordering::Relaxed);
    let mode = if dark { ThemeMode::Dark } else { ThemeMode::Light };
    // Шаг 1: правим global напрямую (синхронные подписчики, читающие global
    // между вызовами, сразу видят палитру AuraArc, а не дефолт gpui-component)
    Theme::update(cx, |t| {
        t.mode = mode;
        apply_aura_palette(t, dark);
    });
    // Шаг 2: change перезагружает зарегистрированную тему режима и затирает
    // правки цветов — накатываем палитру ещё раз после него
    Theme::change(mode, None, cx);
    Theme::update(cx, |t| {
        apply_aura_palette(t, dark);
    });
}
