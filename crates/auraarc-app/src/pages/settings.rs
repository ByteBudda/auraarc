//! Страница «Настройки»: тема, архивация по умолчанию, ассоциации, о программе.

use gpui::{
    div, px, AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled,
};
use gpui_component::{
    button::{Button, ButtonVariants}, h_flex, scroll::ScrollableElement, switch::Switch, v_flex, Disableable,
    IconName, Sizable, StyledExt as _,
};

use crate::state::AuraApp;
use auraarc_ui::fmt::level_name;
use auraarc_ui::theme::{
    glass, rgb_h, tint, ACCENT, CYAN, LABEL_W, TEXT, TEXT_DIM, TEXT_FAINT,
};
use auraarc_ui::widgets::{glass_panel, kv, page_title, section_title, seg_button};

impl AuraApp {
    pub fn render_settings(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let assoc_list = self.assoc_list.clone();
        let menu_compress = self.menu_compress;
        let menu_extract = self.menu_extract;
        let save_dir = crate::state::default_save_dir(&self.settings);

        v_flex()
            .id("page-settings")
            .size_full()
            .items_center()
            .overflow_y_scrollbar()
            .p(px(20.0))
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(760.0))
                    .gap(px(16.0))
                    .child(page_title("Настройки", "Всё сохраняется автоматически в %APPDATA%\\AuraArc\\settings.json"))
                    // внешний вид
                    .child(
                        glass_panel()
                            .v_flex()
                            .p(px(12.0))
                            .gap(px(10.0))
                            .child(section_title("Внешний вид"))
                            .child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_color(rgb_h(TEXT_DIM))
                                            .child("Тёмная тема · Material Indigo"),
                                    )
                                    .child(
                                        Switch::new("dark-theme")
                                            .checked(self.settings.dark_theme)
                                            .on_change(cx.listener(|this, v: &bool, _, cx| {
                                                this.set_dark_theme(*v, cx)
                                            })),
                                    ),
                            ),
                    )
                    // архивация по умолчанию
                    .child(
                        glass_panel()
                            .v_flex()
                            .p(px(12.0))
                            .gap(px(12.0))
                            .child(section_title("Архивация по умолчанию"))
                            .child(
                                h_flex()
                                    .gap(px(12.0))
                                    .items_center()
                                    .child(
                                        div()
                                            .w(px(LABEL_W))
                                            .text_size(px(13.0))
                                            .text_color(rgb_h(TEXT_DIM))
                                            .child("Формат"),
                                    )
                                    .child(
                                        h_flex()
                                            .flex_wrap()
                                            .gap(px(6.0))
                                            .children(auraarc_ui::fmt::FORMAT_LIST
                                                .iter()
                                                .map(|(label, ext, _)| {
                                                    let ext = *ext;
                                                    let id = SharedString::from(format!(
                                                        "set-fmt-{}",
                                                        ext.replace('.', "-")
                                                    ));
                                                    seg_button(
                                                        id,
                                                        label,
                                                        self.settings.default_format == ext,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.set_default_format(ext, cx)
                                                        }),
                                                    )
                                                }),
                                    ),
                            )
                            )
                            .child(
                                h_flex()
                                    .gap(px(12.0))
                                    .items_center()
                                    .child(
                                        div()
                                            .w(px(LABEL_W))
                                            .text_size(px(13.0))
                                            .text_color(rgb_h(TEXT_DIM))
                                            .child("Уровень сжатия"),
                                    )
                                    .child({
                                        // шкала зависит от формата по умолчанию:
                                        // 7z/zip/tar — 0..=9, .aura — 0..=22
                                        let lvl = self.settings.default_level;
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(tint(CYAN, 0.95))
                                            .child(format!(
                                                "{} — {}",
                                                lvl,
                                                level_name(lvl)
                                            ))
                                    })
                                    .child(
                                        Button::new("lvl-minus")
                                            .icon(IconName::Minus)
                                            .xsmall()
                                            .disabled(self.settings.default_level == 0)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                let v = this.settings.default_level.saturating_sub(1);
                                                this.set_default_level(v, cx);
                                                this.level.update(cx, |s, cx| {
                                                    s.set_value(v as f32, window, cx)
                                                });
                                            })),
                                    )
                                    .child({
                                        let at_max = self.settings.default_level
                                            >= auraarc_ui::fmt::max_level_for(self.fmt);
                                        Button::new("lvl-plus")
                                            .icon(IconName::Plus)
                                            .xsmall()
                                            .disabled(at_max)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                let v = (this.settings.default_level + 1)
                                                    .min(auraarc_ui::fmt::max_level_for(this.fmt));
                                                this.set_default_level(v, cx);
                                                this.level.update(cx, |s, cx| {
                                                    s.set_value(v as f32, window, cx)
                                                });
                                            }))
                                    }),
                            )
                            .child(
                                h_flex()
                                    .gap(px(12.0))
                                    .items_center()
                                    .child(
                                        div()
                                            .w(px(LABEL_W))
                                            .text_size(px(13.0))
                                            .text_color(rgb_h(TEXT_DIM))
                                            .child("Каталог сохранения"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(rgb_h(TEXT_FAINT))
                                            .truncate()
                                            .flex_1()
                                            .min_w_0()
                                            .child(save_dir.clone()),
                                    )
                                    .child(
                                        Button::new("pick-dir")
                                            .label("Выбрать…")
                                            .small()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.pick_save_dir_flow(window, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new("reset-dir")
                                            .label("Сбросить")
                                            .small()
                                            .disabled(self.settings.save_dir.is_none())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.settings.save_dir = None;
                                                this.settings.save();
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    // Раунд 58 (39): ключ ML-KEM для пост-квантовых архивов
                    .child(
                        glass_panel()
                            .v_flex()
                            .p(px(12.0))
                            .gap(px(10.0))
                            .child(section_title("Защита · ML-KEM"))
                            // Раунд 58 (49): контейнер ключей — свои и чужие
                            // ключи; активный подставляется автоматически,
                            // привязка «архив → ключ» помнит, кто чем открыл
                            .child(container_keys_list(self, cx))
                            .child(
                                h_flex()
                                    .gap(px(12.0))
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_color(rgb_h(TEXT_DIM))
                                            .child("Файл ключа"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(rgb_h(TEXT_FAINT))
                                            .truncate()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                self.settings
                                                    .kem_keyfile
                                                    .clone()
                                                    .unwrap_or_else(|| "—".into()),
                                            ),
                                    )
                                    .child(
                                        Button::new("pick-kem-key")
                                            .label("Выбрать…")
                                            .small()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.pick_kem_keyfile_flow(window, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new("generate-kem-key")
                                            .label("Создать ключ…")
                                            .small()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.generate_kem_key_flow(window, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new("clear-kem-key")
                                            .label("Сбросить")
                                            .small()
                                            .disabled(self.settings.kem_keyfile.is_none())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.clear_kem_keyfile(cx)
                                            })),
                                    ),
                            ),
                    )
                    // поведение
                    .child({
                        let mut panel = glass_panel().v_flex().p(px(12.0)).gap(px(10.0));
                        panel = panel.child(section_title("Поведение"));
                        panel = panel.child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .text_color(rgb_h(TEXT_DIM))
                                        .child("Подтверждать перезапись при извлечении"),
                                )
                                .child(
                                    Switch::new("confirm-overwrite")
                                        .checked(self.settings.confirm_overwrite)
                                        .on_change(cx.listener(|this, v: &bool, _, cx| {
                                            this.set_confirm_overwrite(*v, cx)
                                        })),
                                ),
                        );
                        panel = panel.child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .text_color(rgb_h(TEXT_DIM))
                                        .child("Сохранять полные пути при извлечении выделенных файлов"),
                                )
                                .child(
                                    Switch::new("extract-full-paths")
                                        .checked(self.settings.extract_full_paths)
                                        .on_change(cx.listener(|this, v: &bool, _, cx| {
                                            this.set_extract_full_paths(*v, cx)
                                        })),
                                ),
                        );
                        panel
                    })
                    // ассоциации
                    .child(
                        glass_panel()
                            .v_flex()
                            .p(px(12.0))
                            .gap(px(10.0))
                            .child(section_title("Ассоциации файлов"))
                            .child({
                                // сетка форматов: расширение + переключатель
                                let mut grid = h_flex().flex_wrap().gap(px(12.0));
                                for (ext, on) in &assoc_list {
                                    let ext = ext.clone();
                                    let on = *on;
                                    grid = grid.child(
                                        h_flex()
                                            .w(px(228.0))
                                            .min_w_0()
                                            .justify_between()
                                            .items_center()
                                            .p(px(8.0))
                                            .rounded(px(8.0))
                                            // плитка ассоциации — тот же «стеклянный»
                                            // вид, что и у панелей (было тёмное пятно,
                                            // невидимое в светлой теме)
                                            .bg(glass(0.05))
                                            .border_1()
                                            .border_color(glass(0.08))
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(if on { rgb_h(TEXT) } else { rgb_h(TEXT_FAINT) })
                                                    .child(format!(".{ext}")),
                                            )
                                            .child(
                                                Switch::new(format!("assoc-{ext}"))
                                                    .checked(on)
                                                    .on_change(cx.listener(move |this, v: &bool, window, cx| {
                                                        let e = ext.clone();
                                                        this.set_association_ext(&e, *v, window, cx)
                                                    })),
                                            ),
                                    );
                                }
                                grid
                            })
                            .child(auraarc_ui::widgets::hint(
                                "Записи создаются в HKCU (права администратора не нужны)",
                            ))
                            .child(
                                Button::new("assoc-repair-icons")
                                    .label("Восстановить иконки")
                                    .small()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.repair_icons_action(window, cx)
                                    })),
                            ),
                    )
                    // меню Проводника
                    .child(
                        glass_panel()
                            .v_flex()
                            .p(px(12.0))
                            .gap(px(10.0))
                            .child(section_title("Меню Проводника"))
                            .child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        h_flex()
                                            .gap(px(8.0))
                                            .items_center()
                                            .child(
                                                div()
                                                    .text_size(px(13.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(rgb_h(TEXT))
                                                    .child("«AuraArc: Сжать в архив»"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(rgb_h(TEXT_FAINT))
                                                    .child(if menu_compress {
                                                        "команда показывается для любых файлов и папок"
                                                    } else {
                                                        "команда не установлена"
                                                    }),
                                            ),
                                    )
                                    .child(
                                        Switch::new("menu-compress")
                                            .checked(menu_compress)
                                            .on_change(cx.listener(|this, _, window, cx| {
                                                this.toggle_menu_compress(window, cx)
                                            })),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        h_flex()
                                            .gap(px(8.0))
                                            .items_center()
                                            .child(
                                                div()
                                                    .text_size(px(13.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(rgb_h(TEXT))
                                                    .child("«AuraArc: Извлечь здесь»"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(rgb_h(TEXT_FAINT))
                                                    .child(if menu_extract {
                                                        "команда показывается для поддерживаемых форматов"
                                                    } else {
                                                        "команда не установлена"
                                                    }),
                                            ),
                                    )
                                    .child(
                                        Switch::new("menu-extract")
                                            .checked(menu_extract)
                                            .on_change(cx.listener(|this, _, window, cx| {
                                                this.toggle_menu_extract(window, cx)
                                            })),
                                    ),
                            )
                            .child(auraarc_ui::widgets::hint(
                                "Сжатие берет формат и уровень из настроек; извлечение создаёт папку с именем архива. В Windows 11 команды видны в «Показать другие параметры»",
                            )),
                    )
                    // о программе
                    .child(
                        glass_panel()
                            .v_flex()
                            .p(px(12.0))
                            .gap(px(6.0))
                            .child(section_title("О программе"))
                            .child(kv("Версия", format!("AuraArc v{}", crate::state::APP_VERSION)))
                            .child(kv(
                                "Интерфейс",
                                "GPUI Kit 0.10 (gpui-pre 0.3.12, GPU-рендер)",
                            ))
                            .child(kv("Движок архивов", "aura-arc — чистый Rust: чтение 12 форматов, запись 7"))
                            .child(kv("Автор", "ByteBudda"))
                            .child(kv("Система", format!("Windows · {}", std::env::consts::ARCH))),
                    ),
            )
            .into_any_element()
    }
}

/// Раунд 58 (49): список ключей контейнера (активный — отмечен;
/// кнопки: активировать / убрать из контейнера).
fn container_keys_list(
    this: &crate::state::AuraApp,
    cx: &mut gpui::Context<crate::state::AuraApp>,
) -> gpui::AnyElement {
    let keys = this.settings.kem_keys.clone();
    let active = this.settings.kem_keyfile.clone();
    if keys.is_empty() {
        return auraarc_ui::widgets::hint(
            "Контейнер ключей пуст — добавьте свой или чужой ключ кнопкой «Выбрать…»; ключи сохраняются с ограниченным доступом (DACL).",
        )
        .into_any_element();
    }
    let mut list = v_flex().gap(px(4.0));
    for (index, key) in keys.iter().enumerate() {
        let key2 = key.clone();
        let key3 = key.clone();
        let is_active = active.as_deref() == Some(key.as_str());
        list = list.child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(10.0))
                        .font_family("Cascadia Code")
                        .text_color(if is_active {
                            rgb_h(ACCENT)
                        } else {
                            rgb_h(TEXT_FAINT)
                        })
                        .truncate()
                        .child(if is_active {
                            format!("● {key}")
                        } else {
                            format!("○ {key}")
                        }),
                )
                .child(
                    Button::new(SharedString::from(format!("kem-activate-{index}")))
                        .label("Активировать")
                        .small()
                        .disabled(is_active)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.activate_kem_key(&key2, cx);
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("kem-remove-{index}")))
                        .label("Убрать")
                        .small()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.remove_key_from_container(&key3, cx);
                        })),
                ),
        );
    }
    div()
        .v_flex()
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(11.0))
                .text_color(rgb_h(TEXT_DIM))
                .child("Контейнер ключей"),
        )
        .child(list)
        .child(auraarc_ui::widgets::hint(
            "Каждому архиву запоминается ключ, которым он открывался, — подстановка при нескольких ключах автоматическая.",
        ))
        .into_any_element()
}
