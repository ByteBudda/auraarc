//! Главная страница: карточки действий + недавние архивы.

use gpui::{
    div, prelude::FluentBuilder as _, px, AnyElement, Context, FontWeight,
    InteractiveElement, IntoElement, ParentElement, Styled, StatefulInteractiveElement,
};
use gpui_component::{h_flex, v_flex, Icon, IconName, Sizable};

use crate::state::{AuraApp, Page};
use auraarc_ui::theme::{glass, rgb_h, tint, CYAN, GREEN, PINK, TEXT, TEXT_DIM, TEXT_FAINT, VIOLET};
use auraarc_ui::widgets::{action_card, empty_state, glass_panel};

impl AuraApp {
    pub fn render_home(&self, cx: &mut Context<Self>) -> AnyElement {
        let recent: Vec<String> = self.settings.recent.clone();

        v_flex()
            .id("page-home")
            .size_full()
            .items_center()
            .overflow_y_scroll()
            .p(px(20.0))
            .gap(px(16.0))
            .child(
                v_flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .size(px(72.0))
                            .child(
                                div()
                                    .absolute()
                                    .left(px(6.0))
                                    .top(px(14.0))
                                    .size(px(46.0))
                                    .rounded_full()
                                    .bg(tint(CYAN, 0.9)),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .left(px(22.0))
                                    .top(px(6.0))
                                    .size(px(40.0))
                                    .rounded_full()
                                    .bg(tint(VIOLET, 0.8)),
                            )
                            .relative(),
                    )
                    .child(
                        div()
                            .text_size(px(26.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb_h(TEXT))
                            .child("AuraArc"),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(rgb_h(TEXT_FAINT))
                            .child("Архиватор: 7z, zip, tar и ещё 9 форматов — быстро, красиво, без лишних окон"),
                    ),
            )
            .child(
                // сетка 2×2 — длинные подписи не помещаются в один ряд
                v_flex()
                    .w_full()
                    .max_w(px(760.0))
                    .gap(px(12.0))
                    .child(
                        h_flex()
                            .w_full()
                            .gap(px(12.0))
                            .child(action_card(
                                "card-open",
                                IconName::FolderOpen,
                                "Открыть архив",
                                "Обзор и извлечение: 7z, zip, tar, rar, cab…",
                                CYAN,
                                cx.listener(|this, _, window, cx| this.open_archive_flow(window, cx)),
                            ))
                            .child(action_card(
                                "card-create",
                                IconName::Plus,
                                "Создать архив",
                                "Файлы, папки, уровень сжатия",
                                VIOLET,
                                cx.listener(|this, _, _, cx| this.set_page(Page::Create, cx)),
                            )),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .gap(px(12.0))
                            .child(action_card(
                                "card-sfx",
                                gpui_kit_assets::IconName::Package,
                                "SFX-установщик",
                                "Свой установщик с ярлыками",
                                PINK,
                                cx.listener(|this, _, _, cx| this.set_page(Page::Sfx, cx)),
                            ))
                            .child(action_card(
                                "card-settings",
                                gpui_kit_assets::IconName::Settings,
                                "Настройки",
                                "Тема, форматы, ассоциации, меню Проводника",
                                GREEN,
                                cx.listener(|this, _, _, cx| this.set_page(Page::Settings, cx)),
                            )),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(760.0))
                    .gap(px(8.0))
                    .when(!recent.is_empty(), |d| {
                        d.child(
                            div()
                                .px(px(4.0))
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb_h(TEXT_FAINT))
                                .child("Недавние"),
                        )
                        .child(
                            glass_panel()
                                .overflow_hidden()
                                .child(v_flex().py(px(4.0)).children(recent.iter().enumerate().map(
                                    |(i, path)| recent_row(i, path),
                                ))),
                        )
                    })
                    .when(recent.is_empty(), |d| {
                        d.child(
                            glass_panel().child(
                                empty_state(
                                    IconName::FolderClosed,
                                    "Нет недавних архивов",
                                    "Откройте архив кнопкой выше или перетащите его в окно",
                                ),
                            ),
                        )
                    }),
            )
            .into_any_element()
    }
}

fn recent_row(i: usize, path: &str) -> impl IntoElement {
    let name = std::path::Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string());
    let owned = path.to_string();
    let open_path = owned.clone();
    h_flex()
        .id(i)
        .items_center()
        .gap(px(10.0))
        .px(px(12.0))
        .py(px(8.0))
        .mx(px(6.0))
        .rounded(px(8.0))
        .cursor_pointer()
        .hover(|s| s.bg(glass(0.07)))
        .on_click(move |_, window, cx| {
            open_recent(&open_path, window, cx);
        })
        .child(
            Icon::new(IconName::File)
                .text_color(rgb_h(TEXT_DIM))
                .with_size(gpui_component::Size::Small),
        )
        .child(
            div()
                .text_size(px(13.0))
                .text_color(rgb_h(TEXT))
                .font_weight(FontWeight::MEDIUM)
                .child(name),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(rgb_h(TEXT_FAINT))
                .truncate()
                .flex_1()
                .child(owned.clone()),
        )
}

/// Открыть недавний архив из глобального состояния.
fn open_recent(path: &str, window: &mut gpui::Window, cx: &mut gpui::App) {
    if let Some(appref) = cx.try_global::<crate::state::AppRef>() {
        if let Some(entity) = appref.0.upgrade() {
            entity.update(cx, |this, cx| {
                this.open_archive(std::path::PathBuf::from(path), window, cx);
            });
        }
    }
}
