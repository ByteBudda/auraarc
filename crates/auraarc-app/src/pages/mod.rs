//! Страницы AuraArc и общий каркас окна (шапка, тулбар, статус-бар, оверлеи).

mod browse;
mod create;
mod home;
mod overlay;
mod settings;
mod sfx;

use gpui::{
    div, prelude::FluentBuilder as _, px, AnyElement, Context, Div, DragMoveEvent, ExternalPaths,
    FontWeight, InteractiveElement, IntoElement, ParentElement, Render, StatefulInteractiveElement,
    Styled,
};
use gpui_component::{
    h_flex, v_flex, button::Button, button::ButtonVariants, ActiveTheme, Icon, IconName, Sizable,
    TitleBar,
};

use crate::state::{AppRef, AuraApp, Page};
use auraarc_ui::theme::{glass, rgb_h, tint, CYAN, TEXT, TEXT_DIM, TEXT_FAINT, VIOLET};
use auraarc_ui::widgets::{background_layer, toolbar_button};

impl Render for AuraApp {
    fn render(&mut self, _window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = cx.theme().background;
        let fg = cx.theme().foreground;
        let content: AnyElement = match self.page {
            Page::Home => self.render_home(cx),
            Page::Browse => self.render_browse(cx),
            Page::Create => self.render_create(cx),
            Page::Sfx => self.render_sfx(cx),
            Page::Settings => self.render_settings(cx),
        };

        v_flex()
            .id("aura-root")
            .relative()
            .size_full()
            .bg(bg)
            .text_color(fg)
            .overflow_hidden()
            .child(background_layer())
            .child(self.render_titlebar(cx))
            .child(self.render_toolbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(content),
            )
            .child(self.render_status_bar(cx))
            .when(self.pw.is_some(), |d| d.child(self.render_password_overlay(cx)))
            .when(self.ow.is_some(), |d| d.child(self.render_ow_overlay(cx)))
            .when(self.op.is_some(), |d| d.child(self.render_op_overlay(cx)))
            .when(self.dropping, |d| d.child(overlay::drop_overlay()))
            // Esc закрывает открытый модальный оверлей (пароль/конфликт файлов)
            .on_action(cx.listener(|this, _: &crate::state::OverlayCancel, _win, cx| {
                if this.pw.is_some() {
                    this.password_cancel(cx);
                } else if this.ow.is_some() {
                    this.ow_cancel(cx);
                }
            }))
            // Отслеживание начала перетаскивания записи в Проводник:
            // смещение >8px при зажатой левой кнопке запускает drag (блокирующий,
            // как принято в Windows-приложениях)
            .on_mouse_move(move |e: &gpui::MouseMoveEvent, _window, cx| {
                if e.pressed_button != Some(gpui::MouseButton::Left) {
                    return;
                }
                if let Some(appref) = cx.try_global::<AppRef>() {
                    if let Some(entity) = appref.0.upgrade() {
                        entity.update(cx, |this, cx| {
                            let Some(dp) = this.drag_pending.take() else { return };
                            let dx = (e.position.x.as_f32() - dp.start_x).abs();
                            let dy = (e.position.y.as_f32() - dp.start_y).abs();
                            if dx < 8.0 && dy < 8.0 {
                                // ещё не сдвинулись — вернём ожидание обратно
                                this.drag_pending = Some(dp);
                                return;
                            }
                            // перетаскивание подтверждено: извлекаем и отдаём OLE.
                            // run_drag_out теперь асинхронный (через окно-посредник):
                            // сам DoDragDrop идёт ВНЕ диспетчера gpui, иначе вложенная
                            // прокачка сообщений модальным циклом драга роняет
                            // приложение (RefCell/Root already borrowed). Флаг
                            // drag_just_done гасит сторожевой таск после драга.
                            this.drag_just_done = true;
                            cx.notify();
                            crate::dragout::run_drag_out(
                                dp.paths,
                                dp.indices,
                                dp.archive,
                                dp.password,
                            );
                        });
                    }
                }
            })
            // Приём перетаскиваемых из Проводника файлов
            .on_drag_move(|_e: &DragMoveEvent<ExternalPaths>, _w, cx| {
                set_dropping(cx, true);
            })
            .on_file_drop_exit(|_e, _w, cx| {
                set_dropping(cx, false);
            })
            .on_drop(move |paths: &ExternalPaths, window, cx| {
                if let Some(appref) = cx.try_global::<AppRef>() {
                    if let Some(entity) = appref.0.upgrade() {
                        let owned: Vec<std::path::PathBuf> = paths.paths().to_vec();
                        entity.update(cx, |this, cx| this.handle_dropped(&owned, window, cx));
                    }
                }
            })
    }
}

fn set_dropping(cx: &mut gpui::App, value: bool) {
    if let Some(appref) = cx.try_global::<AppRef>() {
        if let Some(entity) = appref.0.upgrade() {
            let changed = entity.read(cx).dropping != value;
            if changed {
                entity.update(cx, |this, cx| {
                    this.dropping = value;
                    cx.notify();
                });
            }
        }
    }
}

impl AuraApp {
    /// Шапка: логотип + название (кнопки окна рисует платформа TitleBar).
    fn render_titlebar(&self, _cx: &mut Context<Self>) -> impl IntoElement {
        // имя страницы в шапке не дублируем — оно уже есть в page_title;
        // здесь остаётся только имя открытого архива
        let page_name = match self.page {
            Page::Browse => self.arc_title.clone(),
            _ => String::new(),
        };
        TitleBar::new().child(
            h_flex()
                .px(px(10.0))
                .gap(px(8.0))
                .items_center()
                .child(logo_mark())
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb_h(TEXT))
                        .child("AuraArc"),
                )
                .when(!page_name.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb_h(TEXT_FAINT))
                            .child(format!("— {page_name}")),
                    )
                }),
        )
    }

    /// Тулбар под шапкой (набор кнопок зависит от страницы).
    fn render_toolbar(&self, cx: &mut Context<Self>) -> Div {
        let has_archive = self.arc_path.is_some();
        // 56 = py(5) + кнопка 46: активная кнопка больше не упирается в края
        let mut bar = h_flex()
            .h(px(56.0))
            .px(px(8.0))
            .py(px(5.0))
            .gap(px(4.0))
            .bg(glass(0.03))
            .border_b_1()
            .border_color(glass(0.08))
            .items_stretch();

        match self.page {
            Page::Home => {
                // тулбар Home сокращён (аудит: полностью дублировал четыре
                // карточки главной страницы) — остаются только «Настройки»
            }
            Page::Browse => {
                bar = bar
                    .child(self.tb("tb-open", IconName::FolderOpen, "Открыть", true, cx))
                    .child(self.tb("tb-extract", IconName::ExternalLink, "Извлечь", has_archive, cx))
                    .child(self.tb("tb-test", IconName::Check, "Тест", has_archive, cx))
                    .child(self.tb("tb-add", IconName::Plus, "Добавить", has_archive, cx))
            }
            Page::Create | Page::Sfx => {
                bar = bar
                    .child(self.home_btn(cx))
                    .child(self.tb("tb-add", IconName::Plus, "Добавить", true, cx))
                    .child(self.tb("tb-clear", IconName::Delete, "Очистить", !self.sources.is_empty(), cx))
            }
            Page::Settings => {
                bar = bar.child(
                    Button::new("btn-back")
                        .ghost()
                        .icon(IconName::ArrowLeft)
                        .label("Назад")
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| {
                            let target = if this.arc_path.is_some() { Page::Browse } else { Page::Home };
                            this.set_page(target, cx)
                        })),
                )
            }
        }

        // Настройки доступны с любой страницы
        bar = bar.child(div().flex_1()).child(
            self.tb("tb-settings", gpui_kit_assets::IconName::Settings, "Настройки", true, cx),
        );
        bar
    }

    /// Кнопка «← На главную» для Create/SFX (стиль — как кнопки навигации Обзора;
    /// прежняя «Назад» совпадала по названию с навигацией истории Обзора).
    fn home_btn(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("nav-home")
            .h(px(32.0))
            .min_w(px(32.0))
            .px(px(8.0))
            .rounded(px(7.0))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(13.0))
            .cursor_pointer()
            .text_color(rgb_h(TEXT))
            .hover(|s| s.text_color(rgb_h(CYAN)).bg(tint(TEXT, 0.08)))
            .child("← На главную")
            .on_click(cx.listener(|this, _, _, cx| this.set_page(Page::Home, cx)))
    }

    fn tb(
        &self,
        id: &'static str,
        icon: impl Into<Icon>,
        label: &'static str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let page = self.page;
        let active = match (id, page) {
            ("tb-sfx", Page::Sfx) => true,
            ("tb-create", Page::Create) => true,
            ("tb-settings", Page::Settings) => true,
            _ => false,
        };
        toolbar_button(id, icon, label, enabled, active, cx.listener(move |this, _, window, cx| {
            match id {
                "tb-open" => this.open_archive_flow(window, cx),
                "tb-create" => this.set_page(Page::Create, cx),
                "tb-sfx" => this.set_page(Page::Sfx, cx),
                "tb-extract" => {
                    // выделены записи — извлекаем только их
                    let sel: Vec<u32> = this.selected.iter().copied().collect();
                    if sel.is_empty() {
                        this.extract_flow(None, window, cx);
                    } else {
                        this.extract_flow(Some(sel), window, cx);
                    }
                }
                "tb-test" => this.test_flow(window, cx),
                // «Копировать» удалён (аудит): дубль «Извлечь» при выделении
                "tb-add" => {
                    // в обзоре архива «Добавить» работает с самим архивом
                    if this.page == Page::Browse && this.arc_path.is_some() {
                        this.add_to_archive_flow(window, cx);
                    } else {
                        this.add_files_flow(window, cx);
                    }
                }
                "tb-clear" => this.clear_sources(cx),
                "tb-settings" => this.set_page(Page::Settings, cx),
                _ => {}
            }
        }))
    }

    /// Статус-бар: сводка по текущей странице.
    fn render_status_bar(&self, _cx: &mut Context<Self>) -> impl IntoElement {
        let left: String;
        let right: String;
        match self.page {
            Page::Browse => {
                let vis = self.visible_indices().len();
                left = if self.selected.is_empty() {
                    format!("{} объектов", vis)
                } else {
                    format!(
                        "Выбрано: {} ({})",
                        self.selected.len(),
                        auraarc_ui::fmt::fmt_size(self.selected_size())
                    )
                };
                let method = if self.arc_method.is_empty() {
                    "—".to_string()
                } else {
                    self.arc_method.clone()
                };
                right = format!("{} • {:.0}%", method, self.total_ratio());
            }
            Page::Create => {
                left = format!("Источников: {}", self.sources.len());
                right = format!("{} • уровень {}", self.fmt.method_name(), self.level_value);
            }
            Page::Sfx => {
                left = format!("Источников: {}", self.sources.len());
                right = "сборка самораспаковывающегося установщика".into();
            }
            Page::Settings => {
                left = "Настройки сохраняются автоматически".into();
                right = format!("v{}", crate::state::APP_VERSION);
            }
            Page::Home => {
                left = "Перетащите архив или файлы в окно".into();
                right = format!("v{}", crate::state::APP_VERSION);
            }
        }
        h_flex()
            .h(px(30.0))
            .px(px(12.0))
            .justify_between()
            .items_center()
            .bg(glass(0.03))
            .border_t_1()
            .border_color(glass(0.08))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb_h(TEXT_DIM))
                    .child(left),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb_h(TEXT_FAINT))
                    .child(right),
            )
    }
}

/// Логотип: два перекрывающихся круга (циан + фиолет), как в референсе.
pub fn logo_mark() -> Div {
    div()
        .relative()
        .size(px(22.0))
        .child(
            div()
                .absolute()
                .left(px(1.0))
                .top(px(4.0))
                .size(px(14.0))
                .rounded_full()
                .bg(tint(CYAN, 0.95)),
        )
        .child(
            div()
                .absolute()
                .left(px(7.0))
                .top(px(2.0))
                .size(px(12.0))
                .rounded_full()
                .bg(tint(VIOLET, 0.85)),
        )
}
