//! Страницы AuraArc и общий каркас окна.

mod browse;
mod create;
mod home;
mod overlay;
mod settings;
mod sfx;

use gpui::{
    div, prelude::FluentBuilder as _, px, AnyElement, ClickEvent, Context, Div, DragMoveEvent,
    ExternalPaths, Focusable as _, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, Stateful, StatefulInteractiveElement, Styled,
};
use gpui_component::{h_flex, v_flex, Icon, IconName, Sizable, TitleBar};

use crate::state::{AppRef, AuraApp, Page};
use auraarc_ui::i18n::{tr, trf};
use auraarc_ui::theme::{
    glass, rgb_h, tint, ACCENT, ACCENT_WASH, BG, GOOD, LINE, MUTED, PANEL, RAISED, SIDE, SUB, TEXT,
};
use auraarc_ui::widgets::{background_layer, toolbar_button};

impl Render for AuraApp {
    fn render(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content: AnyElement = match self.page {
            Page::Home => self.render_home(cx),
            Page::Browse => self.render_browse(cx),
            Page::Create => self.render_create(cx),
            Page::Sfx => self.render_sfx(window, cx),
            Page::Settings => self.render_settings(cx),
            Page::Keys => self.render_keys(window, cx),
        };

        // Первичный фокус при открытии оверлея пароля и при входе на
        // «Обзор»: сеттеры состояния окна не имеют, поэтому фокус ставится
        // один раз здесь, где Window доступен (аудит UI: фокус-протокол).
        if self.pw_focus_pending {
            self.pw_focus_pending = false;
            let handle = self.pw_entry.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        if self.browse_focus_pending && self.page == Page::Browse {
            self.browse_focus_pending = false;
            window.focus(&self.browse_focus, cx);
        }

        v_flex()
            .id("aura-root")
            .relative()
            .size_full()
            .bg(rgb_h(BG))
            .text_color(rgb_h(TEXT))
            .overflow_hidden()
            .child(background_layer())
            .child(self.render_titlebar())
            .child(
                h_flex()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .overflow_hidden()
                    .child(self.render_sidebar(cx))
                    .child(
                        v_flex()
                            .id("main-content")
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .items_stretch()
                            .when(self.page == Page::Browse, |column| {
                                column.child(self.render_toolbar(cx))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .w_full()
                                    .min_w_0()
                                    .min_h_0()
                                    .relative()
                                    .child(content),
                            ),
                    ),
            )
            .child(self.render_status_bar(cx))
            .when(self.pw.is_some(), |d| {
                d.child(self.render_password_overlay(cx))
            })
            .when(self.ow.is_some(), |d| d.child(self.render_ow_overlay(cx)))
            .when(self.delete_confirm.is_some(), |d| {
                d.child(self.render_delete_confirm_overlay(cx))
            })
            .when(self.preview_confirm.is_some(), |d| {
                d.child(self.render_preview_confirm_overlay(cx))
            })
            .when(self.entry_props.is_some(), |d| {
                d.child(self.render_props_overlay(cx))
            })
            .when(self.rename_entry.is_some(), |d| {
                d.child(self.render_rename_overlay(cx))
            })
            .when(self.op_details_open.is_some(), |d| {
                d.child(self.render_op_overlay(cx))
            })
            .when(self.dropping, |d| d.child(overlay::drop_overlay()))
            // Esc закрывает открытый модальный оверлей (пароль/конфликт файлов).
            .on_action(
                cx.listener(|this, _: &crate::state::OverlayCancel, _win, cx| {
                    if this.pw.is_some() {
                        this.password_cancel(cx);
                    } else if this.delete_confirm.is_some() {
                        this.delete_confirm_no(cx);
                    } else if this.preview_confirm.is_some() {
                        this.preview_confirm_no(cx);
                    } else if this.entry_props.is_some() {
                        this.entry_props = None;
                        cx.notify();
                    } else if this.rename_entry.is_some() {
                        this.rename_cancel(cx);
                    } else if this.ow.is_some() {
                        this.ow_cancel(cx);
                    }
                }),
            )
            // Tab внутри оверлея с полем ввода не уходит в фон: фокус
            // возвращается в единственный контрол оверлея.
            .on_action(
                cx.listener(|this, _: &crate::state::OverlayFocusNext, win, cx| {
                    this.focus_overlay_input(win, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::state::OverlayFocusPrev, win, cx| {
                    this.focus_overlay_input(win, cx);
                }),
            )
            // Отслеживание начала перетаскивания записи в Проводник.
            .on_mouse_move(move |e: &gpui::MouseMoveEvent, _window, cx| {
                if e.pressed_button != Some(gpui::MouseButton::Left) {
                    return;
                }
                if let Some(appref) = cx.try_global::<AppRef>() {
                    if let Some(entity) = appref.0.upgrade() {
                        // Обычное перемещение окна не связано с drag-out:
                        // не создаём Entity::update на каждом движении мыши.
                        if entity.read(cx).drag_pending.is_none() {
                            return;
                        }
                        entity.update(cx, |this, cx| {
                            let Some(dp) = this.drag_pending.take() else {
                                return;
                            };
                            let dx = (e.position.x.as_f32() - dp.start_x).abs();
                            let dy = (e.position.y.as_f32() - dp.start_y).abs();
                            if dx < 8.0 && dy < 8.0 {
                                this.drag_pending = Some(dp);
                                return;
                            }
                            // DoDragDrop выполняется вне диспетчера GPUI через
                            // окно-посредник, чтобы не re-enter-ить Root.
                            // Секрет резолвится один раз при СТАРТЕ drag:
                            // обычный клик по KEM-строке больше не уводит
                            // на страницу ключей и не делает файловых проб.
                            let (password, kem_sk) = if dp.need_kem {
                                match this.kem_secret_for(&dp.archive) {
                                    Some(sk) => {
                                        this.remember_kem_key_for(&dp.archive);
                                        (None, Some(sk))
                                    }
                                    None => {
                                        this.drag_kem_missing = true;
                                        cx.notify();
                                        return;
                                    }
                                }
                            } else if this.arc_path.as_deref() == Some(dp.archive.as_path())
                                && this.arc_password_required
                            {
                                (this.last_password.clone(), None)
                            } else {
                                (None, None)
                            };
                            this.drag_just_done = true;
                            cx.notify();
                            crate::dragout::run_drag_out(
                                dp.paths, dp.indices, dp.archive, password, kem_sk,
                            );
                        });
                        if entity.read(cx).drag_kem_missing {
                            entity.update(cx, |this, _cx| this.drag_kem_missing = false);
                            if let Some(win) = cx.active_window() {
                                let _ = win.update(cx, |_, window, cx| {
                                    use gpui_component::WindowExt as _;
                                    window.push_notification(
                                        gpui_component::notification::Notification::error(tr(
                                            "nav_drag_kem_hint",
                                        )),
                                        cx,
                                    );
                                });
                            }
                        }
                    }
                }
            })
            // Приём перетаскиваемых из Проводника файлов.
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
    /// Titlebar показывает только бренд и открытый архив, но не название экрана.
    fn render_titlebar(&self) -> impl IntoElement {
        let mut title = h_flex()
            .w_full()
            .h(px(45.0))
            .px(px(12.0))
            .gap(px(10.0))
            .items_center()
            .child(logo_mark())
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb_h(TEXT))
                    .child("AuraArc"),
            );

        if !self.arc_title.is_empty() {
            title = title
                .child(div().h(px(18.0)).w(px(1.0)).bg(rgb_h(LINE)))
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(12.0))
                        .text_color(rgb_h(SUB))
                        .truncate()
                        .child(self.arc_title.clone()),
                );
        }

        div()
            .id("app-titlebar")
            .w_full()
            .h(px(45.0))
            .min_h(px(45.0))
            .bg(rgb_h(SIDE))
            .border_b_1()
            .border_color(rgb_h(LINE))
            .child(TitleBar::new().child(title))
    }

    /// Sidebar — единственная глобальная навигация приложения.
    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut sidebar = v_flex()
            .id("global-sidebar")
            .w(px(202.0))
            .min_w(px(202.0))
            .max_w(px(202.0))
            .h_full()
            .px(px(10.0))
            .py(px(14.0))
            .gap(px(5.0))
            .bg(rgb_h(SIDE))
            .border_r_1()
            .border_color(rgb_h(LINE))
            .child(sidebar_section(tr("nav_section_work")))
            .child(sidebar_item(
                "sidebar-home",
                tr("nav_home"),
                IconName::LayoutDashboard,
                self.page == Page::Home,
                None,
                cx.listener(|this, _, _, cx| this.set_page(Page::Home, cx)),
            ))
            .child(sidebar_item(
                "sidebar-browse",
                tr("nav_browse"),
                IconName::FolderOpen,
                self.page == Page::Browse,
                Some(self.entries.len().to_string()),
                cx.listener(|this, _, _, cx| this.set_page(Page::Browse, cx)),
            ))
            .child(sidebar_item(
                "sidebar-create",
                tr("nav_create"),
                IconName::Plus,
                self.page == Page::Create,
                (!self.sources.is_empty()).then(|| self.sources.len().to_string()),
                cx.listener(|this, _, _, cx| this.set_page(Page::Create, cx)),
            ))
            .child(sidebar_item(
                "sidebar-sfx",
                tr("nav_sfx"),
                IconName::Star,
                self.page == Page::Sfx,
                None,
                cx.listener(|this, _, _, cx| this.set_page(Page::Sfx, cx)),
            ))
            .child(div().mt(px(5.0)).h(px(1.0)).w_full().bg(rgb_h(LINE)))
            .child(sidebar_section(tr("nav_section_app")))
            // Раунд 58 (53): «Менеджер ключей» — отдельная видимая страница
            // (раньше контейнер был в глубине Настроек и пользователь его
            // не находил)
            .child(sidebar_item(
                "sidebar-keys",
                tr("nav_key_manager"),
                gpui_kit_assets::IconName::Key,
                self.page == Page::Keys,
                (!self.settings.kem_keys.is_empty())
                    .then(|| self.settings.kem_keys.len().to_string()),
                cx.listener(|this, _, _, cx| this.set_page(Page::Keys, cx)),
            ))
            .child(sidebar_item(
                "sidebar-settings",
                tr("nav_settings"),
                gpui_kit_assets::IconName::Settings,
                self.page == Page::Settings,
                None,
                cx.listener(|this, _, _, cx| this.set_page(Page::Settings, cx)),
            ));

        sidebar = sidebar.child(div().flex_1());
        sidebar.child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(6.0))
                .px(px(7.0))
                .py(px(8.0))
                .border_t_1()
                .border_color(rgb_h(LINE))
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb_h(ACCENT))
                        .child("ByteBudda"),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(rgb_h(MUTED))
                        .child("· AuraArc ·"),
                ),
        )
    }

    /// Browse toolbar: никакой глобальной навигации и действий соседних экранов.
    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let has_archive = self.arc_path.is_some();
        h_flex()
            .id("browse-toolbar")
            .w_full()
            .h(px(42.0))
            .min_h(px(42.0))
            .px(px(10.0))
            .gap(px(7.0))
            .items_center()
            .bg(rgb_h(SIDE))
            .border_b_1()
            .border_color(rgb_h(LINE))
            .child(self.browse_toolbar_button(
                "browse-open",
                IconName::FolderOpen,
                tr("nav_open_other"),
                true,
                false,
                cx,
            ))
            .child(self.browse_toolbar_button(
                "browse-extract-all",
                IconName::ExternalLink,
                tr("nav_extract_all"),
                has_archive,
                true,
                cx,
            ))
            .child(self.browse_toolbar_button(
                "browse-test",
                IconName::Check,
                tr("nav_test"),
                has_archive,
                false,
                cx,
            ))
            .child(self.browse_toolbar_button(
                "browse-add",
                IconName::Plus,
                tr("nav_add"),
                has_archive,
                false,
                cx,
            ))
            .child(self.browse_toolbar_button(
                "browse-gc",
                gpui_kit_assets::IconName::Recycle,
                tr("nav_gc"),
                has_archive,
                false,
                cx,
            ))
            .child(self.browse_toolbar_button(
                "browse-refresh",
                IconName::RefreshCw,
                tr("nav_refresh"),
                has_archive,
                false,
                cx,
            ))
    }

    fn browse_toolbar_button(
        &self,
        id: &'static str,
        icon: impl Into<Icon>,
        label: &'static str,
        enabled: bool,
        primary: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        toolbar_button(
            id,
            icon,
            label,
            enabled,
            primary,
            cx.listener(move |this, _, window, cx| match id {
                "browse-open" => this.open_archive_flow(window, cx),
                "browse-extract-all" => this.extract_flow(None, window, cx),
                "browse-test" => this.test_flow(window, cx),
                "browse-add" => this.add_to_archive_flow(window, cx),
                // Раунд 58 (41): GC tombstones — физическая перепаковка
                "browse-gc" => this.gc_flow(window, cx),
                // Перечитать список открытого архива (внешние изменения).
                "browse-refresh" => this.reload_after_edit(window, cx),
                _ => {}
            }),
        )
    }

    /// Контекст текущего экрана; справа — активная операция и версия.
    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let context = match self.page {
            Page::Home => tr("nav_status_ready").to_string(),
            Page::Browse => {
                if self.arc_path.is_none() {
                    tr("browse_not_open").to_string()
                } else if self.browse.selected.is_empty() {
                    trf(
                        "nav_objects_count",
                        &[&(self.visible_indices().len()).to_string()],
                    )
                } else {
                    trf(
                        "nav_selected_status",
                        &[
                            &(self.browse.selected.len()).to_string(),
                            &(auraarc_ui::fmt::fmt_size(self.selected_size())).to_string(),
                        ],
                    )
                }
            }
            Page::Create => trf(
                "nav_sources_status",
                &[
                    &(self.sources.len()).to_string(),
                    &(self.fmt.ext()).to_string(),
                ],
            ),
            Page::Sfx => trf(
                "nav_sfx_status",
                &[
                    &(self.sources.len()).to_string(),
                    &(if self.plain_sfx {
                        tr("nav_plain_sfx_suffix")
                    } else {
                        tr("nav_installer_suffix")
                    })
                    .to_string(),
                ],
            ),
            Page::Settings => tr("nav_settings").to_string(),
            Page::Keys => trf(
                "nav_keys_status",
                &[
                    &(self.settings.kem_keys.len()).to_string(),
                    &(self.settings.kem_archive_keys.len()).to_string(),
                ],
            ),
        };

        let mut bar = h_flex()
            .id("statusbar")
            .w_full()
            .h(px(27.0))
            .min_h(px(27.0))
            .px(px(10.0))
            .gap(px(8.0))
            .items_center()
            .bg(rgb_h(SIDE))
            .border_t_1()
            .border_color(rgb_h(LINE))
            .child(div().size(px(7.0)).rounded_full().bg(rgb_h(GOOD)))
            .child(
                div()
                    .min_w_0()
                    .text_size(px(10.5))
                    .text_color(rgb_h(SUB))
                    .truncate()
                    .child(context),
            )
            .child(div().flex_1());

        let total_operations = self.operations.len();
        for op in self.operations.values().take(3) {
            let id = op.id;
            let status = op.status();
            // В тишине ядра — «работает…» и бегущий сегмент вместо
            // застывшего процента, который выдавал бы заморозку.
            let overall_mode = if status.quiet {
                crate::op_status::BarMode::Indeterminate
            } else {
                status.overall
            };
            let progress_text = match overall_mode {
                crate::op_status::BarMode::Fill(percent) => {
                    format!("{} · {}%", status.headline, percent.round() as u32)
                }
                crate::op_status::BarMode::Indeterminate if status.quiet => {
                    trf("nav_working_status", &[&(status.headline).to_string()])
                }
                crate::op_status::BarMode::Indeterminate => status.headline.clone(),
            };
            // Шкала: точная доля или бегущий сегмент — активность видна и
            // когда у ядра нет процентов (запись архива, сброс на диск).
            let track = div()
                .relative()
                .w(px(58.0))
                .h(px(4.0))
                .rounded_full()
                .bg(rgb_h(LINE));
            let track = match overall_mode {
                crate::op_status::BarMode::Fill(percent) => track.child(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .top(px(0.0))
                        .h_full()
                        .w(px(percent.clamp(0.0, 100.0) * 0.58))
                        .rounded_full()
                        .bg(rgb_h(ACCENT)),
                ),
                crate::op_status::BarMode::Indeterminate => {
                    let phase = op.started.elapsed().as_secs_f32();
                    let (start, end) = crate::op_status::pulse_span(phase, 1.6);
                    let width = (((end - start) / 100.0) * 58.0).clamp(8.0, 58.0);
                    let left = ((start / 100.0) * (58.0 - width)).clamp(0.0, 58.0 - width);
                    track.child(
                        div()
                            .absolute()
                            .left(px(left))
                            .top(px(0.0))
                            .h_full()
                            .w(px(width))
                            .rounded_full()
                            .bg(rgb_h(ACCENT)),
                    )
                }
            };
            bar = bar.child(
                h_flex()
                    .id(("status-operation-progress", id))
                    .h(px(21.0))
                    .px(px(7.0))
                    .gap(px(7.0))
                    .items_center()
                    .rounded(px(5.0))
                    .bg(rgb_h(PANEL))
                    .border_1()
                    .border_color(rgb_h(LINE))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb_h(RAISED)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.op_details_open = Some(id);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .max_w(px(150.0))
                            .text_size(px(10.0))
                            .text_color(rgb_h(SUB))
                            .truncate()
                            .child(progress_text),
                    )
                    .child(track),
            );
        }
        if total_operations > 3 {
            bar = bar.child(
                div()
                    .text_size(px(10.0))
                    .text_color(rgb_h(MUTED))
                    .child(format!("+{}", total_operations - 3)),
            );
        }

        bar.child(
            div()
                .text_size(px(10.0))
                .text_color(rgb_h(MUTED))
                .child(format!("v{}", crate::state::APP_VERSION)),
        )
    }
}

fn sidebar_section(label: &'static str) -> Div {
    div()
        .px(px(8.0))
        .py(px(4.0))
        .text_size(px(10.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb_h(MUTED))
        .child(label)
}

fn sidebar_item(
    id: &'static str,
    label: &'static str,
    icon: impl Into<Icon>,
    selected: bool,
    pill: Option<String>,
    on_click: impl Fn(&ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let mut item = h_flex()
        .id(id)
        .w_full()
        .h(px(34.0))
        .px(px(8.0))
        .gap(px(9.0))
        .items_center()
        .rounded(px(7.0))
        .border_1()
        .border_color(glass(0.0))
        .cursor_pointer()
        .on_click(on_click)
        .child(
            Icon::new(icon)
                .with_size(gpui_component::Size::Small)
                .text_color(if selected {
                    rgb_h(ACCENT)
                } else {
                    rgb_h(MUTED)
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.0))
                .font_weight(if selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if selected { rgb_h(TEXT) } else { rgb_h(SUB) })
                .truncate()
                .child(label),
        );

    if let Some(count) = pill {
        item = item.child(
            div()
                .min_w(px(22.0))
                .h(px(19.0))
                .px(px(5.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(if selected {
                    tint(ACCENT, 0.16)
                } else {
                    rgb_h(PANEL)
                })
                .text_size(px(10.0))
                .text_color(if selected {
                    rgb_h(ACCENT)
                } else {
                    rgb_h(MUTED)
                })
                .child(count),
        );
    }

    if selected {
        item.bg(rgb_h(ACCENT_WASH)).border_color(tint(ACCENT, 0.18))
    } else {
        item.hover(|style| style.bg(tint(TEXT, 0.045)))
            .active(|style| style.bg(tint(TEXT, 0.075)))
    }
}

/// Небуквенный орбитальный знак бренда, повторяющий значок AuraArc для EXE.
fn logo_mark() -> Div {
    div()
        .relative()
        .size(px(23.0))
        .rounded(px(6.0))
        .overflow_hidden()
        .bg(gpui::rgb(0x0B1120))
        // Два пересекающихся «спутника» и светлое ядро вместо монограммы.
        .child(
            div()
                .absolute()
                .left(px(7.0))
                .top(px(3.0))
                .size(px(12.0))
                .rounded_full()
                .bg(gpui::rgb(0x8758F5)),
        )
        .child(
            div()
                .absolute()
                .left(px(4.0))
                .top(px(9.0))
                .size(px(12.0))
                .rounded_full()
                .bg(gpui::rgb(0x27C5EF)),
        )
        .child(
            div()
                .absolute()
                .left(px(9.0))
                .top(px(9.0))
                .size(px(5.0))
                .rounded_full()
                .bg(gpui::rgb(0xB6E3FF)),
        )
}
