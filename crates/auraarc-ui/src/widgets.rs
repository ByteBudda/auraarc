//! Общие визуальные элементы AuraArc: фон-«свечение», стеклянные панели,
//! кнопки тулбара с иконкой над подписью (как в референсе), плитки файлов.

use gpui::{
    div, linear_color_stop, linear_gradient, px, AnyElement, ClickEvent, Div, SharedString,
    InteractiveElement, IntoElement, ParentElement, Stateful, StatefulInteractiveElement, Styled,
};
use gpui_component::{h_flex, v_flex, Icon, IconName, Sizable};

use crate::theme::{glass, rgb_h, tint, CYAN, TEXT, TEXT_DIM, TEXT_FAINT};

/// Фон окна: диагональный градиент «глубокое стекло» + тонкая линия сверху.
/// Раньше это был пустой div — «стеклу» было нечего просвечивать, и панели
/// сливались с фоном (контраст 1.12:1).
pub fn background_layer() -> Div {
    // в светлой теме тот же приём, но светлыми тонами
    let (top, bottom) = if crate::theme::is_dark() {
        (0x121D36, 0x070C16)
    } else {
        (0xF7FAFF, 0xE3EAF7)
    };
    div()
        .absolute()
        .inset_0()
        .bg(linear_gradient(
            160.0,
            linear_color_stop(rgb_h(top), 0.0),
            linear_color_stop(rgb_h(bottom), 1.0),
        ))
        .border_t_1()
        .border_color(glass(0.06))
}

/// Стеклянная панель (скруглённая, полупрозрачная, с тонкой рамкой).
pub fn glass_panel() -> Div {
    div()
        .rounded(px(10.0))
        .bg(glass(0.045))
        .border_1()
        .border_color(glass(0.09))
}

/// Кнопка тулбара: иконка сверху, подпись снизу (раскладка референса).
pub fn toolbar_button(
    id: &'static str,
    icon: impl Into<Icon>,
    label: &'static str,
    enabled: bool,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let base = h_flex()
        .id(id)
        .flex_col()
        .justify_center()
        .items_center()
        .h(px(46.0))
        .min_w(px(76.0))
        .px(px(8.0))
        .rounded(px(10.0))
        .gap(px(4.0))
        // рамка рисуется ВСЕГДА (у обычной — прозрачная): иначе при выборе
        // кнопка «вырастает» на 2px и весь тулбар дёргается
        .border_1()
        .border_color(glass(0.0));

    if !enabled {
        // раунд 8: неактивная кнопка не выглядит И не является кликабельной —
        // on_click НЕ навешивается (клик по «отключённой» кнопке вызывал действие)
        // двойного затемнения нет: opacity(0.4) поверх glass(0.55) давал
        // 2.04:1 — подпись не читалась; теперь только мягкий TEXT_FAINT
        base.hover(|s| s.bg(glass(0.0)))
            .child(
                Icon::new(icon)
                    .with_size(gpui_component::Size::Medium)
                    .text_color(rgb_h(TEXT_FAINT)),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb_h(TEXT_FAINT))
                    .child(label.to_string()),
            )
    } else if active {
        base.cursor_pointer()
            .on_click(on_click)
            .bg(glass(0.10))
            .border_color(tint(CYAN, 0.55))
            .child(
                Icon::new(icon)
                    .with_size(gpui_component::Size::Medium)
                    .text_color(rgb_h(CYAN)),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb_h(TEXT))
                    .child(label.to_string()),
            )
    } else {
        base.cursor_pointer()
            .on_click(on_click)
            .hover(|s| s.bg(glass(0.07)))
            .active(|s| s.bg(glass(0.11)))
            .child(
                Icon::new(icon)
                    .with_size(gpui_component::Size::Medium)
                    .text_color(rgb_h(TEXT_DIM)),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb_h(TEXT_DIM))
                    .child(label.to_string()),
            )
    }
}

/// Плита-иконка файла с цветом по расширению (как в референсе).
pub fn file_badge(path: &str, is_dir: bool) -> AnyElement {
    let color = crate::fmt::badge_color(path, is_dir);
    let size = px(26.0);
    if is_dir {
        return h_flex()
            .justify_center()
            .size(size)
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
        .size(size)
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
                .text_size(px(20.0))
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
    // UI-02: цвет текста активной вкладки зависит от темы
    // (тёмный текст на циане читается только в тёмной теме)
    if selected {
        let active_text = if crate::theme::is_dark() {
            gpui::rgb(0x062A44)
        } else {
            gpui::rgb(0x0B3A5C)
        };
        // hover выбранной вкладки — чуть светлее (primary_hover), а не
        // полупрозрачный циан: tint(CYAN, 0.9) поверх циана делал её бледнее
        let hover = if crate::theme::is_dark() { 0x5CD2FA } else { 0x2FB4E8 };
        base.bg(rgb_h(CYAN))
            .text_color(<gpui::Hsla as From<gpui::Rgba>>::from(active_text))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .hover(move |s| s.bg(rgb_h(hover)))
    } else {
        base.bg(glass(0.06))
            .text_color(rgb_h(TEXT_DIM))
            .hover(|s| s.bg(glass(0.10)))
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
        .hover(|s| {
            s.bg(glass(0.09))
                .border_color(tint(accent, 0.45))
        })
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
