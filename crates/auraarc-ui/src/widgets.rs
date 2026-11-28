//! Общие визуальные элементы AuraArc: поверхности, контекстные кнопки,
//! типовые состояния и плитки файлов.

use gpui::{
    div, px, AnyElement, ClickEvent, Div, InteractiveElement, IntoElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled,
};
use gpui_component::{h_flex, v_flex, Icon, IconName, Sizable};

use crate::theme::{
    card_line, glass, rgb_h, tint, ACCENT, ACCENT_HOVER, ACCENT_TEXT, BG, CYAN, MUTED, PANEL,
    RAISED, SUB, TEXT, TEXT_DIM, TEXT_FAINT,
};

/// Оконный фон использует базовый токен напрямую; страницы рисуют свои surfaces.
pub fn background_layer() -> Div {
    div().absolute().inset_0().bg(rgb_h(BG))
}

/// Surface карточки: сплошной panel и семантическая рамка.
pub fn glass_panel() -> Div {
    div()
        .rounded(px(10.0))
        .bg(rgb_h(PANEL))
        .border_1()
        .border_color(card_line())
}

/// Компактная контекстная кнопка тулбара Browse; `primary` отмечает главное действие.
pub fn toolbar_button(
    id: &'static str,
    icon: impl Into<Icon>,
    label: &'static str,
    enabled: bool,
    primary: bool,
    on_click: impl Fn(&ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let base = h_flex()
        .id(id)
        .items_center()
        .justify_center()
        .h(px(32.0))
        .px(px(10.0))
        .rounded(px(8.0))
        .gap(px(7.0))
        .border_1()
        .border_color(glass(0.0));

    if !enabled {
        base.child(
            Icon::new(icon)
                .with_size(gpui_component::Size::Small)
                .text_color(rgb_h(MUTED)),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb_h(MUTED))
                .child(label.to_string()),
        )
    } else if primary {
        base.cursor_pointer()
            .on_click(on_click)
            .bg(rgb_h(ACCENT))
            .border_color(rgb_h(ACCENT))
            .hover(|style| {
                style
                    .bg(rgb_h(ACCENT_HOVER))
                    .border_color(rgb_h(ACCENT_HOVER))
            })
            .child(
                Icon::new(icon)
                    .with_size(gpui_component::Size::Small)
                    .text_color(rgb_h(ACCENT_TEXT)),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb_h(ACCENT_TEXT))
                    .child(label.to_string()),
            )
    } else {
        base.cursor_pointer()
            .on_click(on_click)
            .hover(|style| style.bg(rgb_h(RAISED)).border_color(tint(ACCENT, 0.22)))
            .active(|style| style.bg(rgb_h(PANEL)))
            .child(
                Icon::new(icon)
                    .with_size(gpui_component::Size::Small)
                    .text_color(rgb_h(SUB)),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb_h(SUB))
                    .child(label.to_string()),
            )
    }
}

/// Плита-иконка файла с цветом по расширению (как в референсе).
pub fn file_badge(path: &str, is_dir: bool) -> AnyElement {
    let color = crate::fmt::badge_color(path, is_dir);
    if is_dir {
        return h_flex()
            .justify_center()
            .w(px(24.0))
            .h(px(25.0))
            .rounded(px(7.0))
            .bg(tint(color, 0.16))
            .border_1()
            .border_color(tint(color, 0.45))
            .child(
                Icon::new(IconName::FolderClosed)
                    .text_color(tint(color, 0.95))
                    .with_size(gpui_component::Size::Small),
            )
            .into_any_element();
    }
    let ext = crate::fmt::ext_of(path)
        .map(|e| {
            // считаем символы, а не байты: кириллическое «.док» — 3 символа,
            // но 6 байт UTF-8 и раньше заменялось на «файл».
            // UI-02: длинные расширения ОБРЕЗАЕМ до 4 символов в верхнем
            // регистре (TORR, YAML, LOCK) вместо обезличенного «файл»
            let e = e.to_uppercase();
            if e.chars().count() > 4 {
                e.chars().take(4).collect()
            } else {
                e
            }
        })
        .unwrap_or_else(|| "ФАЙЛ".into());
    h_flex()
        .justify_center()
        .w(px(24.0))
        .h(px(25.0))
        .rounded(px(7.0))
        .bg(tint(color, 0.16))
        .border_1()
        .border_color(tint(color, 0.45))
        .child(
            div()
                .text_size(px(8.5))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(tint(color, 0.98))
                .child(ext),
        )
        .into_any_element()
}

/// Заголовок страницы + подзаголовок.
pub fn page_title(title: &str, subtitle: &str) -> Div {
    v_flex()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(19.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb_h(TEXT))
                .child(title.to_string()),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb_h(TEXT_FAINT))
                .child(subtitle.to_string()),
        )
}

/// Заголовок секции внутри стеклянной панели: циановая точка + название.
/// Раньше был локальной копией в settings.rs — теперь один вид на всех страницах.
pub fn section_title(text: &str) -> Div {
    h_flex()
        .gap(px(8.0))
        .items_center()
        .child(div().size(px(6.0)).rounded_full().bg(tint(CYAN, 0.55)))
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgb_h(TEXT))
                .child(text.to_string()),
        )
}

/// Пустое состояние (иконка + заголовок + подсказка).
pub fn empty_state(icon: IconName, title: &str, hint: &str) -> Div {
    v_flex()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .py(px(48.0))
        .child(
            h_flex()
                .justify_center()
                .size(px(64.0))
                .rounded(px(18.0))
                .bg(glass(0.05))
                .border_1()
                .border_color(glass(0.09))
                .child(
                    Icon::new(icon)
                        .text_color(tint(CYAN, 0.75))
                        .with_size(gpui_component::Size::Large),
                ),
        )
        .child(
            div()
                .text_size(px(15.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgb_h(TEXT))
                .child(title.to_string()),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb_h(TEXT_FAINT))
                .child(hint.to_string()),
        )
}

/// Кнопка сегментного переключателя (формат 7z/zip и т.п.).
/// id — динамический (SharedString): чипы форматов строятся из
/// единого списка FORMAT_LIST с id по расширению.
pub fn seg_button(
    id: impl Into<SharedString>,
    label: &'static str,
    selected: bool,
    on_click: impl Fn(&ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let base = h_flex()
        .id(id.into())
        .justify_center()
        .px(px(18.0))
        .h(px(32.0))
        .rounded(px(8.0))
        .text_size(px(13.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .cursor_pointer()
        .on_click(on_click)
        .child(label.to_string());
    if selected {
        base.bg(rgb_h(ACCENT))
            .text_color(rgb_h(ACCENT_TEXT))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .hover(|style| style.bg(rgb_h(ACCENT_HOVER)))
    } else {
        base.bg(rgb_h(PANEL))
            .text_color(rgb_h(TEXT_DIM))
            .hover(|style| style.bg(rgb_h(RAISED)))
    }
}

/// Строка «метка: значение» для сводки.
pub fn kv(label: &str, value: impl IntoElement) -> Div {
    h_flex()
        .justify_between()
        .py(px(6.0))
        .border_b_1()
        .border_color(glass(0.06))
        .child(
            div()
                .text_size(px(13.0))
                .text_color(rgb_h(TEXT_FAINT))
                .child(label.to_string()),
        )
        .child(
            div()
                .text_size(px(13.0))
                .text_color(rgb_h(TEXT_DIM))
                .child(value),
        )
}

/// Крупная карточка-действие на главной.
pub fn action_card(
    id: &'static str,
    icon: impl Into<Icon>,
    title: &'static str,
    subtitle: &'static str,
    accent: u32,
    on_click: impl Fn(&ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .items_center()
        .gap(px(14.0))
        .p(px(16.0))
        .flex_1()
        .min_w(px(200.0))
        .rounded(px(12.0))
        .bg(glass(0.05))
        .border_1()
        .border_color(glass(0.09))
        .cursor_pointer()
        .hover(|s| s.bg(glass(0.09)).border_color(tint(accent, 0.45)))
        .active(|s| s.bg(glass(0.12)))
        .on_click(on_click)
        .child(
            h_flex()
                .justify_center()
                .size(px(46.0))
                .rounded(px(12.0))
                .bg(tint(accent, 0.14))
                .border_1()
                .border_color(tint(accent, 0.4))
                .child(Icon::new(icon).text_color(tint(accent, 0.95)).large()),
        )
        .child(
            v_flex()
                .min_w_0()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(15.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb_h(TEXT))
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(rgb_h(TEXT_FAINT))
                        .min_w_0()
                        .whitespace_normal()
                        .child(subtitle.to_string()),
                ),
        )
}

/// Помощник: мягкий текст-подсказка.
pub fn hint(text: &str) -> Div {
    div()
        .text_size(px(11.5))
        .text_color(rgb_h(TEXT_FAINT))
        .child(text.to_string())
}
// Раунд 49 (аудит UI): удалены мёртвые виджеты `accent_of` и `field_bg` —
// ни один вызов в воркспейсе не ссылался на них. Допущение: они были
// публичными, но крейт используется только внутри воркспейса; внешних
// потребителей у auraarc-ui нет.
