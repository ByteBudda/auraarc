//! Страница «Настройки»: тема, архивация по умолчанию, ассоциации, о программе.

use gpui::{
    div, px, AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled,
};
use gpui_component::{
    button::{Button, ButtonVariants},
    h_flex,
    scroll::ScrollableElement,
    switch::Switch,
    v_flex, Disableable, IconName, Sizable, StyledExt as _, WindowExt as _,
};

use crate::state::AuraApp;
use auraarc_ui::fmt::level_name;
use auraarc_ui::i18n::{tr, trf};
use auraarc_ui::theme::{glass, rgb_h, tint, ACCENT, CYAN, LABEL_W, TEXT, TEXT_DIM, TEXT_FAINT};
use auraarc_ui::widgets::{glass_panel, kv, page_title, section_title, seg_button};

impl AuraApp {
    pub fn render_settings(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let assoc_list = self.assoc_list.clone();
        // Раунд 59: состояния кнопок «Выбрать все»/«Снять все».
        let assoc_all_on = !assoc_list.is_empty() && assoc_list.iter().all(|(_, on)| *on);
        let assoc_any_on = assoc_list.iter().any(|(_, on)| *on);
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
                    .child(page_title(
                        tr("nav_settings"),
                        tr("settings_saved_auto_hint"),
                    ))
                    // внешний вид
                    .child(
                        glass_panel()
                            .v_flex()
                            .p(px(12.0))
                            .gap(px(10.0))
                            .child(section_title(tr("settings_appearance")))
                            .child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_color(rgb_h(TEXT_DIM))
                                            .child(tr("settings_dark_theme")),
                                    )
                                    .child(
                                        Switch::new("dark-theme")
                                            .checked(self.settings.dark_theme)
                                            .on_change(cx.listener(|this, v: &bool, _, cx| {
                                                this.set_dark_theme(*v, cx)
                                            })),
                                    ),
                            )
                            // Раунд 59 (10.8): язык интерфейса.
                            .child(
                                h_flex()
                                    .gap(px(12.0))
                                    .items_center()
                                    .child(
                                        div()
                                            .w(px(LABEL_W))
                                            .text_size(px(13.0))
                                            .text_color(rgb_h(TEXT_DIM))
                                            .child(tr("settings_language")),
                                    )
                                    .child(
                                        h_flex()
                                            .flex_wrap()
                                            .gap(px(6.0))
                                            .child(seg_button(
                                                "set-lang-auto",
                                                tr("lang_auto"),
                                                self.settings.language.is_empty(),
                                                cx.listener(|this, _, _, cx| {
                                                    this.set_language("", cx)
                                                }),
                                            ))
                                            .children(auraarc_ui::i18n::LANG_OPTIONS.iter().map(
                                                |(name, code)| {
                                                    let code = *code;
                                                    let name = *name;
                                                    let id = SharedString::from(format!(
                                                        "set-lang-{code}"
                                                    ));
                                                    seg_button(
                                                        id,
                                                        name,
                                                        self.settings.language == code,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.set_language(code, cx)
                                                        }),
                                                    )
                                                },
                                            )),
                                    ),
                            ),
                    )
                    // архивация по умолчанию
                    .child(
                        glass_panel()
                            .v_flex()
                            .p(px(12.0))
                            .gap(px(12.0))
                            .child(section_title(tr("settings_default_archiving")))
                            .child(
                                h_flex()
                                    .gap(px(12.0))
                                    .items_center()
                                    .child(
                                        div()
                                            .w(px(LABEL_W))
                                            .text_size(px(13.0))
                                            .text_color(rgb_h(TEXT_DIM))
                                            .child(tr("field_format")),
                                    )
                                    .child(h_flex().flex_wrap().gap(px(6.0)).children(
                                        auraarc_ui::fmt::FORMAT_LIST.iter().map(
                                            |(label, ext, _)| {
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
                                            },
                                        ),
                                    )),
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
                                            .child(tr("field_compression_level")),
                                    )
                                    .child({
                                        // шкала зависит от формата по умолчанию:
                                        // 7z/zip/tar — 0..=9, .aura — 0..=22
                                        let lvl = self.settings.default_level;
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(tint(CYAN, 0.95))
                                            .child(format!("{} — {}", lvl, level_name(lvl)))
                                    })
                                    .child(
                                        Button::new("lvl-minus")
                                            .icon(IconName::Minus)
                                            .xsmall()
                                            .disabled(self.settings.default_level == 0)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                let v =
                                                    this.settings.default_level.saturating_sub(1);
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
                                            .child(tr("settings_save_dir")),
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
                                            .label(tr("act_choose"))
                                            .small()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.pick_save_dir_flow(window, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new("reset-dir")
                                            .label(tr("act_reset"))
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
                            .child(section_title(tr("settings_protection_kem")))
                            // Раунд 58 (53): менеджер ключей переехал на
                            // отдельную страницу «Менеджер ключей» — в
                            // Настройках осталась сводка и переход
                            .child(
                                h_flex()
                                    .gap(px(12.0))
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(rgb_h(TEXT_DIM))
                                            .child(trf(
                                                "settings_keys_container_status",
                                                &[
                                                    &(self.settings.kem_keys.len()).to_string(),
                                                    &(self.settings.kem_archive_keys.len())
                                                        .to_string(),
                                                ],
                                            )),
                                    )
                                    .child(
                                        Button::new("open-keys-page")
                                            .label(tr("settings_open_key_manager"))
                                            .small()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.set_page(crate::state::Page::Keys, cx);
                                            })),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap(px(12.0))
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_color(rgb_h(TEXT_DIM))
                                            .child(tr("settings_key_file")),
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
                                            .label(tr("act_choose"))
                                            .small()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.pick_kem_keyfile_flow(window, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new("clear-kem-key")
                                            .label(tr("act_reset"))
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
                        panel = panel.child(section_title(tr("settings_behavior")));
                        panel = panel.child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .text_color(rgb_h(TEXT_DIM))
                                        .child(tr("settings_confirm_overwrite")),
                                )
                                .child(
                                    Switch::new("confirm-overwrite")
                                        .checked(self.settings.confirm_overwrite)
                                        .on_change(cx.listener(|this, v: &bool, _, cx| {
                                            this.set_confirm_overwrite(*v, cx)
                                        })),
                                ),
                        );
                        // Раунд 58 (54), аудит K-15: бэкапы перезаписи (x.bak)
                        panel = panel.child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .text_color(rgb_h(TEXT_DIM))
                                        .child(tr("settings_overwrite_backups")),
                                )
                                .child(
                                    Switch::new("overwrite-backups")
                                        .checked(self.settings.overwrite_backups)
                                        .on_change(cx.listener(|this, v: &bool, _, cx| {
                                            if this.settings.overwrite_backups != *v {
                                                this.settings.overwrite_backups = *v;
                                                this.settings.save();
                                                aura_arc::extractor::safe_fs::set_overwrite_backups(
                                                    *v,
                                                );
                                                cx.notify();
                                            }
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
                                        .child(tr("settings_keep_full_paths")),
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
                            .child(section_title(tr("settings_associations")))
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
                                                    .text_color(if on {
                                                        rgb_h(TEXT)
                                                    } else {
                                                        rgb_h(TEXT_FAINT)
                                                    })
                                                    .child(format!(".{ext}")),
                                            )
                                            .child(
                                                Switch::new(format!("assoc-{ext}"))
                                                    .checked(on)
                                                    .on_change(cx.listener(
                                                        move |this, v: &bool, window, cx| {
                                                            let e = ext.clone();
                                                            this.set_association_ext(
                                                                &e, *v, window, cx,
                                                            )
                                                        },
                                                    )),
                                            ),
                                    );
                                }
                                grid
                            })
                            .child(auraarc_ui::widgets::hint(tr("settings_assoc_hint")))
                            // Раунд 59: пакетные «Выбрать все»/«Снять все» + ремонт иконок.
                            .child(
                                h_flex()
                                    .flex_wrap()
                                    .gap(px(8.0))
                                    .child(
                                        Button::new("assoc-all")
                                            .label(tr("assoc_select_all"))
                                            .small()
                                            .disabled(assoc_all_on)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.set_all_associations(true, window, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new("assoc-none")
                                            .label(tr("assoc_clear_all"))
                                            .small()
                                            .disabled(!assoc_any_on)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.set_all_associations(false, window, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new("assoc-repair-icons")
                                            .label(tr("settings_restore_icons"))
                                            .small()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.repair_icons_action(window, cx)
                                            })),
                                    ),
                            ),
                    )
                    // меню Проводника
                    .child(
                        glass_panel()
                            .v_flex()
                            .p(px(12.0))
                            .gap(px(10.0))
                            .child(section_title(tr("settings_explorer_menu")))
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
                                                    .child(tr("settings_menu_compress_cmd")),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(rgb_h(TEXT_FAINT))
                                                    .child(if menu_compress {
                                                        tr("settings_menu_any_status")
                                                    } else {
                                                        tr("settings_menu_not_installed")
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
                                                    .child(tr("settings_menu_extract_cmd")),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(rgb_h(TEXT_FAINT))
                                                    .child(if menu_extract {
                                                        tr("settings_menu_supported_status")
                                                    } else {
                                                        tr("settings_menu_not_installed")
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
                            .child(auraarc_ui::widgets::hint(tr("settings_menu_hint"))),
                    )
                    // о программе
                    .child(
                        glass_panel()
                            .v_flex()
                            .p(px(12.0))
                            .gap(px(6.0))
                            .child(section_title(tr("settings_about")))
                            .child(kv(
                                tr("settings_version"),
                                format!("AuraArc v{}", crate::state::APP_VERSION),
                            ))
                            .child(kv(tr("settings_ui_row"), tr("settings_ui_value")))
                            .child(kv(tr("settings_engine_row"), tr("settings_engine_value")))
                            .child(kv(tr("settings_author_row"), "ByteBudda"))
                            .child(kv(
                                tr("settings_system_row"),
                                format!("Windows · {}", std::env::consts::ARCH),
                            )),
                    ),
            )
            .into_any_element()
    }

    /// Раунд 58 (53): полноценная страница «Менеджер ключей» — раньше
    /// контейнер был в глубине Настроек и пользователь его не находил.
    pub fn render_keys(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) -> AnyElement {
        // Раунд 58 (56): после разблокировки очистить поле мастер-пароля
        // (Enter-подписка не имеет window — очистка откладывалась)
        if self.keystore_ready() {
            let text = self.keystore_unlock_input.read(cx).value().to_string();
            if !text.is_empty() {
                self.keystore_unlock_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
            }
        }
        self.keys_page(window, cx)
    }

    /// Содержимое страницы (после возможной очистки поля).
    fn keys_page(&mut self, _window: &mut gpui::Window, cx: &mut Context<Self>) -> AnyElement {
        // Раунд 58 (56), UX-4/UX-7: заблокированное хранилище — оверлей
        // разблокировки; содержимое недоступно и не отображается
        if self.keystore_locked() || self.keystore_missing && self.keystore.is_none() {
            return v_flex()
                .id("page-keys-locked")
                .size_full()
                .items_center()
                .overflow_y_scrollbar()
                .p(px(16.0))
                .gap(px(14.0))
                .child(page_title(tr("keys_locked_title"), tr("keys_locked_hint")))
                .child(
                    glass_panel()
                        .w(px(420.0))
                        .p(px(18.0))
                        .gap(px(10.0))
                        .v_flex()
                        .child(div().text_size(px(13.0)).text_color(rgb_h(TEXT_DIM)).child(
                            if self.keystore_missing {
                                tr("keys_vault_create_prompt")
                            } else {
                                tr("keys_enter_master_prompt")
                            },
                        ))
                        .child(
                            gpui_component::input::Input::new(&self.keystore_unlock_input)
                                .mask_toggle(),
                        )
                        .child(
                            Switch::new("ks-no-ask")
                                .checked(self.keystore_no_ask_toggle)
                                .label(if self.keystore_no_ask_toggle {
                                    tr("keys_no_password_long")
                                } else {
                                    tr("keys_no_password_short")
                                })
                                .on_change(cx.listener(|this, v: &bool, _, cx| {
                                    this.keystore_no_ask_toggle = *v;
                                    if this.settings.keystore_no_ask != *v {
                                        this.settings.keystore_no_ask = *v;
                                        this.settings.save();
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            h_flex().justify_end().gap(px(8.0)).child(
                                gpui_component::button::Button::new("ks-unlock")
                                    .label(if self.keystore_missing {
                                        tr("keys_set_password")
                                    } else {
                                        tr("act_unlock_btn")
                                    })
                                    .primary()
                                    .small()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.keystore_unlock_submit(Some(window), cx);
                                    })),
                            ),
                        )
                        .children((!self.keystore_error.is_empty()).then(|| {
                            div()
                                .text_size(px(11.0))
                                .text_color(gpui::rgb(0xff6b6b))
                                .child(self.keystore_error.clone())
                        }))
                        .child(auraarc_ui::widgets::hint(tr("keys_locked_note"))),
                )
                .into_any_element();
        }
        // Разблокировано: вкладки «Ключи» / «Сохранённые пароли»
        let passwords_count = self
            .keystore
            .as_ref()
            .map(|v| v.data.passwords.len())
            .unwrap_or(0);
        let tab = self.keys_tab;
        let tab_keys = {
            let b = gpui_component::button::Button::new("ks-tab-keys")
                .label(trf(
                    "keys_count_title",
                    &[&(self.settings.kem_keys.len()).to_string()],
                ))
                .small();
            if tab == 0 {
                b.primary()
            } else {
                b.ghost()
            }
        };
        let tab_pw = {
            let b = gpui_component::button::Button::new("ks-tab-pw")
                .label(trf(
                    "keys_saved_count_title",
                    &[&(passwords_count).to_string()],
                ))
                .small();
            if tab == 1 {
                b.primary()
            } else {
                b.ghost()
            }
        };
        let header = h_flex()
            .gap(px(8.0))
            .child(tab_keys.on_click(cx.listener(|this, _, _, cx| {
                this.keys_tab = 0;
                cx.notify();
            })))
            .child(tab_pw.on_click(cx.listener(|this, _, _, cx| {
                this.keys_tab = 1;
                cx.notify();
            })))
            .child(
                gpui_component::button::Button::new("ks-lock")
                    .label(tr("keys_lock"))
                    .small()
                    .icon(gpui_kit_assets::IconName::LockKeyhole)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.keystore_lock(window, cx);
                    })),
            );
        let body = if tab == 1 {
            passwords_tab(self, cx)
        } else {
            container_keys_list(self, cx)
        };
        v_flex()
            .id("page-keys")
            .size_full()
            .items_center()
            .overflow_y_scrollbar()
            .p(px(16.0))
            .gap(px(14.0))
            .child(page_title(
                tr("nav_key_manager"),
                tr("keys_manager_subtitle"),
            ))
            .child(header)
            // Раунд 58 (55), UX-2: генерация ключа — ЗДЕСЬ, не в Настройках
            .child(
                h_flex()
                    .gap(px(8.0))
                    .child(
                        gpui_component::button::Button::new("keys-generate")
                            .label(tr("keys_create"))
                            .icon(gpui_kit_assets::IconName::Plus)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.generate_kem_key_flow(window, cx)
                            })),
                    )
                    .child(
                        gpui_component::button::Button::new("keys-pick")
                            .label(tr("keys_add_file"))
                            .small()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.pick_kem_keyfile_flow(window, cx)
                            })),
                    )
                    .child(
                        gpui_component::button::Button::new("keys-import-pub")
                            .label(tr("keys_import_pub"))
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.import_kem_pub_flow(window, cx)
                            })),
                    ),
            )
            .child(
                glass_panel()
                    .v_flex()
                    .p(px(12.0))
                    .gap(px(10.0))
                    .w_full()
                    .max_w(px(1200.0))
                    .child(body),
            )
            .into_any_element()
    }
}

/// Раунд 58 (56), UX-5: вкладка «Сохранённые пароли».
fn passwords_tab(
    this: &mut crate::state::AuraApp,
    cx: &mut gpui::Context<crate::state::AuraApp>,
) -> gpui::AnyElement {
    let entries: Vec<(usize, String, String, bool)> = this
        .keystore
        .as_ref()
        .map(|v| {
            v.data
                .passwords
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let display = if p.archive_id.is_empty() {
                        p.last_known_path.clone()
                    } else if p.archive_id.starts_with("path:") {
                        p.archive_id
                            .strip_prefix("path:")
                            .unwrap_or(&p.archive_id)
                            .to_string()
                    } else {
                        // срез безопасен: uid 64 hex; короткие id — целиком
                        format!(
                            "{} (uid {}…)",
                            p.last_known_path,
                            &p.archive_id[..p.archive_id.len().min(8)]
                        )
                    };
                    (
                        i,
                        display,
                        "•".repeat(p.password.len().clamp(4, 16)),
                        p.password.is_empty(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let mut list = v_flex().gap(px(4.0));
    if entries.is_empty() {
        list = list.child(
            div()
                .text_size(px(10.0))
                .text_color(rgb_h(TEXT_FAINT))
                .child(tr("keys_passwords_none")),
        );
    }
    for (index, display, mask, empty) in entries.iter().cloned() {
        list = list.child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(8.0))
                .p(px(6.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(tint(TEXT_FAINT, 0.25))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(10.0))
                        .font_family(auraarc_ui::theme::MONO_FONT)
                        .text_color(rgb_h(TEXT_DIM))
                        .truncate()
                        .child(display),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_family(auraarc_ui::theme::MONO_FONT)
                        .text_color(if empty {
                            rgb_h(TEXT_FAINT)
                        } else {
                            rgb_h(TEXT)
                        })
                        .child(if empty {
                            tr("keys_empty_paren").to_string()
                        } else {
                            mask
                        }),
                )
                .child(
                    gpui_component::button::Button::new(SharedString::from(format!(
                        "pw-del-{index}"
                    )))
                    .label(tr("act_remove"))
                    .small()
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(vault) = this.keystore.clone() {
                            let mut vault = vault;
                            vault.remove_password(index);
                            this.keystore = Some(vault);
                            let _ = this.keystore_persist();
                            cx.notify();
                        }
                    })),
                ),
        );
    }
    v_flex()
        .gap(px(6.0))
        .child(
            h_flex()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb_h(TEXT_DIM))
                        .child(tr("keys_saved_passwords_title")),
                )
                .child(
                    gpui_component::button::Button::new("pw-clear-all")
                        .label(tr("keys_clear_all"))
                        .small()
                        .danger()
                        .disabled(entries.is_empty())
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(vault) = this.keystore.clone() {
                                let mut vault = vault;
                                vault.clear_passwords();
                                this.keystore = Some(vault);
                                let _ = this.keystore_persist();
                                cx.notify();
                            }
                        })),
                ),
        )
        .child(list)
        .child(auraarc_ui::widgets::hint(tr("keys_passwords_storage_hint")))
        .into_any_element()
}

fn container_keys_list(
    this: &mut crate::state::AuraApp,
    cx: &mut gpui::Context<crate::state::AuraApp>,
) -> gpui::AnyElement {
    use gpui_component::input::Input;
    let keys = this.settings.kem_keys.clone();
    let active = this.settings.kem_keyfile.clone();
    if keys.is_empty() {
        return auraarc_ui::widgets::hint(tr("keys_container_empty")).into_any_element();
    }
    let query = this.key_search_text.trim().to_lowercase();
    let filtered: Vec<&String> = keys
        .iter()
        .filter(|k| {
            query.is_empty()
                || this.kem_key_label(k).to_lowercase().contains(&query)
                || k.to_lowercase().contains(&query)
        })
        .collect();
    let mut list = v_flex().gap(px(6.0));
    // Раунд 58 (57), аудит K-8: ЧУЖИЕ публичные ключи (.pub) — отдельные
    // капсулы без файловых действий (открыть им нельзя ничего)
    let pub_entries: Vec<(String, String, String)> = this
        .keystore
        .as_ref()
        .map(|v| {
            v.data
                .entries
                .iter()
                .filter(|e| e.source_path.is_empty())
                .map(|e| {
                    (
                        e.fingerprint.clone(),
                        if e.label.is_empty() {
                            tr("kem_foreign_pub").to_string()
                        } else {
                            e.label.clone()
                        },
                        format!("{}…{}", &e.fingerprint[..6], &e.fingerprint[28..]),
                    )
                })
                .filter(|(fp, label, _)| {
                    query.is_empty()
                        || label.to_lowercase().contains(&query)
                        || fp.to_lowercase().contains(&query)
                })
                .collect()
        })
        .unwrap_or_default();
    if filtered.is_empty() && pub_entries.is_empty() {
        list = list.child(
            div()
                .text_size(px(10.0))
                .text_color(rgb_h(TEXT_FAINT))
                .child(tr("browse_not_found")),
        );
    }
    for (fp, label, fp_short) in pub_entries {
        list = list.child(
            v_flex()
                .w_full()
                .gap(px(6.0))
                .p(px(9.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(tint(TEXT_FAINT, 0.25))
                .bg(gpui::black().opacity(0.15))
                .child(
                    h_flex()
                        .gap(px(8.0))
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(11.0))
                                .text_color(rgb_h(TEXT))
                                .truncate()
                                .child(trf("keys_foreign_row", &[&(label).to_string()])),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .font_family(auraarc_ui::theme::MONO_FONT)
                                .text_color(rgb_h(TEXT_FAINT))
                                .truncate()
                                .child(fp_short),
                        ),
                )
                .child(
                    h_flex().gap(px(8.0)).child(
                        gpui_component::button::Button::new(SharedString::from(format!(
                            "pub-remove-{fp}"
                        )))
                        .label(tr("act_remove"))
                        .small()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(vault) = this.keystore.clone() {
                                let mut vault = vault;
                                vault.remove_entry(&fp);
                                this.keystore = Some(vault);
                                let _ = this.keystore_persist();
                                cx.notify();
                            }
                        })),
                    ),
                ),
        );
    }
    for (index, key) in filtered.into_iter().enumerate() {
        let key = key.clone();
        let key2 = key.clone();
        let key3 = key.clone();
        let key4 = key.clone();
        let key5 = key.clone();
        let is_active = active.as_deref() == Some(key.as_str());
        let label = this.kem_key_label(&key);
        let fp = this.kem_key_fingerprint(&key);
        let archives = this.kem_key_archives_count(&key);
        let rename_input = this
            .key_rename
            .as_ref()
            .and_then(|(path, input)| (path.as_str() == key.as_str()).then(|| input.clone()));
        let renaming = rename_input.is_some();
        // левая часть строки: имя (или инлайн-поле переименования) + мета
        let name_part = if let Some(input) = rename_input {
            h_flex()
                .gap(px(6.0))
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .max_w(px(280.0))
                        .child(Input::new(&input).small()),
                )
                .child(
                    Button::new(SharedString::from(format!("kem-rename-ok-{index}")))
                        .label(tr("btn_ok"))
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.commit_kem_key_rename(cx);
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("kem-rename-no-{index}")))
                        .label(tr("btn_cancel"))
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_kem_key_rename(cx);
                        })),
                )
        } else {
            h_flex()
                .gap(px(8.0))
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(11.0))
                        .text_color(if is_active {
                            rgb_h(ACCENT)
                        } else {
                            rgb_h(TEXT)
                        })
                        .truncate()
                        .child(if is_active {
                            format!("● {label}")
                        } else {
                            format!("○ {label}")
                        }),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_family(auraarc_ui::theme::MONO_FONT)
                        .text_color(rgb_h(TEXT_FAINT))
                        .truncate()
                        .child(match fp {
                            Some(fp) => format!("{}…{}", &fp[..6], &fp[28..]),
                            None => tr("settings_key_file_unavailable").to_string(),
                        }),
                )
                .child(div().text_size(px(10.0)).text_color(rgb_h(TEXT_DIM)).child(
                    if archives > 0 {
                        trf("settings_key_arch_count", &[&(archives).to_string()])
                    } else {
                        String::new()
                    },
                ))
        };
        // Раунд 58 (55), UX-3: каждый ключ — отдельная капсула; активный
        // выделяется рамкой и фоном акцента
        let key4_pub = key4.clone();
        let key4_priv = key4.clone();
        let key_card = v_flex()
            .w_full()
            .gap(px(6.0))
            .p(px(9.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(if is_active {
                tint(ACCENT, 0.8)
            } else {
                tint(TEXT_FAINT, 0.25)
            })
            .bg(if is_active {
                tint(ACCENT, 0.10)
            } else {
                gpui::black().opacity(0.15)
            })
            .child(name_part)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        Button::new(SharedString::from(format!("kem-activate-{index}")))
                            .label(tr("settings_key_activate"))
                            .small()
                            .disabled(is_active || renaming)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.activate_kem_key(&key2, window, cx);
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("kem-rename-{index}")))
                            .label(tr("settings_key_name"))
                            .small()
                            .ghost()
                            .disabled(renaming)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.start_kem_key_rename(&key3, window, cx);
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("kem-export-{index}")))
                            .label(tr("settings_key_export_pub"))
                            .small()
                            .ghost()
                            .disabled(renaming)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.export_kem_pub_flow(&key4_pub, window, cx);
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("kem-export-priv-{index}")))
                            .label(tr("settings_key_export_priv"))
                            .small()
                            .ghost()
                            .disabled(renaming)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.export_kem_priv_flow(&key4_priv, window, cx);
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("kem-remove-{index}")))
                            .label(tr("act_remove"))
                            .small()
                            .ghost()
                            .disabled(renaming)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                // Раунд 58 (53), аудит K-6: подтверждение с числом
                                // затронутых архивов (после убирания ключа его
                                // архивы перестанут открываться — это и есть цель,
                                // но пользователь должен видеть, что происходит)
                                let count = this.kem_key_archives_count(&key5);
                                let key6 = key5.clone();
                                window.open_alert_dialog(cx, move |alert, _window, _cx| {
                                    let keyfile = key6.clone();
                                    alert
                                        .title(tr("settings_key_remove_hint"))
                                        .description(trf(
                                            "keys_remove_confirm",
                                            &[&(count).to_string()],
                                        ))
                                        .ok_text(tr("act_remove"))
                                        .cancel_text(tr("btn_cancel"))
                                        .on_ok(move |_, _, app| {
                                            if let Some(r) =
                                                app.try_global::<crate::state::AppRef>()
                                            {
                                                if let Some(entity) = r.0.upgrade() {
                                                    entity.update(app, |this, cx| {
                                                        this.remove_key_from_container(
                                                            &keyfile, cx,
                                                        );
                                                    });
                                                }
                                            }
                                            true
                                        })
                                });
                            })),
                    ),
            );
        list = list.child(key_card);
    }
    div()
        .v_flex()
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(11.0))
                .text_color(rgb_h(TEXT_DIM))
                .child(tr("keys_manager_title")),
        )
        .child(
            div()
                .max_w(px(320.0))
                .child(Input::new(&this.key_search).small()),
        )
        .child(list)
        .child(auraarc_ui::widgets::hint(tr("keys_manager_hint")))
        .into_any_element()
}
