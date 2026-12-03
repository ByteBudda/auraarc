//! Обзор архива: крошки + поиск, сайдбар категорий, таблица записей.

use gpui::{
    div, prelude::FluentBuilder as _, px, uniform_list, AnyElement, Context, Div, FontWeight,
    InteractiveElement, IntoElement, MouseButton, ParentElement, StatefulInteractiveElement,
    Styled,
};
use gpui_component::{
    button::{Button, ButtonVariants},
    h_flex,
    input::Input,
    menu::{ContextMenuExt, PopupMenuItem},
    v_flex, Icon, IconName, InteractiveElementExt as _, Sizable, StyledExt as _,
};

use crate::state::{AuraApp, Filter, SortKey};
use auraarc_core::archives::mtime_display;
use auraarc_ui::fmt::{fmt_date, fmt_size};
use auraarc_ui::theme::{
    glass, rgb_h, tint, ACCENT, CYAN, LINE, MUTED, PANEL, RAISED, SIDE, SUB, TEXT, TEXT_DIM,
    TEXT_FAINT,
};
use auraarc_ui::widgets::{empty_state, file_badge, glass_panel};

const ROW_H: f32 = 34.0;
const COL_SIZE: f32 = 85.0;
const COL_PACKED: f32 = 85.0;
const COL_DATE: f32 = 112.0;

impl AuraApp {
    pub fn render_browse(&self, cx: &mut Context<Self>) -> AnyElement {
        let has_archive = self.arc_path.is_some();
        v_flex()
            .size_full()
            .items_stretch()
            .p(px(12.0))
            .gap(px(11.0))
            // --- уровень вверх + breadcrumbs + поиск ---
            .child(
                h_flex()
                    .gap(px(8.0))
                    .items_center()
                    .child(self.render_nav_buttons(cx))
                    .child(
                        glass_panel()
                            .flex_1()
                            .min_w_0()
                            .h(px(29.0))
                            .px(px(10.0))
                            .items_center()
                            .overflow_hidden()
                            .child(self.render_crumbs(cx)),
                    )
                    .child(Input::new(&self.search).cleanable(true).w(px(215.0))),
            )
            // --- сайдбар + таблица ---
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    // h_flex() задаёт items_center — без stretch панель таблицы
                    // сжималась по содержимому, uniform_list получал нулевую
                    // высоту и строки архива не рисовались вовсе.
                    // Сайдбар при этом должен быть по содержимому (items_start),
                    // а таблица — на всю высоту (h_full у панели)
                    .items_start()
                    .gap(px(10.0))
                    .child(self.render_filter_sidebar(cx))
                    .child(self.render_table(cx)),
            )
            .when(!has_archive, |d| {
                d.child(overlay_note(
                    "Архив не открыт — воспользуйтесь кнопкой «Открыть»",
                ))
            })
            // клавиатура: Enter — открыть/войти, Backspace — назад,
            // Ctrl+A — выделить всё; плюс пункты контекстного меню
            .on_action(
                cx.listener(|this, _: &crate::state::BrowseEnter, _win, cx| {
                    this.browse_enter(cx);
                }),
            )
            .on_action(cx.listener(|this, _: &crate::state::BrowseBack, _win, cx| {
                this.nav_back(cx);
            }))
            .on_action(
                cx.listener(|this, _: &crate::state::BrowseUpLevel, _win, cx| {
                    this.nav_up(cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::state::BrowseSelectAll, _win, cx| {
                    this.select_all_visible();
                    cx.notify();
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::state::BrowsePreview, _win, cx| {
                    let indices: Vec<u32> = this.selected.iter().copied().collect();
                    if !indices.is_empty() {
                        this.preview_entries(indices, cx);
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::state::BrowseExtractSel, window, cx| {
                    let indices: Vec<u32> = this.selected.iter().copied().collect();
                    if !indices.is_empty() {
                        this.extract_flow(Some(indices), window, cx);
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::state::BrowseDelete, window, cx| {
                    this.delete_selected_flow(window, cx);
                }),
            )
            .into_any_element()
    }

    /// Контекстная навигация по архиву: только «Вверх», disabled в корне.
    fn render_nav_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let can_up = !self.cur_folder.is_empty();
        let base = h_flex()
            .id("nav-up")
            .size(px(29.0))
            .items_center()
            .justify_center()
            .rounded(px(7.0))
            .border_1()
            .border_color(rgb_h(LINE))
            .bg(rgb_h(PANEL))
            .text_size(px(14.0))
            .text_color(if can_up { rgb_h(SUB) } else { rgb_h(MUTED) })
            .child("↑");

        if can_up {
            base.cursor_pointer()
                .hover(|style| style.bg(rgb_h(RAISED)).text_color(rgb_h(ACCENT)))
                .on_click(cx.listener(|this, _, _, cx| this.nav_up(cx)))
        } else {
            base
        }
    }

    fn render_crumbs(&self, cx: &mut Context<Self>) -> Div {
        let mut row = h_flex()
            .flex_1()
            .min_w_0()
            .gap(px(6.0))
            .items_center()
            .overflow_hidden()
            .child(
                h_flex()
                    .id("crumb-root")
                    .cursor_pointer()
                    .hover(|s| s.text_color(rgb_h(CYAN)))
                    .on_click(cx.listener(|this, _, _, cx| this.crumb_to(0, cx)))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb_h(TEXT))
                            .truncate()
                            .max_w(px(220.0))
                            .child(if self.arc_title.is_empty() {
                                "Архив не открыт".to_string()
                            } else {
                                self.arc_title.clone()
                            }),
                    ),
            );
        if !self.cur_folder.is_empty() {
            for (i, part) in self.cur_folder.split('/').enumerate() {
                let level = i + 1;
                let owned = part.to_string();
                row = row
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb_h(TEXT_FAINT))
                            .child("›"),
                    )
                    .child(
                        h_flex()
                            .id(level)
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgb_h(CYAN)))
                            .on_click(cx.listener(move |this, _, _, cx| this.crumb_to(level, cx)))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(rgb_h(TEXT_DIM))
                                    .truncate()
                                    .max_w(px(220.0))
                                    .child(owned),
                            ),
                    );
            }
        }
        row
    }

    fn render_filter_sidebar(&self, cx: &mut Context<Self>) -> Div {
        let items: [(Filter, IconName, &'static str); 5] = [
            (Filter::All, IconName::LayoutDashboard, "Все файлы"),
            (Filter::Dirs, IconName::FolderClosed, "Папки"),
            (Filter::Docs, IconName::FileText, "Документы"),
            (Filter::Media, IconName::Star, "Медиа"),
            (Filter::Archives, IconName::HardDrive, "Архивы"),
        ];
        let mut list = v_flex().gap(px(3.0));
        for (filter, icon, label) in items {
            let count = self.category_count(filter);
            let active = self.filter == filter;
            let fid = match filter {
                Filter::All => "cat-all",
                Filter::Dirs => "cat-dirs",
                Filter::Docs => "cat-docs",
                Filter::Media => "cat-media",
                Filter::Archives => "cat-arch",
            };
            let mut item = h_flex()
                .id(fid)
                .items_center()
                .gap(px(10.0))
                .px(px(10.0))
                .h(px(36.0))
                .rounded(px(8.0))
                // рамка есть всегда: иначе активный фильтр «толще» на 2px
                // и список категорий дёргается
                .border_1()
                .border_color(glass(0.0))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.filter = filter;
                    this.anchor = None;
                    cx.notify();
                }))
                .child(
                    Icon::new(icon)
                        .text_color(if active {
                            rgb_h(CYAN)
                        } else {
                            rgb_h(TEXT_FAINT)
                        })
                        .with_size(gpui_component::Size::Small),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(if active {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active { rgb_h(TEXT) } else { rgb_h(TEXT_DIM) })
                        .flex_1()
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb_h(TEXT_FAINT))
                        .child(format!("{count}")),
                );
            if active {
                item = item.bg(glass(0.08)).border_color(tint(CYAN, 0.45));
            } else {
                item = item.hover(|s| s.bg(glass(0.05)));
            }
            list = list.child(item);
        }
        glass_panel()
            .w(px(155.0))
            .min_w(px(155.0))
            .max_w(px(155.0))
            .p(px(8.0))
            .child(list)
    }

    fn render_table(&self, cx: &mut Context<Self>) -> Div {
        let vis = self.visible_indices();
        let count = vis.len();
        let headers = ["Имя", "Размер", "Сжатый", "Изменён"];

        let mut panel = glass_panel()
            .flex_1()
            .h_full()
            .min_w_0()
            .overflow_hidden()
            .v_flex();
        let mk_hdr = |cx: &mut Context<Self>, label: &'static str, key: SortKey, right: bool| {
            let active = self.sort_key == key;
            let arrow = if active {
                if self.sort_asc {
                    " ▲"
                } else {
                    " ▼"
                }
            } else {
                ""
            };
            let mut d = div()
                .id(gpui::ElementId::Name(format!("sort-{:?}", key).into()))
                // колонка «Имя» — flex: заголовок кликабелен и сортирует,
                // как остальные колонки (аудит: раньше Name был без клика)
                .map(|d| {
                    if key == SortKey::Name {
                        d.flex_1().min_w_0().pl(px(46.0))
                    } else {
                        d.w(px(match key {
                            SortKey::Name => 0.0,
                            SortKey::Size => COL_SIZE,
                            SortKey::Packed => COL_PACKED,
                            SortKey::Date => COL_DATE,
                        }))
                    }
                })
                .cursor_pointer()
                .text_size(px(12.0))
                .text_color(if active {
                    rgb_h(CYAN)
                } else {
                    rgb_h(TEXT_FAINT)
                })
                .hover(|s| s.text_color(rgb_h(TEXT)))
                .on_click(cx.listener(move |this, _ev, _win, cx| {
                    this.toggle_sort(key);
                    cx.notify();
                }));
            if right {
                d = d.text_align(gpui::TextAlign::Right);
            }
            d.child(format!("{}{}", label, arrow))
        };
        panel = panel.child(
            h_flex()
                .h(px(34.0))
                .px(px(10.0))
                .items_center()
                .border_b_1()
                .border_color(glass(0.08))
                // числовые колонки — по правому краю, как «Изменён»
                .child(mk_hdr(cx, headers[0], SortKey::Name, false))
                .child(mk_hdr(cx, headers[1], SortKey::Size, true))
                .child(mk_hdr(cx, headers[2], SortKey::Packed, true))
                .child(mk_hdr(cx, headers[3], SortKey::Date, true)),
        );

        if count == 0 {
            let (title, hint) = if self.arc_path.is_some() {
                ("Пусто", "В этой папке/категории нет записей")
            } else {
                (
                    "Откройте архив",
                    "Архивы открываются из тулбара или перетаскиванием",
                )
            };
            panel = panel.child(empty_state(IconName::FolderClosed, title, hint));
        } else {
            let weak = cx.entity().downgrade();
            panel = panel.child(
                uniform_list("rows", count, move |range, _window, cx| {
                    render_rows(&weak, range, cx)
                })
                .flex_1(),
            );
        }
        if !self.selected.is_empty() {
            let selected_count = self.selected.len();
            let selected_size = fmt_size(self.selected_size());
            panel = panel.child(
                h_flex()
                    .h(px(42.0))
                    .min_h(px(42.0))
                    .px(px(12.0))
                    .gap(px(10.0))
                    .items_center()
                    .justify_between()
                    .bg(rgb_h(SIDE))
                    .border_t_1()
                    .border_color(rgb_h(LINE))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb_h(SUB))
                            .child(format!("Выбрано {selected_count} · {selected_size}")),
                    )
                    .child(
                        h_flex()
                            .gap(px(7.0))
                            .items_center()
                            .child(
                                Button::new("selection-extract")
                                    .label("Извлечь выбранное")
                                    .small()
                                    .primary()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let indices: Vec<u32> =
                                            this.selected.iter().copied().collect();
                                        if !indices.is_empty() {
                                            this.extract_flow(Some(indices), window, cx);
                                        }
                                    })),
                            )
                            .child(
                                Button::new("selection-clear")
                                    .label("Снять выбор")
                                    .small()
                                    .ghost()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.selected.clear();
                                        this.anchor = None;
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }
        panel
    }
}

fn render_rows(
    weak: &gpui::WeakEntity<AuraApp>,
    range: std::ops::Range<usize>,
    cx: &mut gpui::App,
) -> Vec<AnyElement> {
    let Some(app) = weak.upgrade() else {
        return Vec::new();
    };
    app.read_with(cx, |this, _cx| {
        let vis = this.visible_indices();
        range
            .filter(|i| *i < vis.len())
            .map(|pos| row_element(this, pos, vis[pos as usize]))
            .collect::<Vec<AnyElement>>()
    })
}

fn row_element(this: &AuraApp, pos: usize, entry_idx: u32) -> AnyElement {
    let Some(entry) = this.entries.get(entry_idx as usize) else {
        return div().into_any_element();
    };
    let selected = this.selected.contains(&entry.index);
    let name = entry.name.clone();
    let size = if entry.is_dir {
        "—".to_string()
    } else {
        fmt_size(entry.size)
    };
    let packed = if entry.is_dir {
        "—".to_string()
    } else {
        fmt_size(entry.packed)
    };
    let date = mtime_display(entry.mtime_ft)
        .map(fmt_date)
        .unwrap_or_else(|| "—".into());
    let path = entry.path.clone();
    let is_dir = entry.is_dir;

    let mut row = h_flex()
        .id(pos)
        // строки uniform_list выкладываются как root: без явной ширины
        // строка сжимается до контента и колонки не совпадают с заголовками
        .w_full()
        .items_center()
        .mx(px(6.0))
        .my(px(1.0))
        .h(px(ROW_H - 6.0))
        .px(px(10.0))
        .rounded(px(8.0))
        // рамка всегда: выделение не должно сдвигать содержимое строки
        .border_1()
        .border_color(glass(0.0))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |event, _, cx| {
            // начало возможного перетаскивания: запоминаем данные и позицию
            // мыши в координатах окна; сам drag стартует в on_mouse_move
            // корня при смещении >8px (DoDragDrop живёт на главном потоке)
            let start = event.position;
            if let Some(appref) = cx.try_global::<crate::state::AppRef>() {
                if let Some(entity) = appref.0.upgrade() {
                    entity.update(cx, |this, cx| {
                        if let Some((archive, indices, paths)) = this.drag_data(pos) {
                            // Раунд 58 (49): аудит K5 — KEM-архив драгался
                            // без ключа (тихий провал); ключ берём из
                            // привязки/активного и передаём в drag-out
                            let is_kem = auraarc_core::archives::aura_is_kem(&archive);
                            let password = if auraarc_core::archives::password_required(&archive)
                                && !is_kem
                            {
                                this.last_password.clone()
                            } else {
                                None
                            };
                            let kem_sk = if is_kem {
                                // Раунд 58 (62): гейт и без окна — при
                                // блокировке хранилища переводит в
                                // Менеджер ключей вместо крипто-ошибки
                                let sk = this.kem_gate_nowin(&archive, cx);
                                // Раунд 58 (54), аудит K-18: drag-out тоже
                                // запоминает привязку «архив → ключ»
                                if sk.is_some() {
                                    this.remember_kem_key_for(&archive);
                                }
                                sk
                            } else {
                                None
                            };
                            this.drag_pending = Some(crate::state::DragPending {
                                archive,
                                indices,
                                paths,
                                password,
                                kem_sk,
                                start_x: start.x.as_f32(),
                                start_y: start.y.as_f32(),
                            });
                        }
                    });
                }
            }
        })
        .on_click(move |event, _, cx| {
            let mods = event.modifiers();
            if let Some(appref) = cx.try_global::<crate::state::AppRef>() {
                if let Some(entity) = appref.0.upgrade() {
                    entity.update(cx, |this, cx| {
                        // после перетаскивания клик по строке — ложный, гасим
                        if this.drag_just_done {
                            this.drag_just_done = false;
                            return;
                        }
                        this.drag_pending = None;
                        // одиночный клик — только выделение (и для папок тоже);
                        // вход в папку — двойным кликом (поведение Проводника)
                        this.click_row(pos, mods.control, mods.shift, cx);
                    });
                }
            }
        })
        .on_double_click(move |_, _, cx| {
            if let Some(appref) = cx.try_global::<crate::state::AppRef>() {
                if let Some(entity) = appref.0.upgrade() {
                    if is_dir {
                        entity.update(cx, |this, cx| this.enter_folder(pos, cx));
                    } else {
                        entity.update(cx, |this, cx| {
                            // просмотр файла: извлечь во временный каталог
                            // и открыть в ассоциированной программе
                            this.preview_entries(vec![entry_idx], cx);
                        });
                    }
                }
            }
        })
        // правый клик: выделяем строку (если не выделена) + контекстное меню
        .on_mouse_down(MouseButton::Right, move |_, _, cx| {
            if let Some(appref) = cx.try_global::<crate::state::AppRef>() {
                if let Some(entity) = appref.0.upgrade() {
                    entity.update(cx, |this, cx| {
                        if !this.selected.contains(&entry_idx) {
                            this.click_row(pos, false, false, cx);
                        }
                    });
                }
            }
        })
        .child(
            div()
                .w(px(26.0))
                .mr(px(10.0))
                .child(file_badge(&path, is_dir)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.0))
                .text_color(rgb_h(TEXT))
                .truncate()
                .child(name),
        )
        .child(col_cell(&size, COL_SIZE, true))
        .child(col_cell(&packed, COL_PACKED, true))
        .child(col_cell(&date, COL_DATE, true));

    if selected {
        row = row.bg(tint(CYAN, 0.10)).border_color(tint(CYAN, 0.65));
    } else {
        row = row.hover(|s| s.bg(glass(0.06)));
    }
    // контекстное меню — в конце цепочки (обёртка ContextMenu не умеет hover);
    // «Просмотреть» только для файлов — для папок пункт ничего не делал
    // Раунд 58 (48): пункты с прямыми on_click-обработчиками вместо action:
    // dispatch_action идёт по focus-пути popup-меню и не доходил до
    // on_action-обработчиков страницы — «Удалить из архива» и
    // «Просмотреть» ничего не делали.
    let entry_index = entry.index;
    let row = row.context_menu(move |menu, _window, cx| {
        // Раунд 58 (53), аудит K-13 и жалоба «удаление не работает»:
        // ПКМ по невыделенной строке ВЫДЕЛЯЕТ её (как в Проводнике).
        // Раньше пункты меню работали со старым выделением — при клике
        // по невыделенному файлу «Удалить из архива» давал тост
        // «Ничего не выделено», а «Просмотреть» показывал другой файл.
        if !selected {
            if let Some(appref) = cx.try_global::<crate::state::AppRef>() {
                if let Some(entity) = appref.0.upgrade() {
                    entity.update(cx, |this, cx| {
                        this.selected.clear();
                        this.selected.insert(entry_index);
                        this.anchor = Some(pos);
                        cx.notify();
                    });
                }
            }
        }
        let menu = if is_dir {
            menu
        } else {
            menu.item(
                PopupMenuItem::new("Просмотреть").on_click(move |_, _window, cx| {
                    if let Some(appref) = cx.try_global::<crate::state::AppRef>() {
                        if let Some(entity) = appref.0.upgrade() {
                            entity.update(cx, |this, cx| {
                                let indices: Vec<u32> =
                                    this.selected.iter().copied().collect();
                                if !indices.is_empty() {
                                    this.preview_entries(indices, cx);
                                }
                            });
                        }
                    }
                }),
            )
        };
        menu.item(
            PopupMenuItem::new("Извлечь выделенные…").on_click(move |_, window, cx| {
                if let Some(appref) = cx.try_global::<crate::state::AppRef>() {
                    if let Some(entity) = appref.0.upgrade() {
                        let indices: Vec<u32> = entity
                            .read(cx)
                            .selected
                            .iter()
                            .copied()
                            .collect();
                        if !indices.is_empty() {
                            entity.update(cx, |this, cx| {
                                this.extract_flow(Some(indices), window, cx);
                            });
                        }
                    }
                }
            }),
        )
        .separator()
        .item(
            PopupMenuItem::new("Удалить из архива").on_click(move |_, window, cx| {
                if let Some(appref) = cx.try_global::<crate::state::AppRef>() {
                    if let Some(entity) = appref.0.upgrade() {
                        entity.update(cx, |this, cx| {
                            this.delete_selected_flow(window, cx);
                        });
                    }
                }
            }),
        )
        .separator()
        .item(
            PopupMenuItem::new("Выделить всё").on_click(|_, _, cx| {
                if let Some(appref) = cx.try_global::<crate::state::AppRef>() {
                    if let Some(entity) = appref.0.upgrade() {
                        entity.update(cx, |this, cx| {
                            this.select_all_visible();
                            cx.notify();
                        });
                    }
                }
            }),
        )
        .item(
            PopupMenuItem::new("Назад").on_click(|_, _, cx| {
                if let Some(appref) = cx.try_global::<crate::state::AppRef>() {
                    if let Some(entity) = appref.0.upgrade() {
                        entity.update(cx, |this, cx| {
                            this.nav_back(cx);
                        });
                    }
                }
            }),
        )
    });
    row.into_any_element()
}

fn col_cell(text: &str, w: f32, right: bool) -> Div {
    let mut d = div()
        .w(px(w))
        .font_family("Cascadia Code")
        .text_size(px(10.0))
        .text_color(rgb_h(TEXT_DIM))
        .whitespace_nowrap()
        .child(text.to_string());
    if right {
        d = d.text_align(gpui::TextAlign::Right);
    }
    d
}

fn overlay_note(text: &str) -> impl IntoElement {
    h_flex().justify_center().py(px(6.0)).child(
        div()
            .text_size(px(12.0))
            .text_color(rgb_h(TEXT_FAINT))
            .child(text.to_string()),
    )
}
