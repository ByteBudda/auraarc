//! Главная: drop-hero и список недавних архивов.

use gpui::{
    div, px, AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled,
};
use gpui_component::{
    button::{Button, ButtonVariants},
    h_flex,
    scroll::ScrollableElement,
    v_flex, Icon, IconName, Sizable,
};

use crate::state::{AuraApp, Page, RecentArchiveInfo};
use auraarc_ui::fmt::fmt_size;
use auraarc_ui::theme::{
    glass, rgb_h, tint, ACCENT, ACCENT_WASH, LINE, MUTED, PANEL, SUB, TEXT, WARN,
};
use auraarc_ui::widgets::{empty_state, glass_panel, section_title};

impl AuraApp {
    pub fn render_home(&self, cx: &mut Context<Self>) -> AnyElement {
        let recent = self.settings.recent.clone();

        let recent_list = if recent.is_empty() {
            v_flex().child(glass_panel().child(empty_state(
                IconName::FolderClosed,
                "Нет недавних архивов",
                "Откройте архив с диска или перетащите его в окно",
            )))
        } else {
            let rows = v_flex()
                .w_full()
                .overflow_hidden()
                .children(recent.iter().enumerate().map(|(index, path)| {
                    recent_row(
                        path,
                        index + 1 == recent.len(),
                        self.recent_archive_info.get(path).copied(),
                    )
                }));
            glass_panel().w_full().overflow_hidden().child(rows)
        };

        v_flex()
            .id("page-home")
            .size_full()
            .items_center()
            .overflow_y_scrollbar()
            .p(px(20.0))
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(900.0))
                    .gap(px(16.0))
                    .child(
                        v_flex()
                            .id("home-drop-hero")
                            .relative()
                            .w_full()
                            .items_center()
                            .gap(px(12.0))
                            .px(px(20.0))
                            .py(px(26.0))
                            .rounded(px(11.0))
                            .bg(rgb_h(PANEL))
                            .border_1()
                            .border_dashed()
                            .border_color(tint(ACCENT, 0.38))
                            .child(
                                h_flex()
                                    .justify_center()
                                    .items_center()
                                    .size(px(44.0))
                                    .rounded(px(12.0))
                                    .bg(rgb_h(ACCENT_WASH))
                                    .border_1()
                                    .border_color(tint(ACCENT, 0.24))
                                    .child(
                                        Icon::new(IconName::FolderOpen)
                                            .with_size(gpui_component::Size::Large)
                                            .text_color(rgb_h(ACCENT)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(19.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb_h(TEXT))
                                    .child("Перетащите архив или файлы сюда"),
                            )
                            .child(
                                div()
                                    .max_w(px(640.0))
                                    .text_size(px(12.0))
                                    .text_color(rgb_h(SUB))
                                    .text_align(gpui::TextAlign::Center)
                                    .child("Архив откроется в обзоре, а обычные файлы и папки станут источниками нового архива."),
                            )
                            .child(
                                h_flex()
                                    .flex_wrap()
                                    .justify_center()
                                    .gap(px(10.0))
                                    .mt(px(4.0))
                                    .child(
                                        Button::new("home-open-archive")
                                            .label("Открыть архив с диска…")
                                            .icon(IconName::FolderOpen)
                                            .small()
                                            .primary()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.open_archive_flow(window, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new("home-choose-files")
                                            .label("Выбрать файлы для упаковки…")
                                            .icon(IconName::Plus)
                                            .small()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.set_page(Page::Create, cx);
                                                this.add_files_flow(window, cx);
                                            })),
                                    ),
                            )
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap(px(8.0))
                            .child(section_title("Недавние архивы"))
                            .child(recent_list),
                    ),
            )
            .into_any_element()
    }
}

fn recent_row(
    path: &str,
    is_last: bool,
    archive_info: Option<RecentArchiveInfo>,
) -> impl IntoElement {
    let name = std::path::Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string());
    let (size, needs_unlock) = match archive_info {
        Some(info) => (
            info.size.map(fmt_size).unwrap_or_else(|| "—".to_string()),
            info.needs_unlock,
        ),
        None => ("—".to_string(), false),
    };
    let open_path = path.to_string();
    let action_path = open_path.clone();
    let action_label = match archive_info {
        None => "Открыть",
        Some(info) if info.needs_unlock => "Разблокировать",
        Some(_) => "Извлечь",
    };
    let archive_badge = if needs_unlock {
        Icon::new(gpui_kit_assets::IconName::Lock)
            .with_size(gpui_component::Size::Small)
            .text_color(rgb_h(WARN))
            .into_any_element()
    } else {
        Icon::new(gpui_kit_assets::IconName::FileArchive)
            .with_size(gpui_component::Size::Small)
            .text_color(rgb_h(ACCENT))
            .into_any_element()
    };

    let mut row = h_flex()
        // Идентичность по пути архива, не по позиции в MRU-списке.
        .id(gpui::ElementId::Name(format!("recent-{path}").into()))
        .items_center()
        .gap(px(12.0))
        .px(px(12.0))
        .py(px(10.0));
    if !is_last {
        row = row.border_b_1().border_color(rgb_h(LINE));
    }

    row.child(
        h_flex()
            .justify_center()
            .items_center()
            .size(px(32.0))
            .rounded(px(8.0))
            .bg(rgb_h(PANEL))
            .child(archive_badge),
    )
    .child(
        v_flex()
            .flex_1()
            .min_w_0()
            .gap(px(2.0))
            .child(
                div()
                    .id(SharedString::from(format!("recent-name-{path}")))
                    .cursor_pointer()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb_h(TEXT))
                    .hover(|style| style.text_color(rgb_h(ACCENT)))
                    .child(name)
                    .on_click(move |_, window, cx| open_recent(&open_path, window, cx)),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb_h(MUTED))
                    .truncate()
                    .child(path.to_string()),
            ),
    )
    .child(
        div()
            .w(px(90.0))
            .font_family(auraarc_ui::theme::MONO_FONT)
            .text_size(px(10.0))
            .text_align(gpui::TextAlign::Right)
            .text_color(rgb_h(SUB))
            .child(size),
    )
    .child(
        Button::new(SharedString::from(format!("recent-action-{path}")))
            .label(action_label)
            .small()
            .ghost()
            .on_click(move |_, window, cx| {
                recent_action(&action_path, window, cx);
            }),
    )
    .hover(|style| style.bg(glass(0.04)))
}

fn recent_action(path: &str, window: &mut gpui::Window, cx: &mut gpui::App) {
    let Some(appref) = cx.try_global::<crate::state::AppRef>() else {
        return;
    };
    let Some(entity) = appref.0.upgrade() else {
        return;
    };
    let path = std::path::PathBuf::from(path);
    entity.update(cx, |this, cx| {
        // Раунд 58 (61): жалоба «Разблокировать не работает — открывает
        // сразу архив, а извлечь никак: ключ не применён». Решение по
        // фактическому состоянию файла на момент клика, а не по кэшу
        // needs_unlock (он заполняется при старте и мог устареть:
        // свежесозданный зашифрованный архив показывал «Извлечь»).
        // Извлечение после открытия — через pending_extract: парольный
        // путь уходит в оверлей, обычный KEM/список читается в фоне;
        // синхронная проверка arc_path больше не работает.
        this.pending_extract = Some(path.clone());
        if auraarc_core::archives::password_required(&path) {
            this.unlock_recent(path, window, cx);
            return;
        }
        this.open_archive(path.clone(), window, cx);
    });
}

fn open_recent(path: &str, window: &mut gpui::Window, cx: &mut gpui::App) {
    if let Some(appref) = cx.try_global::<crate::state::AppRef>() {
        if let Some(entity) = appref.0.upgrade() {
            entity.update(cx, |this, cx| {
                this.open_archive(std::path::PathBuf::from(path), window, cx);
            });
        }
    }
}
