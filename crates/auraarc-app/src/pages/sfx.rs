//! Страница «SFX-установщик»: конфигурация и сборка установщика.

use gpui::{
    div, px, AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants},
    h_flex,
    input::Input,
    scroll::ScrollableElement,
    select::Select,
    slider::{Slider, SliderValue},
    switch::Switch,
    v_flex, Disableable, IconName, Sizable, StyledExt as _,
};

use crate::state::{sfx_is_real_dir, sfx_is_reparse, AuraApp};
use auraarc_core::aura::CompressMethod;
use auraarc_ui::fmt::fmt_size;
use auraarc_ui::i18n::{tr, trf};
use auraarc_ui::theme::{rgb_h, tint, ACCENT, BAD, LABEL_W, TEXT_DIM, TEXT_FAINT};
use auraarc_ui::widgets::{file_badge, glass_panel, page_title, section_title, seg_button};

impl AuraApp {
    pub fn render_sfx(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // Раунд 59 (10.4a): выбранный в Select шаблон применяется здесь —
        // подписка SelectEvent не имеет Window для обновления InputState.
        if let Some(template) = self.sfx_path_template_pending.take() {
            self.sfx_path
                .update(cx, |state, cx| state.set_value(template, window, cx));
        }
        let editing = self.sfx_edit_path.is_some();
        // Правка готового установщика всегда работает со списком файлов.
        let aura_mode = self.sfx_source_mode == "aura" && !editing;
        let sfx_out_value = self.sfx_out.read(cx).value().to_string();
        let stub_name = if self.plain_sfx {
            "auraarc-sfx-lite.exe"
        } else {
            "auraarc-sfx.exe"
        };
        let stub_ok = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(|dir| dir.join(stub_name).is_file()))
            .unwrap_or(false);

        let mut source_rows = v_flex()
            .w_full()
            .gap(px(1.0))
            .overflow_y_scrollbar()
            .max_h(px(260.0));
        if self.sources.is_empty() {
            source_rows = source_rows.child(
                div()
                    .px(px(12.0))
                    .py(px(18.0))
                    .text_size(px(11.0))
                    .text_color(rgb_h(TEXT_FAINT))
                    .child(tr("sfx_add_files_hint")),
            );
        } else {
            let roots = self.sources.clone();
            for (index, path) in roots.into_iter().enumerate() {
                source_rows = source_rows.child(self.render_sfx_source_row(
                    path.clone(),
                    path.clone(),
                    0,
                    Some(index),
                    cx,
                ));
                if sfx_is_real_dir(&path) && self.sfx_expanded_dirs.contains(&path) {
                    let children = self.render_sfx_directory_children(path.clone(), path, 1, cx);
                    source_rows = source_rows.children(children);
                }
            }
        }
        // Раунд 59 (10.4a, дополнение): содержимое готового .aura строками
        // рядом с обычными источниками — по файлу выбираются свойства
        // (ярлык на рабочий стол/в меню «Пуск», запуск, аргументы).
        let mut aura_rows = v_flex()
            .w_full()
            .min_w_0()
            .gap(px(1.0))
            .overflow_y_scrollbar()
            .max_h(px(260.0));
        if aura_mode {
            for entry in self.sfx_aura_entries.clone() {
                aura_rows = aura_rows.child(self.render_sfx_aura_entry_row(entry, cx));
            }
        }
        let aura_entries_empty = self.sfx_aura_entries.is_empty();
        let aura_entries_error = self.sfx_aura_entries_error.clone();
        let sources_panel = glass_panel()
            .w_full()
            .max_w(px(1200.0))
            .v_flex()
            .p(px(12.0))
            .gap(px(10.0))
            .child(
                h_flex()
                    .flex_wrap()
                    .justify_between()
                    .items_center()
                    .gap(px(8.0))
                    .child(section_title(&if aura_mode {
                        tr("sfx_source_aura").to_string()
                    } else {
                        trf("sfx_contents_count", &[&(self.sources.len()).to_string()])
                    }))
                    .child(if aura_mode {
                        h_flex()
                            .gap(px(7.0))
                            .child(
                                Button::new("sfx-pick-aura")
                                    .label(tr("sfx_pick_aura"))
                                    .small()
                                    .icon(IconName::FolderOpen)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.browse_sfx_aura_flow(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("sfx-aura-clear")
                                    .label(tr("act_clear"))
                                    .small()
                                    .danger()
                                    .disabled(self.sfx_aura_path.is_none())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.save_current_sfx_file_properties(cx);
                                        this.sfx_aura_path = None;
                                        this.sfx_aura_info.clear();
                                        this.sfx_aura_entries.clear();
                                        this.sfx_aura_entries_error.clear();
                                        this.sfx_selected_file = None;
                                        this.sfx_file_run_after_install = false;
                                        this.sfx_file_desktop_shortcut = false;
                                        this.sfx_file_startmenu_shortcut = false;
                                        cx.notify();
                                    })),
                            )
                    } else {
                        h_flex()
                            .gap(px(7.0))
                            .child(
                                Button::new("sfx-add")
                                    .label(tr("act_files"))
                                    .small()
                                    .icon(IconName::Plus)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_files_flow(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("sfx-add-folder")
                                    .label(tr("sfx_add_folder_btn"))
                                    .small()
                                    .icon(IconName::FolderClosed)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_folder_flow(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("sfx-clear")
                                    .label(tr("act_clear"))
                                    .small()
                                    .danger()
                                    .disabled(self.sources.is_empty())
                                    .on_click(cx.listener(|this, _, _, cx| this.clear_sources(cx))),
                            )
                    }),
            )
            // Раунд 59 (10.4a): источник payload — файлы/папки или готовый .aura.
            .children((!editing).then(|| {
                h_flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(seg_button(
                        "sfx-source-files",
                        tr("sfx_source_files"),
                        self.sfx_source_mode != "aura",
                        cx.listener(|this, _, _, cx| {
                            this.set_sfx_source_mode("files", cx);
                        }),
                    ))
                    .child(seg_button(
                        "sfx-source-aura",
                        tr("sfx_source_aura"),
                        self.sfx_source_mode == "aura",
                        cx.listener(|this, _, _, cx| {
                            this.set_sfx_source_mode("aura", cx);
                        }),
                    ))
            }))
            .child(if aura_mode {
                // Раунд 59 (10.4a): выбранный готовый .aura и его подпись.
                let label = self
                    .sfx_aura_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| tr("sfx_aura_none").to_string());
                let info = self.sfx_aura_info.clone();
                v_flex()
                    .w_full()
                    .rounded(px(8.0))
                    .border_1()
                    .border_dashed()
                    .border_color(tint(ACCENT, 0.30))
                    .overflow_hidden()
                    .p(px(12.0))
                    .gap(px(8.0))
                    .child(
                        div()
                            .w_full()
                            .text_size(px(11.0))
                            .text_color(rgb_h(TEXT_DIM))
                            .truncate()
                            .child(label),
                    )
                    .children((!info.is_empty()).then(|| {
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb_h(TEXT_FAINT))
                            .child(info)
                    }))
                    // Список — в блоке на всю ширину с обрезкой, как
                    // файловый выше: иначе враппер скролла во flex-колонке
                    // распирается по самому длинному пути и кнопка
                    // «Настроить» уезжает за край (жалоба пользователя).
                    .children(
                        (!aura_entries_empty)
                            .then(|| div().w_full().min_w_0().overflow_hidden().child(aura_rows)),
                    )
                    .children((!aura_entries_error.is_empty()).then(|| {
                        div()
                            .text_size(px(11.0))
                            .text_color(tint(BAD, 0.9))
                            .child(trf(
                                "sfx_contents_unread",
                                &[&(aura_entries_error).to_string()],
                            ))
                    }))
                    .child(
                        h_flex().gap(px(8.0)).items_center().child(
                            Button::new("sfx-aura-refresh")
                                .label(tr("sfx_refresh_list"))
                                .small()
                                .ghost()
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.refresh_sfx_aura_entries(cx)),
                                ),
                        ),
                    )
                    .child(auraarc_ui::widgets::hint(tr("sfx_aura_hint")))
                    .into_any_element()
            } else {
                div()
                    .w_full()
                    .rounded(px(8.0))
                    .border_1()
                    .border_dashed()
                    .border_color(tint(ACCENT, 0.30))
                    .overflow_hidden()
                    .child(source_rows)
                    .into_any_element()
            })
            // Раунд 58 (55), UX-1: список payload показывается ВНУТРИ
            // блока «Содержимое пакета» — там, где пользователь добавляет
            // файлы, а не в отдельной панели внизу
            .children(
                self.sfx_edit_path
                    .is_some()
                    .then(|| payload_edit_content(self, cx)),
            );

        let file_properties_panel = if let Some(path) = self.sfx_selected_file.clone() {
            let file_name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
            glass_panel()
                .w_full()
                .v_flex()
                .p(px(12.0))
                .gap(px(9.0))
                .child(section_title(&trf(
                    "sfx_file_properties_named",
                    &[&(file_name).to_string()],
                )))
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(rgb_h(TEXT_FAINT))
                        .child(path.to_string_lossy().into_owned()),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap(px(12.0))
                        .child(
                            Switch::new("sfx-file-run")
                                .checked(self.sfx_file_run_after_install)
                                .label(tr("sfx_run_after_install"))
                                .on_change(cx.listener(|this, value: &bool, _, cx| {
                                    this.sfx_file_run_after_install = *value;
                                    this.save_current_sfx_file_properties(cx);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Switch::new("sfx-file-desktop")
                                .checked(self.sfx_file_desktop_shortcut)
                                .label(tr("sfx_desktop_shortcut"))
                                .on_change(cx.listener(|this, value: &bool, _, cx| {
                                    this.sfx_file_desktop_shortcut = *value;
                                    this.save_current_sfx_file_properties(cx);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Switch::new("sfx-file-startmenu")
                                .checked(self.sfx_file_startmenu_shortcut)
                                .label(tr("sfx_startmenu_shortcut"))
                                .on_change(cx.listener(|this, value: &bool, _, cx| {
                                    this.sfx_file_startmenu_shortcut = *value;
                                    this.save_current_sfx_file_properties(cx);
                                    cx.notify();
                                })),
                        ),
                )
                .child(field(
                    tr("sfx_shortcut_name_label"),
                    Input::new(&self.sfx_shortcut_name).flex_1(),
                ))
                .child(field(
                    tr("sfx_launch_args_label"),
                    Input::new(&self.sfx_file_args).flex_1(),
                ))
                .child(auraarc_ui::widgets::hint(tr("sfx_file_props_hint")))
        } else {
            glass_panel()
                .w_full()
                .v_flex()
                .p(px(12.0))
                .gap(px(8.0))
                .child(section_title(tr("sfx_file_properties")))
                .child(auraarc_ui::widgets::hint(if aura_mode {
                    tr("sfx_file_props_aura_hint")
                } else {
                    tr("sfx_file_props_files_hint")
                }))
        };
        let mut sources_section = v_flex().w_full().gap(px(10.0)).child(sources_panel);
        if !self.plain_sfx {
            sources_section = sources_section.child(file_properties_panel);
        }

        // Раунд 59 (10.5, уточнение пользователя): размещение payload —
        // только «вшить» или «внешний». Многотомник по определению
        // «первый том внутри, остальные рядом»: отдельной кнопки для
        // этого не нужно — так собирается любая многотомная сборка при
        // вшитом размещении (для готового .aura — из его исходных томов).
        let mut payload_panel = glass_panel()
            .w_full()
            .v_flex()
            .p(px(12.0))
            .gap(px(10.0))
            .child(section_title(tr("sfx_payload_placement")))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(seg_button(
                        "sfx-place-embedded",
                        tr("sfx_place_embedded"),
                        self.sfx_placement == "embedded",
                        cx.listener(|this, _, _, cx| {
                            this.sfx_placement = "embedded".to_string();
                            cx.notify();
                        }),
                    ))
                    .child(seg_button(
                        "sfx-place-external",
                        tr("sfx_place_external"),
                        self.sfx_placement == "external",
                        cx.listener(|this, _, _, cx| {
                            this.sfx_placement = "external".to_string();
                            cx.notify();
                        }),
                    )),
            );
        if !aura_mode {
            // Сборка из файлов: многотомность — отдельный переключатель
            // поверх размещения; размер тома нужен только при нём.
            payload_panel = payload_panel.child(
                Switch::new("sfx-multi-volume")
                    .checked(self.sfx_multi_volume)
                    .label(tr("sfx_multivolume"))
                    .on_change(cx.listener(|this, value: &bool, _, cx| {
                        this.sfx_multi_volume = *value;
                        cx.notify();
                    })),
            );
            if self.sfx_multi_volume {
                let volume_value = self.sfx_volume_mb.read(cx).value().trim().to_string();
                payload_panel = payload_panel.child(field(
                    tr("sfx_volume_size"),
                    h_flex()
                        .flex_wrap()
                        .gap(px(8.0))
                        .items_center()
                        .child(Input::new(&self.sfx_volume_mb).w(px(120.0)))
                        .child(seg_button(
                            "sfx-vol-cd",
                            tr("sfx_vol_cd"),
                            volume_value == "700",
                            cx.listener(|this, _, window, cx| {
                                this.sfx_volume_mb.update(cx, |state, cx| {
                                    state.set_value("700".to_string(), window, cx)
                                });
                                cx.notify();
                            }),
                        ))
                        .child(seg_button(
                            "sfx-vol-fat32",
                            tr("sfx_vol_fat32"),
                            volume_value == "4000",
                            cx.listener(|this, _, window, cx| {
                                this.sfx_volume_mb.update(cx, |state, cx| {
                                    state.set_value("4000".to_string(), window, cx)
                                });
                                cx.notify();
                            }),
                        )),
                ));
            }
        }
        if aura_mode || self.sfx_multi_volume || self.sfx_placement == "external" {
            payload_panel = payload_panel.child(auraarc_ui::widgets::hint(tr("sfx_vol_hint")));
        }
        let payload_panel = (!editing).then_some(payload_panel);

        let mut parameters_panel = glass_panel()
            .w_full()
            .v_flex()
            .p(px(12.0))
            .gap(px(12.0))
            .child(section_title(if self.plain_sfx {
                tr("sfx_extract_params")
            } else {
                tr("sfx_install_params")
            }))
            .child(field(
                if self.plain_sfx {
                    tr("sfx_window_title_optional")
                } else {
                    tr("sfx_window_title_label")
                },
                Input::new(&self.sfx_title).flex_1(),
            ))
            .child(field(
                if self.plain_sfx {
                    tr("sfx_default_extract_dir")
                } else {
                    tr("sfx_install_dir_label")
                },
                Input::new(&self.sfx_path).flex_1(),
            ))
            // Раунд 59 (10.4a): выпадающий список шаблонов каталога вместо
            // чипов-пресетов; текущий путь можно сохранить как свой шаблон.
            // Кнопка — отдельной строкой под списком: рядом с Select в
            // левой колонке она не влезала и ломала вёрстку.
            .child(field(
                tr("sfx_path_template"),
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.0))
                    .child(
                        Select::new(&self.sfx_path_select)
                            .placeholder(tr("sfx_path_template_placeholder"))
                            .w_full(),
                    )
                    .child(
                        h_flex().justify_end().child(
                            Button::new("sfx-path-template-save")
                                .label(tr("sfx_path_template_save"))
                                .small()
                                .ghost()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save_sfx_path_template(window, cx)
                                })),
                        ),
                    ),
            ))
            .child(auraarc_ui::widgets::hint(if self.plain_sfx {
                tr("sfx_dir_hint_plain")
            } else {
                tr("sfx_dir_hint_full")
            }));

        if !self.plain_sfx {
            parameters_panel = parameters_panel
                .child(field(
                    tr("sfx_begin_prompt_label"),
                    Input::new(&self.sfx_begin).flex_1(),
                ))
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap(px(12.0))
                        .child(
                            Switch::new("autorun")
                                .checked(self.auto_start)
                                .label(tr("sfx_auto_start"))
                                .on_change(cx.listener(|this, value: &bool, _, cx| {
                                    this.auto_start = *value;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Switch::new("run-wait")
                                .checked(self.run_wait)
                                .label(tr("sfx_run_wait"))
                                .on_change(cx.listener(|this, value: &bool, _, cx| {
                                    this.run_wait = *value;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Switch::new("silent")
                                .checked(self.silent)
                                .label(tr("sfx_silent_install"))
                                .on_change(cx.listener(|this, value: &bool, _, cx| {
                                    this.silent = *value;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    Switch::new("elevation")
                        .checked(self.elevation)
                        .label(tr("sfx_elevation"))
                        .on_change(cx.listener(|this, value: &bool, _, cx| {
                            this.elevation = *value;
                            cx.notify();
                        })),
                )
                .child(
                    Switch::new("uninstall")
                        .checked(self.uninstall)
                        .label(tr("sfx_create_uninstaller"))
                        .on_change(cx.listener(|this, value: &bool, _, cx| {
                            this.uninstall = *value;
                            cx.notify();
                        })),
                )
                .child(field(
                    tr("sfx_readme_label"),
                    h_flex()
                        .w_full()
                        .gap(px(8.0))
                        .child(Input::new(&self.sfx_readme).flex_1().cleanable(true))
                        .child(
                            Button::new("browse-sfx-readme")
                                .label(tr("btn_browse"))
                                .small()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.browse_sfx_readme_flow(window, cx)
                                })),
                        ),
                ))
                .child(field(
                    tr("sfx_finish_message_label"),
                    Input::new(&self.sfx_fin).flex_1(),
                ))
                .child(auraarc_ui::widgets::hint(tr("sfx_readme_hint")));
        }

        let mut protection_panel = glass_panel()
            .w_full()
            .v_flex()
            .p(px(12.0))
            .gap(px(10.0))
            .child(section_title(if self.plain_sfx {
                tr("sfx_extract_protection")
            } else {
                tr("sfx_protection_licensing")
            }))
            .child(field(
                tr("sfx_payload_password_label"),
                Input::new(&self.sfx_pw).mask_toggle().flex_1(),
            ))
            .child(auraarc_ui::widgets::hint(if self.plain_sfx {
                tr("sfx_password_hint_plain")
            } else {
                tr("sfx_password_hint_full")
            }));

        if !self.plain_sfx {
            protection_panel = protection_panel
                .child(field(
                    tr("sfx_license_keys_label"),
                    Input::new(&self.sfx_keys).flex_1(),
                ))
                .child(auraarc_ui::widgets::hint(tr("sfx_license_keys_hint")))
                .child(field(
                    "EULA (.txt/.rtf):",
                    h_flex()
                        .w_full()
                        .gap(px(8.0))
                        .child(Input::new(&self.sfx_license).flex_1().cleanable(true))
                        .child(
                            Button::new("browse-sfx-license")
                                .label(tr("btn_browse"))
                                .small()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.browse_sfx_license_flow(window, cx)
                                })),
                        ),
                ));
        }

        // Раунд 69: подписчик SFX-установщика (None / Software RSA / PKCS#11).
        let signer_panel = glass_panel()
            .w_full()
            .v_flex()
            .p(px(12.0))
            .gap(px(10.0))
            .child(section_title(tr("sfx_signing_title")))
            .child(field(
                tr("sfx_signer_label"),
                h_flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .items_center()
                    .child(
                        seg_button(
                            "sfx-signer-none",
                            tr("sfx_signer_none"),
                            self.sfx_signer_mode == "none",
                            cx.listener(|this, _, _, cx| {
                                this.sfx_signer_mode = "none".to_string();
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        seg_button(
                            "sfx-signer-software",
                            tr("sfx_signer_software"),
                            self.sfx_signer_mode == "software",
                            cx.listener(|this, _, _, cx| {
                                this.sfx_signer_mode = "software".to_string();
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        seg_button(
                            "sfx-signer-pkcs11",
                            tr("sfx_signer_pkcs11"),
                            self.sfx_signer_mode == "pkcs11",
                            cx.listener(|this, _, _, cx| {
                                this.sfx_signer_mode = "pkcs11".to_string();
                                cx.notify();
                            }),
                        ),
                    ),
            ))
            .children(
                (self.sfx_signer_mode == "software").then(|| {
                        v_flex()
                            .gap(px(8.0))
                            .child(field(
                                tr("sfx_signer_cn_label"),
                                Input::new(&self.sfx_signer_cn).flex_1(),
                            ))
                            .child(field(
                                tr("sfx_signer_alg_label"),
                                h_flex()
                                    .flex_wrap()
                                    .gap(px(6.0))
                                    .child(seg_button(
                                        "sfx-alg-rsa-pkcs1-sha256",
                                        "RSA PKCS#1 SHA-256",
                                        self.sfx_signer_alg == "RsaPkcs1Sha256",
                                        cx.listener(|this, _, _, cx| {
                                            this.sfx_signer_alg = "RsaPkcs1Sha256".to_string();
                                            cx.notify();
                                        }),
                                    ))
                                    .child(seg_button(
                                        "sfx-alg-rsa-pss-sha256",
                                        "RSA PSS SHA-256",
                                        self.sfx_signer_alg == "RsaPssSha256",
                                        cx.listener(|this, _, _, cx| {
                                            this.sfx_signer_alg = "RsaPssSha256".to_string();
                                            cx.notify();
                                        }),
                                    ))
                                    .child(seg_button(
                                        "sfx-alg-rsa-pkcs1-sha384",
                                        "RSA PKCS#1 SHA-384",
                                        self.sfx_signer_alg == "RsaPkcs1Sha384",
                                        cx.listener(|this, _, _, cx| {
                                            this.sfx_signer_alg = "RsaPkcs1Sha384".to_string();
                                            cx.notify();
                                        }),
                                    ))
                                    .child(seg_button(
                                        "sfx-alg-rsa-pss-sha384",
                                        "RSA PSS SHA-384",
                                        self.sfx_signer_alg == "RsaPssSha384",
                                        cx.listener(|this, _, _, cx| {
                                            this.sfx_signer_alg = "RsaPssSha384".to_string();
                                            cx.notify();
                                        }),
                                    ))
                                    .child(seg_button(
                                        "sfx-alg-rsa-pkcs1-sha512",
                                        "RSA PKCS#1 SHA-512",
                                        self.sfx_signer_alg == "RsaPkcs1Sha512",
                                        cx.listener(|this, _, _, cx| {
                                            this.sfx_signer_alg = "RsaPkcs1Sha512".to_string();
                                            cx.notify();
                                        }),
                                    ))
                                    .child(seg_button(
                                        "sfx-alg-rsa-pss-sha512",
                                        "RSA PSS SHA-512",
                                        self.sfx_signer_alg == "RsaPssSha512",
                                        cx.listener(|this, _, _, cx| {
                                            this.sfx_signer_alg = "RsaPssSha512".to_string();
                                            cx.notify();
                                        }),
                                    )),
                            ))
                            .child(
                                h_flex().gap(px(6.0))
                                    .child(
                                        Button::new("sfx-signer-generate")
                                            .label(tr("sfx_signer_generate"))
                                            .small()
                                            .ghost()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.generate_sfx_signer(window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("sfx-signer-import")
                                            .label(tr("sfx_signer_import"))
                                            .small()
                                            .ghost()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.import_sfx_signer(window, cx);
                                            })),
                                    ),
                            )
                    }),
            )
            .children(
                (self.sfx_signer_mode == "pkcs11").then(|| {
                        v_flex()
                            .gap(px(8.0))
                            .child(field(
                                tr("sfx_signer_pkcs11_lib"),
                                h_flex()
                                    .w_full()
                                    .gap(px(8.0))
                                    .child(Input::new(&self.sfx_signer_pkcs11_lib).flex_1().cleanable(true))
                                    .child(
                                        Button::new("sfx-pkcs11-browse-lib")
                                            .label(tr("btn_browse"))
                                            .small()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.browse_sfx_pkcs11_lib(window, cx);
                                            })),
                                    ),
                            ))
                            .child(field(
                                tr("sfx_signer_pkcs11_slot"),
                                Input::new(&self.sfx_signer_pkcs11_slot).flex_1(),
                            ))
                            .child(field(
                                tr("sfx_signer_pkcs11_pin"),
                                Input::new(&self.sfx_signer_pkcs11_pin).mask_toggle().flex_1(),
                            ))
                            .child(field(
                                tr("sfx_signer_cert_fp"),
                                Input::new(&self.sfx_signer_cert_fp).flex_1(),
                            ))
                    }),
            );

        let mut right_column = v_flex()
            .flex_1()
            .min_w(px(360.0))
            .gap(px(12.0))
            .child(protection_panel)
            .child(signer_panel);

        // Раунд 58 (54), аудит K-12: свой слайдер SFX — фиксированная
        // шкала .aura 0–22 (общий зажимался форматом страницы «Создать»)
        let level_num = self.sfx_level.read(cx).value().start();
        let level = (level_num.round() as u32).min(22);
        let compression_panel = glass_panel()
            .w_full()
            .v_flex()
            .p(px(12.0))
            .gap(px(10.0))
            .child(section_title(tr("sfx_payload_compression")))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(10.0))
                    .child(div().flex_1().min_w_0().child(Slider::new(&self.sfx_level)))
                    .child(
                        div()
                            .flex_none()
                            .font_family(auraarc_ui::theme::MONO_FONT)
                            .w(px(26.0))
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_align(gpui::TextAlign::Right)
                            .text_color(rgb_h(ACCENT))
                            .child(format!("{level}")),
                    ),
            )
            .child(
                h_flex().flex_wrap().gap(px(5.0)).children(
                    [
                        ("sfx-prof-speed", tr("prof_speed"), 3u32),
                        ("sfx-prof-bal", tr("prof_balance"), 9u32),
                        ("sfx-prof-max", tr("prof_maximum"), 22u32),
                    ]
                    .into_iter()
                    .map(|(id, label, value)| {
                        seg_button(
                            id,
                            label,
                            self.sfx_level_value == value,
                            cx.listener(move |this, _, window, cx| {
                                this.compress_method = CompressMethod::Hybr;
                                this.sfx_level_value = value;
                                this.sfx_level.update(cx, |slider, cx| {
                                    slider.set_value(SliderValue::Single(value as f32), window, cx);
                                });
                                cx.notify();
                            }),
                        )
                    }),
                ),
            )
            .child(auraarc_ui::widgets::hint(tr("sfx_compression_hint")));

        if !self.plain_sfx {
            let appearance_panel = glass_panel()
                .w_full()
                .v_flex()
                .p(px(12.0))
                .gap(px(10.0))
                .child(section_title(tr("sfx_appearance_icon_module")))
                .child(field(
                    tr("sfx_card_background"),
                    h_flex()
                        .w_full()
                        .gap(px(8.0))
                        .child(Input::new(&self.sfx_image).flex_1().cleanable(true))
                        .child(
                            Button::new("browse-sfx-image")
                                .label(tr("btn_browse"))
                                .small()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.browse_sfx_image_flow(window, cx)
                                })),
                        ),
                ))
                .child(field(
                    tr("sfx_icon_label"),
                    h_flex()
                        .w_full()
                        .gap(px(8.0))
                        .child(Input::new(&self.sfx_ico).flex_1().cleanable(true))
                        .child(
                            Button::new("browse-sfx-ico")
                                .label(tr("btn_browse"))
                                .small()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.browse_sfx_ico_flow(window, cx)
                                })),
                        ),
                ))
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(seg_button(
                            "sfx-mod-glass",
                            "AuraArc Glass",
                            self.sfx_module == "glass",
                            cx.listener(|this, _, _, cx| this.set_sfx_module("glass", cx)),
                        ))
                        .child(seg_button(
                            "sfx-mod-classic",
                            tr("sfx_module_classic"),
                            self.sfx_module == "classic",
                            cx.listener(|this, _, _, cx| this.set_sfx_module("classic", cx)),
                        )),
                )
                .child(auraarc_ui::widgets::hint(tr("sfx_module_hint")));
            right_column = right_column.child(appearance_panel);
        }

        let mut output_panel = glass_panel()
            .w_full()
            .v_flex()
            .p(px(12.0))
            .gap(px(9.0))
            .child(section_title(if self.plain_sfx {
                tr("sfx_out_lite_label")
            } else {
                tr("sfx_out_installer_label")
            }))
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap(px(8.0))
                    .items_center()
                    .child(Input::new(&self.sfx_out).flex_1().cleanable(true))
                    .child(
                        Button::new("browse-sfx-out")
                            .label(tr("btn_browse"))
                            .small()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.browse_sfx_out_flow(window, cx)
                            })),
                    ),
            );
        if !stub_ok {
            output_panel = output_panel.child(
                div()
                    .text_size(px(11.0))
                    .text_color(tint(BAD, 0.9))
                    .child(trf("sfx_stub_not_found", &[&(stub_name).to_string()])),
            );
        }

        // Раунд 58 (51): режим правки готового установщика
        let source_ready = if aura_mode {
            self.sfx_aura_path.is_some()
        } else {
            !self.sources.is_empty()
        };
        let build_button = Button::new("do-build-sfx")
            .label(if editing {
                tr("sfx_update_installer")
            } else if self.plain_sfx {
                tr("sfx_build_lite")
            } else {
                tr("sfx_build_installer")
            })
            .primary()
            .large()
            .disabled(if editing {
                false
            } else {
                !source_ready || sfx_out_value.trim().is_empty() || !stub_ok
            })
            .on_click(cx.listener(|this, _, window, cx| {
                if this.sfx_edit_path.is_some() {
                    this.start_update_sfx(cx);
                } else {
                    this.start_build_sfx(window, cx);
                }
            }));
        let edit_buttons = h_flex().gap(px(8.0)).child(
            Button::new("do-edit-sfx")
                .label(tr("sfx_edit_ready"))
                .ghost()
                .on_click(cx.listener(|this, _, window, cx| this.edit_sfx_flow(window, cx))),
        );

        v_flex()
            .id("page-sfx")
            .size_full()
            .items_center()
            .overflow_y_scrollbar()
            .p(px(16.0))
            .gap(px(14.0))
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(1200.0))
                    .gap(px(14.0))
                    .child(page_title(
                        if self.plain_sfx {
                            "Lite SFX"
                        } else {
                            tr("sfx_page_title")
                        },
                        tr("sfx_page_subtitle"),
                    ))
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .justify_between()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                h_flex()
                                    .flex_wrap()
                                    .gap(px(6.0))
                                    .child(seg_button(
                                        "sfx-mode-full",
                                        tr("sfx_full_installer"),
                                        !self.plain_sfx,
                                        cx.listener(|this, _, _, cx| this.set_plain_sfx(false, cx)),
                                    ))
                                    .child(seg_button(
                                        "sfx-mode-lite",
                                        tr("sfx_lite_mode"),
                                        self.plain_sfx,
                                        cx.listener(|this, _, _, cx| this.set_plain_sfx(true, cx)),
                                    )),
                            )
                            .child(
                                Button::new("sfx-reset-fields")
                                    .label(tr("sfx_reset_fields"))
                                    .small()
                                    .ghost()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        reset_sfx_fields(this, window, cx);
                                    })),
                            ),
                    )
                    .child(sources_section)
                    .children(payload_panel)
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .items_start()
                            .gap(px(12.0))
                            .child(v_flex().flex_1().min_w(px(360.0)).child(parameters_panel))
                            .child(right_column),
                    )
                    // Готовый .aura не перепаковывается — уровень сжатия не нужен.
                    .children((!aura_mode).then_some(compression_panel))
                    .child(output_panel)
                    // Раунд 58 (51): правка готового установщика — баннер
                    // режима + кнопки редактирования/отмены
                    .children(if editing {
                        Some(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(tint(ACCENT, 0.9))
                                        .truncate()
                                        .child(trf(
                                            "sfx_edit_ready_banner",
                                            &[&(self
                                                .sfx_edit_path
                                                .as_ref()
                                                .map(|p| p.display().to_string())
                                                .unwrap_or_default())
                                            .to_string()],
                                        )),
                                )
                                .child(
                                    Button::new("do-cancel-sfx-edit")
                                        .label(tr("sfx_cancel_edit"))
                                        .ghost()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_sfx_edit(cx);
                                        })),
                                ),
                        )
                    } else {
                        None
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .justify_end()
                            .gap(px(8.0))
                            .child(edit_buttons)
                            .child(build_button),
                    ),
            )
            .into_any_element()
    }

    /// Раунд 59 (10.4a, дополнение): строка содержимого готового .aura —
    /// путь записи, размер и кнопка свойств файла (ярлык/запуск), как у
    /// обычных источников выше.
    fn render_sfx_aura_entry_row(
        &mut self,
        entry: crate::state::SfxAuraEntryInfo,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected =
            self.sfx_selected_file.as_ref() == Some(&std::path::PathBuf::from(&entry.rel_path));
        let label = entry.rel_path.clone();
        let size = if entry.is_dir {
            tr("create_folder_suffix").to_string()
        } else {
            fmt_size(entry.size)
        };
        let mut row = h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap(px(7.0))
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .bg(if selected {
                tint(ACCENT, 0.12)
            } else {
                tint(ACCENT, 0.075)
            })
            .hover(|style| style.bg(tint(ACCENT, 0.075)));
        if entry.is_dir {
            row = row.child(
                Button::new(SharedString::from(format!(
                    "sfx-aura-dir-{}",
                    entry.rel_path
                )))
                .small()
                .disabled(true)
                .icon(IconName::FolderClosed),
            );
        } else {
            row = row.child(file_badge(&label, false));
        }
        row = row
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.0))
                    .text_color(rgb_h(TEXT_DIM))
                    .truncate()
                    .child(label),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(9.0))
                    .text_color(rgb_h(TEXT_FAINT))
                    .child(size),
            );
        if !entry.is_dir && !self.plain_sfx {
            let entry_path = std::path::PathBuf::from(entry.rel_path.clone());
            row = row.child(
                Button::new(SharedString::from(format!(
                    "sfx-aura-props-{}",
                    entry.rel_path
                )))
                .label(if selected {
                    tr("act_properties")
                } else {
                    tr("sfx_configure")
                })
                .small()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_sfx_file(entry_path.clone(), window, cx)
                })),
            );
        }
        row.into_any_element()
    }

    fn render_sfx_source_row(
        &mut self,
        path: std::path::PathBuf,
        root: std::path::PathBuf,
        depth: usize,
        remove_index: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_dir = sfx_is_real_dir(&path);
        let expanded = self.sfx_expanded_dirs.contains(&path);
        let selected = self.sfx_selected_file.as_ref() == Some(&path);
        let label = if depth == 0 {
            path.to_string_lossy().into_owned()
        } else {
            path.strip_prefix(&root)
                .map(|relative| relative.to_string_lossy().into_owned())
                .unwrap_or_else(|_| {
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default()
                })
        };
        let size = if is_dir {
            self.sfx_dir_children
                .get(&path)
                .map(|children| trf("sfx_folder_items", &[&(children.len()).to_string()]))
                .unwrap_or_else(|| tr("create_folder_suffix").to_string())
        } else {
            std::fs::metadata(&path)
                .map(|metadata| fmt_size(metadata.len()))
                .unwrap_or_else(|_| "—".to_string())
        };

        let mut row = h_flex()
            .w_full()
            .items_center()
            .gap(px(7.0))
            .px(px(8.0 + depth as f32 * 14.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .bg(if selected {
                tint(ACCENT, 0.12)
            } else {
                tint(ACCENT, 0.015)
            })
            .hover(|style| style.bg(tint(ACCENT, 0.075)));

        if is_dir {
            let toggle_path = path.clone();
            row = row.child(
                Button::new(SharedString::from(format!("sfx-expand-{}", path.display())))
                    .small()
                    .icon(if expanded {
                        IconName::FolderOpen
                    } else {
                        IconName::FolderClosed
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.toggle_sfx_directory(toggle_path.clone(), window, cx)
                    })),
            );
        } else {
            row = row.child(file_badge(&label, false));
        }
        row = row
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.0))
                    .text_color(rgb_h(TEXT_DIM))
                    .truncate()
                    .child(label),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(9.0))
                    .text_color(rgb_h(TEXT_FAINT))
                    .child(size),
            );

        if !is_dir && !sfx_is_reparse(&path) && !self.plain_sfx {
            let selected_path = path.clone();
            row = row.child(
                Button::new(SharedString::from(format!(
                    "sfx-properties-{}",
                    path.display()
                )))
                .label(if selected {
                    tr("act_properties")
                } else {
                    tr("sfx_configure")
                })
                .small()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_sfx_file(selected_path.clone(), window, cx)
                })),
            );
        }

        if let Some(index) = remove_index {
            row = row.child(
                Button::new(SharedString::from(format!("sfx-remove-{index}")))
                    .small()
                    .danger()
                    .icon(IconName::Close)
                    .on_click(cx.listener(move |this, _, _, cx| this.remove_source(index, cx))),
            );
        }
        row.into_any_element()
    }

    fn render_sfx_directory_children(
        &mut self,
        directory: std::path::PathBuf,
        root: std::path::PathBuf,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let children = self
            .sfx_dir_children
            .get(&directory)
            .cloned()
            .unwrap_or_default();
        let mut rows = Vec::new();
        for child in children {
            let is_dir = sfx_is_real_dir(&child);
            rows.push(self.render_sfx_source_row(child.clone(), root.clone(), depth, None, cx));
            if is_dir && self.sfx_expanded_dirs.contains(&child) {
                rows.extend(self.render_sfx_directory_children(child, root.clone(), depth + 1, cx));
            }
        }
        rows
    }
}

fn reset_sfx_fields(this: &mut AuraApp, window: &mut gpui::Window, cx: &mut Context<AuraApp>) {
    this.sfx_title.update(cx, |state, cx| {
        state.set_value(tr("sfx_default_title").to_string(), window, cx)
    });
    this.sfx_begin.update(cx, |state, cx| {
        state.set_value(tr("sfx_default_begin_prompt").to_string(), window, cx)
    });
    this.sfx_path.update(cx, |state, cx| {
        state.set_value("%LocalAppData%\\AuraArc*".to_string(), window, cx)
    });
    this.sfx_file_args
        .update(cx, |state, cx| state.set_value(String::new(), window, cx));
    this.sfx_shortcut_name
        .update(cx, |state, cx| state.set_value(String::new(), window, cx));
    this.sfx_selected_file = None;
    this.sfx_file_properties.clear();
    this.sfx_file_run_after_install = false;
    this.sfx_file_desktop_shortcut = false;
    this.sfx_file_startmenu_shortcut = false;
    this.sfx_fin
        .update(cx, |state, cx| state.set_value(String::new(), window, cx));
    this.sfx_out
        .update(cx, |state, cx| state.set_value(String::new(), window, cx));
    this.sfx_image
        .update(cx, |state, cx| state.set_value(String::new(), window, cx));
    this.sfx_ico
        .update(cx, |state, cx| state.set_value(String::new(), window, cx));
    this.sfx_readme
        .update(cx, |state, cx| state.set_value(String::new(), window, cx));
    this.sfx_license
        .update(cx, |state, cx| state.set_value(String::new(), window, cx));
    this.sfx_pw
        .update(cx, |state, cx| state.set_value(String::new(), window, cx));
    this.sfx_keys
        .update(cx, |state, cx| state.set_value(String::new(), window, cx));
    this.run_wait = true;
    this.auto_start = true;
    this.silent = false;
    this.elevation = false;
    // Раунд 59 (10.4a/10.5): источник, размещение и многотомность — к основному виду.
    this.sfx_source_mode = "files".to_string();
    this.sfx_aura_path = None;
    this.sfx_aura_info.clear();
    this.sfx_aura_entries.clear();
    this.sfx_aura_entries_error.clear();
    this.sfx_placement = "embedded".to_string();
    this.sfx_multi_volume = false;
    this.sfx_path_template_pending = None;
    this.sfx_volume_mb.update(cx, |state, cx| {
        state.set_value("4000".to_string(), window, cx)
    });
    this.set_plain_sfx(false, cx);
    this.set_sfx_module("glass", cx);
}

fn field(label: &str, control: impl IntoElement) -> impl IntoElement {
    h_flex()
        .gap(px(12.0))
        .items_center()
        .child(
            div()
                .w(px(LABEL_W))
                .text_size(px(13.0))
                .text_color(rgb_h(TEXT_DIM))
                .child(label.to_string()),
        )
        .child(control)
}

/// Раунд 58 (53): панель правки содержимого готового установщика —
/// список записей payload, замена/удаление по кнопке, добавление файлов.
fn payload_edit_content(this: &mut AuraApp, cx: &mut Context<AuraApp>) -> gpui::AnyElement {
    v_flex()
        .w_full()
        .border_t_1()
        .border_color(tint(ACCENT, 0.25))
        .pt(px(9.0))
        .gap(px(8.0))
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(section_title(tr("sfx_installer_contents")))
                .child(
                    Button::new("sfx-payload-add")
                        .label(tr("sfx_add_files_edit"))
                        .small()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.sfx_pick_add(window, cx);
                        })),
                ),
        )
        .children(std::iter::once({
            let mut list = v_flex().gap(px(2.0));
            for (name, size) in this.sfx_payload_files.clone() {
                let replaced = this.sfx_replace.iter().any(|(n, _)| n == &name);
                let removed = this.sfx_remove.contains(&name);
                let pending = if replaced {
                    tr("sfx_mark_replaced")
                } else if removed {
                    tr("sfx_mark_deleted")
                } else {
                    ""
                };
                let name2 = name.clone();
                let name3 = name.clone();
                let name4 = name.clone();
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
                                .font_family(auraarc_ui::theme::MONO_FONT)
                                .text_color(if removed {
                                    rgb_h(TEXT_FAINT)
                                } else if replaced {
                                    tint(ACCENT, 0.9)
                                } else {
                                    rgb_h(TEXT_DIM)
                                })
                                .truncate()
                                .child(if pending.is_empty() {
                                    name.clone()
                                } else {
                                    format!("{name}  {pending}")
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(rgb_h(TEXT_FAINT))
                                .child(fmt_size(size)),
                        )
                        .child(
                            Button::new(SharedString::from(format!("sfx-repl-{name}")))
                                .label(if replaced {
                                    tr("sfx_undo_mark")
                                } else {
                                    tr("sfx_replace_file")
                                })
                                .small()
                                .ghost()
                                .disabled(removed)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if replaced {
                                        this.sfx_clear_edit_for(&name2, cx);
                                    } else {
                                        this.sfx_pick_replace(name3.clone(), window, cx);
                                    }
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("sfx-del-{name}")))
                                .label(if removed {
                                    tr("sfx_restore_mark")
                                } else {
                                    tr("act_delete")
                                })
                                .small()
                                .ghost()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.sfx_toggle_remove(name4.clone(), cx);
                                })),
                        ),
                );
            }
            // отложенные добавления
            for p in this.sfx_add.clone() {
                let bn = std::path::Path::new(&p)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let pn = bn.clone();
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
                                .font_family(auraarc_ui::theme::MONO_FONT)
                                .text_color(tint(ACCENT, 0.9))
                                .truncate()
                                .child(trf("sfx_mark_added", &[&(bn).to_string()])),
                        )
                        .child(
                            Button::new(SharedString::from(format!("sfx-unadd-{bn}")))
                                .label(tr("sfx_undo_mark"))
                                .small()
                                .ghost()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.sfx_clear_edit_for(&pn, cx);
                                })),
                        ),
                );
            }
            list
        }))
        .child(auraarc_ui::widgets::hint(tr("sfx_edit_hint")))
        .into_any_element()
}
