//! Страница «Создать архив»: источники, формат, сжатие, путь и пароль.

use gpui::{
    div, px, AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled,
};
use gpui_component::{
    button::{Button, ButtonVariants},
    h_flex,
    input::Input,
    scroll::ScrollableElement,
    slider::{Slider, SliderValue},
    switch::Switch,
    v_flex, Disableable, Icon, IconName, Sizable, StyledExt as _,
};

use crate::state::AuraApp;
use auraarc_core::aura::CompressMethod;
use auraarc_ui::fmt::{fmt_size, level_name};
use auraarc_ui::i18n::{tr, trf};
use auraarc_ui::theme::{glass, rgb_h, tint, ACCENT, BAD, LINE, MUTED, SIDE, SUB, TEXT_DIM};
use auraarc_ui::widgets::{file_badge, glass_panel, hint, page_title, section_title, seg_button};

/// Человекочитаемый размер тома: «512 МиБ» / «1,25 ГиБ».
fn vol_name(mib: u64) -> String {
    if mib >= 1024 && !mib.is_multiple_of(1024) {
        trf("create_vol_gib2", &[&format!("{:.2}", mib as f64 / 1024.0)]).replace('.', ",")
    } else if mib >= 1024 {
        trf("create_vol_gib", &[&(mib / 1024).to_string()])
    } else {
        trf("create_vol_mib", &[&(mib).to_string()])
    }
}

impl AuraApp {
    pub fn render_create(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let out_value = self.out.read(cx).value().to_string();
        let level_value = self.level.read(cx).value();
        let level_num = match level_value {
            SliderValue::Single(value) => value,
            _ => self.level_value as f32,
        };

        let mut sources_list = v_flex()
            .id("sources-list")
            .w_full()
            .gap(px(1.0))
            .overflow_y_scrollbar()
            .max_h(px(180.0));
        if self.sources.is_empty() {
            sources_list = sources_list.child(
                v_flex()
                    .w_full()
                    .min_h(px(106.0))
                    .items_center()
                    .justify_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb_h(SUB))
                            .child(tr("create_drop_title")),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(rgb_h(MUTED))
                            .child(tr("create_drop_hint")),
                    ),
            );
        } else {
            for path in self.sources.iter() {
                let name = path.to_string_lossy().to_string();
                let is_dir = path.is_dir();
                let size = if is_dir {
                    tr("create_folder_suffix").to_string()
                } else {
                    std::fs::metadata(path)
                        .map(|metadata| fmt_size(metadata.len()))
                        .unwrap_or_else(|_| "—".to_string())
                };
                sources_list = sources_list.child(source_row(name, is_dir, size));
            }
        }

        let sources_panel = glass_panel()
            .w_full()
            .v_flex()
            .p(px(12.0))
            .gap(px(10.0))
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .items_center()
                    .gap(px(8.0))
                    .child(section_title(&trf(
                        "create_sources_count",
                        &[&(self.sources.len()).to_string()],
                    )))
                    .child(
                        h_flex()
                            .gap(px(7.0))
                            .child(
                                Button::new("add-files")
                                    .label(tr("act_files"))
                                    .small()
                                    .icon(IconName::Plus)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_files_flow(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("add-folder")
                                    .label(tr("act_folder"))
                                    .small()
                                    .icon(IconName::FolderClosed)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_folder_flow(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("clear-src")
                                    .label(tr("act_clear"))
                                    .small()
                                    .danger()
                                    .disabled(self.sources.is_empty())
                                    .on_click(cx.listener(|this, _, _, cx| this.clear_sources(cx))),
                            ),
                    ),
            )
            .child(
                div()
                    .id("create-drop-zone")
                    .w_full()
                    .rounded(px(8.0))
                    .bg(glass(0.025))
                    .border_1()
                    .border_dashed()
                    .border_color(tint(ACCENT, 0.30))
                    .overflow_hidden()
                    .child(sources_list),
            );

        let format_panel = self.render_format_panel(cx, level_num);
        let save_panel = self.render_save_panel(cx, &out_value);
        let target = if out_value.trim().is_empty() {
            trf("create_archive_name_tpl", &[&(self.fmt.ext()).to_string()])
        } else {
            out_value.clone()
        };

        v_flex()
            .id("page-create")
            .size_full()
            .items_center()
            .overflow_y_scrollbar()
            .p(px(16.0))
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(1200.0))
                    .gap(px(14.0))
                    .child(page_title(tr("nav_create"), tr("create_subtitle")))
                    .child(sources_panel)
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .items_start()
                            .gap(px(12.0))
                            .child(v_flex().flex_1().min_w(px(340.0)).child(format_panel))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w(px(280.0))
                                    .gap(px(12.0))
                                    .child(save_panel),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .justify_between()
                            .items_center()
                            .gap(px(12.0))
                            .px(px(12.0))
                            .py(px(10.0))
                            .rounded(px(10.0))
                            .bg(rgb_h(SIDE))
                            .border_1()
                            .border_color(rgb_h(LINE))
                            .child(
                                v_flex()
                                    .gap(px(3.0))
                                    .child(section_title(tr("create_total")))
                                    .child(
                                        div()
                                            .font_family(auraarc_ui::theme::MONO_FONT)
                                            .text_size(px(10.0))
                                            .text_color(rgb_h(SUB))
                                            .truncate()
                                            .child(trf(
                                                "create_total_line",
                                                &[
                                                    &(self.sources.len()).to_string(),
                                                    &(target).to_string(),
                                                ],
                                            )),
                                    ),
                            )
                            .child(
                                Button::new("do-create")
                                    .label(tr("nav_create"))
                                    .primary()
                                    .large()
                                    .disabled(
                                        self.sources.is_empty() || out_value.trim().is_empty(),
                                    )
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.start_create(window, cx)
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_format_panel(&self, cx: &mut Context<Self>, level_num: f32) -> Div {
        let level = (level_num.round() as u32).min(auraarc_ui::fmt::max_level_for(self.fmt));
        let mut panel = glass_panel()
            .w_full()
            .v_flex()
            .p(px(12.0))
            .gap(px(12.0))
            .child(section_title(tr("create_format_compression")))
            .child(
                v_flex()
                    .gap(px(7.0))
                    .child(field_label(tr("field_format")))
                    .child(
                        h_flex().flex_wrap().gap(px(6.0)).children(
                            auraarc_ui::fmt::FORMAT_LIST
                                .iter()
                                .map(|(label, ext, format)| {
                                    let ext = *ext;
                                    let format = *format;
                                    let id = SharedString::from(format!(
                                        "fmt-{}",
                                        ext.replace('.', "-")
                                    ));
                                    seg_button(
                                        id,
                                        label,
                                        self.fmt == format,
                                        cx.listener(move |this, _, _, cx| {
                                            this.set_default_format(ext, cx)
                                        }),
                                    )
                                }),
                        ),
                    ),
            )
            // Дизайн-ревью по gpui-kit: один заголовок секции на панель;
            // уровень — подпись поля, текущее значение — вторичным
            // моноширинным текстом справа (без дубля цифры у слайдера),
            // слайдер на всю ширину, пресеты — своей строкой под ним.
            .child(
                v_flex()
                    .gap(px(7.0))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(8.0))
                            .child(field_label(tr("field_compression_level")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family(auraarc_ui::theme::MONO_FONT)
                                    .text_size(px(11.0))
                                    .text_align(gpui::TextAlign::Right)
                                    .text_color(rgb_h(SUB))
                                    .child(format!("{level} · {}", level_name(level))),
                            ),
                    )
                    .child(div().flex_1().min_w_0().child(Slider::new(&self.level)))
                    .child({
                        let mut presets: Vec<(&str, &str, u32, CompressMethod)> = vec![
                            ("prof-speed", tr("prof_speed"), 3, CompressMethod::Hybr),
                            ("prof-bal", tr("prof_balance"), 9, CompressMethod::Hybr),
                        ];
                        if self.fmt == auraarc_core::archives::Format::Aura {
                            presets.push((
                                "prof-max",
                                tr("prof_maximum"),
                                22,
                                CompressMethod::Hybr,
                            ));
                        }
                        h_flex()
                            .flex_wrap()
                            .gap(px(5.0))
                            .children(presets.into_iter().map(|(id, label, value, method)| {
                                let active =
                                    self.level_value == value && self.compress_method == method;
                                seg_button(
                                    id,
                                    label,
                                    active,
                                    cx.listener(move |this, _, window, cx| {
                                        this.compress_method = method;
                                        this.level_value = value;
                                        this.level.update(cx, |slider, cx| {
                                            slider.set_value(
                                                SliderValue::Single(value as f32),
                                                window,
                                                cx,
                                            );
                                        });
                                        if this.settings.default_level != value {
                                            this.settings.default_level = value;
                                            this.settings.save();
                                        }
                                        cx.notify();
                                    }),
                                )
                            }))
                    }),
            );

        if self.fmt == auraarc_core::archives::Format::Aura {
            panel = panel
                .child(
                    v_flex()
                        .gap(px(7.0))
                        .child(field_label(tr("field_method")))
                        .child(
                            h_flex().flex_wrap().gap(px(5.0)).children(
                                [
                                    ("m-hybr", "HYBR", CompressMethod::Hybr),
                                    ("m-auto", tr("lang_auto"), CompressMethod::Auto),
                                    ("m-zstd", "zstd", CompressMethod::Zstd),
                                    ("m-lzma2", "LZMA2", CompressMethod::Lzma2),
                                ]
                                .into_iter()
                                .map(|(id, label, method)| {
                                    seg_button(
                                        id,
                                        label,
                                        self.compress_method == method,
                                        cx.listener(move |this, _, _, cx| {
                                            this.compress_method = method;
                                            cx.notify();
                                        }),
                                    )
                                }),
                            ),
                        )
                        .child(hint(match self.compress_method {
                            CompressMethod::Hybr => tr("create_method_hybr_hint"),
                            CompressMethod::Auto => tr("create_method_auto_hint"),
                            CompressMethod::Zstd => tr("create_method_zstd_hint"),
                            CompressMethod::Lzma2 => tr("create_method_lzma2_hint"),
                        })),
                )
                .child(
                    v_flex()
                        .gap(px(7.0))
                        .child(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .gap(px(10.0))
                                .child(field_label(tr("create_dedup")))
                                .child(Switch::new("create-dedup").checked(self.dedup).on_change(
                                    cx.listener(|this, value: &bool, _, cx| {
                                        this.dedup = *value;
                                        cx.notify();
                                    }),
                                )),
                        )
                        .child(hint(tr("create_dedup_hint"))),
                )
                .child(
                    v_flex()
                        .gap(px(7.0))
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap(px(8.0))
                                .child(field_label(tr("field_volumes")))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(11.0))
                                        .font_family(auraarc_ui::theme::MONO_FONT)
                                        .text_align(gpui::TextAlign::Right)
                                        .text_color(if self.volume_mib > 0 {
                                            rgb_h(SUB)
                                        } else {
                                            rgb_h(MUTED)
                                        })
                                        .truncate()
                                        .child(if self.volume_mib > 0 {
                                            // Раунд 58 (49): аудит M4 — реальное
                                            // имя: <имя архива>-1.aura
                                            let stem = self.out.read(cx).value().to_string();
                                            let stem = std::path::Path::new(&stem)
                                                .file_stem()
                                                .map(|s| s.to_string_lossy().into_owned())
                                                .unwrap_or_else(|| {
                                                    tr("create_archive_fallback").into()
                                                });
                                            format!(
                                                "{} → {}-1.aura…",
                                                vol_name(self.volume_mib),
                                                stem
                                            )
                                        } else {
                                            tr("vol_single_file").to_string()
                                        }),
                                ),
                        )
                        .child(div().flex_1().min_w_0().child(Slider::new(&self.volume))),
                );
        }

        panel
    }

    fn render_save_panel(&self, cx: &mut Context<Self>, out_value: &str) -> Div {
        let supports_password = auraarc_ui::fmt::supports_password(self.fmt);
        glass_panel()
            .w_full()
            .v_flex()
            .p(px(12.0))
            .gap(px(13.0))
            .child(section_title(tr("create_save_password")))
            .child(
                v_flex()
                    .gap(px(7.0))
                    .child(field_label(tr("create_save_to")))
                    .child(
                        h_flex()
                            .w_full()
                            .gap(px(7.0))
                            .child(Input::new(&self.out).flex_1().cleanable(true))
                            .child(
                                Button::new("browse-out")
                                    .label(tr("btn_browse"))
                                    .small()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.browse_out_flow(window, cx)
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(rgb_h(MUTED))
                            .child(trf("create_ext_hint", &[&(self.fmt.ext()).to_string()])),
                    ),
            )
            .child(
                v_flex()
                    .gap(px(7.0))
                    .child(field_label(tr("field_password")))
                    .child(
                        Input::new(&self.pw_field)
                            .mask_toggle()
                            .disabled(!supports_password || self.encrypt_ml_kem),
                    )
                    .child(
                        div()
                            .mt(px(1.0))
                            .gap(px(4.0))
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(div().flex_1().min_w_0().child(
                                        div()
                                            .text_size(px(9.0))
                                            .text_color(rgb_h(MUTED))
                                            .child({
                                                let pw = self.pw_field.read(cx).value().to_string();
                                                let strength = AuraApp::compute_pw_strength(&pw);
                                                if pw.is_empty() {
                                                    tr("create_pw_empty").to_string()
                                                } else {
                                                    match strength {
                                                        0 | 1 => tr("create_pw_weak").to_string(),
                                                        2 => tr("create_pw_fair").to_string(),
                                                        3 => tr("create_pw_strong").to_string(),
                                                        _ => tr("create_pw_very_strong").to_string(),
                                                    }
                                                }
                                            }),
                                    ))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .h(px(5.0))
                                            .rounded(px(2.5))
                                            .bg(rgb_h(LINE))
                                            .child({
                                                let pw = self.pw_field.read(cx).value().to_string();
                                                let strength = AuraApp::compute_pw_strength(&pw);
                                                div()
                                                    .h_full()
                                                    .rounded(px(2.5))
                                                    .w(px(strength as f32 * 50.0))
                                                    .bg(match strength {
                                                        0 | 1 => rgb_h(BAD),
                                                        2 => tint(ACCENT, 0.80),
                                                        3 => rgb_h(ACCENT),
                                                        _ => tint(ACCENT, 0.50),
                                                    })
                                            }),
                                    ),
                            ),
                    )
                    .child(div().text_size(px(10.0)).text_color(rgb_h(MUTED)).child(
                        if self.encrypt_ml_kem {
                            tr("create_kem_no_password_hint").to_string()
                        } else {
                            auraarc_ui::fmt::password_hint(self.fmt).to_string()
                        },
                    )),
            )
            // Раунд 58 (47): шифрование ML-KEM (пост-квантовый конверт) —
            // ключ выбирается в Настройках; архив открывается без пароля
            .child(
                if supports_password && self.fmt == auraarc_core::archives::Format::Aura {
                    panel_child_ml_kem_switch(self, cx)
                } else {
                    div().id("ml-kem-spacer").into_any_element()
                },
            )
            .child(
                div()
                    .mt(px(1.0))
                    .font_family(auraarc_ui::theme::MONO_FONT)
                    .text_size(px(10.0))
                    .text_color(rgb_h(SUB))
                    .truncate()
                    .child(if out_value.trim().is_empty() {
                        trf("create_preview_archive", &[&(self.fmt.ext()).to_string()])
                    } else {
                        trf("create_preview_out", &[&(out_value).to_string()])
                    }),
            )
    }
}

fn field_label(label: &str) -> Div {
    div()
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb_h(TEXT_DIM))
        .child(label.to_string())
}

/// Раунд 58 (47): переключатель шифрования ML-KEM на странице «Создать».
fn panel_child_ml_kem_switch(
    this: &crate::state::AuraApp,
    cx: &mut gpui::Context<crate::state::AuraApp>,
) -> gpui::AnyElement {
    h_flex()
        .w_full()
        .justify_between()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb_h(TEXT_DIM))
                .child(tr("create_kem_title")),
        )
        .child(
            Switch::new("create-ml-kem")
                .checked(this.encrypt_ml_kem)
                .on_change(cx.listener(|this, value: &bool, _, cx| {
                    this.encrypt_ml_kem = *value;
                    // Раунд 58 (54), аудит K-18: сохраняется между сеансами
                    if this.settings.create_ml_kem != *value {
                        this.settings.create_ml_kem = *value;
                        this.settings.save();
                    }
                    cx.notify();
                })),
        )
        .children({
            // Раунд 58 (50): выбор ключа контейнера (если ключей несколько —
            // для кого шифруем: свой, «ООО «Аура»», «ИП Сидоров»…)
            // Раунд 58 (57), аудит K-8: список дополняют ЧУЖИЕ публичные
            // ключи (.pub) из хранилища — архив для получателя
            if this.encrypt_ml_kem
                && (!this.settings.kem_keys.is_empty()
                    || this
                        .keystore
                        .as_ref()
                        .map(|v| v.data.entries.iter().any(|e| e.source_path.is_empty()))
                        .unwrap_or(false))
            {
                // Раунд 58 (52), аудит K-3: подсветка отражает ФАКТИЧЕСКИ
                // применяемый ключ — выбранный по пути или первый
                let effective = this
                    .create_kem_pick
                    .clone()
                    .filter(|p| this.settings.kem_keys.contains(p))
                    .or_else(|| this.settings.kem_keys.first().cloned());
                let pub_entries: Vec<(String, String)> = this
                    .keystore
                    .as_ref()
                    .map(|v| {
                        v.data
                            .entries
                            .iter()
                            .filter(|e| e.source_path.is_empty())
                            .map(|e| {
                                let name = if e.label.is_empty() {
                                    tr("kem_foreign_pub").to_string()
                                } else {
                                    e.label.clone()
                                };
                                (e.fingerprint.clone(), name)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Some(
                    v_flex()
                        .gap(px(2.0))
                        .mt(px(4.0))
                        .children(this.settings.kem_keys.iter().enumerate().map(|(i, kf)| {
                            let kf2 = kf.clone();
                            let is_picked = effective.as_deref() == Some(kf.as_str());
                            let name = if let Some(l) = this.settings.kem_key_labels.get(kf) {
                                l.clone()
                            } else {
                                std::path::Path::new(kf)
                                    .file_stem()
                                    .map(|s| s.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| kf.clone())
                            };
                            Button::new(SharedString::from(format!("kem-pick-{i}")))
                                .label(if is_picked {
                                    format!("● {name}")
                                } else {
                                    format!("○ {name}")
                                })
                                .small()
                                .ghost()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.pick_create_kem(&kf2, window, cx);
                                }))
                        }))
                        .children(pub_entries.iter().map(|(fp, name)| {
                            let fp2 = fp.clone();
                            let is_picked = this.create_kem_pub_fp.as_deref() == Some(fp.as_str());
                            Button::new(SharedString::from(format!("kem-pub-{fp}")))
                                .label(if is_picked {
                                    trf("create_kem_foreign_own", &[&(name).to_string()])
                                } else {
                                    trf("create_kem_foreign_pub", &[&(name).to_string()])
                                })
                                .small()
                                .ghost()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.create_kem_pub_fp = Some(fp2.clone());
                                    this.create_kem_pick = None;
                                    cx.notify();
                                }))
                        })),
                )
            } else {
                None
            }
        })
        .into_any_element()
}

pub(super) fn source_row(name: String, is_dir: bool, size: String) -> impl IntoElement {
    // Идентичность строки — по пути источника (name здесь полный путь),
    // не по позиции: удаление из середины не перенумеровывает остальных.
    let key = name.clone();
    h_flex()
        .id(gpui::ElementId::Name(format!("source-{key}").into()))
        .w_full()
        .items_center()
        .gap(px(8.0))
        .px(px(10.0))
        .py(px(5.0))
        .mx(px(4.0))
        .my(px(1.0))
        .rounded(px(6.0))
        .hover(|style| style.bg(glass(0.045)))
        .child(file_badge(&name, is_dir))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.0))
                .text_color(rgb_h(TEXT_DIM))
                .truncate()
                .child(name),
        )
        .child(
            div()
                .font_family(auraarc_ui::theme::MONO_FONT)
                .min_w(px(60.0))
                .text_align(gpui::TextAlign::Right)
                .text_size(px(9.0))
                .text_color(rgb_h(MUTED))
                .child(size),
        )
        .child(
            div()
                .id(SharedString::from(format!("remove-source-{key}")))
                .size(px(20.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .items_center()
                .justify_center()
                .hover(|style| style.bg(tint(BAD, 0.16)))
                .child(
                    Icon::new(IconName::Close)
                        .text_color(rgb_h(MUTED))
                        .with_size(gpui_component::Size::XSmall),
                )
                .on_click(move |_, _, cx| {
                    if let Some(appref) = cx.try_global::<crate::state::AppRef>() {
                        if let Some(entity) = appref.0.upgrade() {
                            entity.update(cx, |this, cx| {
                                // Удаление по пути, не по позиции в списке.
                                if let Some(i) =
                                    this.sources.iter().position(|p| p.to_string_lossy() == key)
                                {
                                    this.remove_source(i, cx);
                                }
                            });
                        }
                    }
                }),
        )
}
