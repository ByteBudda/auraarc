//! Страница «Создать архив»: источники, путь сохранения, формат, уровень.

use gpui::{
    div, prelude::FluentBuilder as _, px, AnyElement, Context, FontWeight, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled,
};
use gpui_component::{
    button::{Button, ButtonVariants},
    h_flex, input::Input, slider::{Slider, SliderValue}, v_flex, Disableable, Icon,
    IconName, Sizable, StyledExt as _,
};

use crate::state::AuraApp;
use auraarc_core::aura::CompressMethod;
use auraarc_ui::fmt::{fmt_size, level_name};
use auraarc_ui::theme::{glass, rgb_h, tint, CYAN, LABEL_W, RED, TEXT_DIM, TEXT_FAINT};
use auraarc_ui::widgets::{glass_panel, page_title, section_title, seg_button};

impl AuraApp {
    pub fn render_create(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let out_value = self.out.read(cx).value().to_string();
        let level_value = self
            .level
            .read(cx)
            .value();
        let level_num = match level_value {
            SliderValue::Single(v) => v,
            _ => self.level_value as f32,
        };

        let mut sources_list = v_flex().id("sources-list").gap(px(1.0)).overflow_y_scroll().max_h(px(180.0));
        if self.sources.is_empty() {
            sources_list = sources_list.child(
                div()
                    .px(px(12.0))
                    .py(px(18.0))
                    .text_size(px(12.0))
                    .text_color(rgb_h(TEXT_FAINT))
                    .child("Пока ничего не добавлено — используйте кнопки ниже или перетащите файлы в окно"),
            );
        }
        for (i, p) in self.sources.iter().enumerate() {
            let name = p.to_string_lossy().to_string();
            let is_dir = p.is_dir();
            let size_label = if is_dir {
                "папка".to_string()
            } else {
                std::fs::metadata(p)
                    .map(|m| fmt_size(m.len()))
                    .unwrap_or_default()
            };
            sources_list = sources_list.child(source_row(i, name, is_dir, size_label));
        }

        v_flex()
            .id("page-create")
            .size_full()
            .items_center()
            .overflow_y_scroll()
            .p(px(20.0))
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(760.0))
                    .gap(px(16.0))
                    // заголовок
                    .child(page_title("Создать архив", "Соберите файлы и папки в архив: 7z, zip или tar-семейство"))
                    // источники
                    .child(
                        glass_panel()
                            .v_flex()
                            .p(px(12.0))
                            .gap(px(10.0))
                            .child(
                                h_flex()
                                    .justify_between()
                                    .child(section_title(&format!(
                                        "Источники ({})",
                                        self.sources.len()
                                    )))
                                    .child(
                                        h_flex()
                                            .gap(px(8.0))
                                            .child(
                                                Button::new("add-files")
                                                    .label("Добавить файлы")
                                                    .small()
                                                    .icon(IconName::Plus)
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.add_files_flow(window, cx)
                                                    })),
                                            )
                                            .child(
                                                Button::new("add-folder")
                                                    .label("Добавить папку")
                                                    .small()
                                                    .icon(IconName::FolderClosed)
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.add_folder_flow(window, cx)
                                                    })),
                                            )
                                            .child(
                                                Button::new("clear-src")
                                                    .label("Очистить")
                                                    .small()
                                                    .danger()
                                                    .disabled(self.sources.is_empty())
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.clear_sources(cx)
                                                    })),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .rounded(px(8.0))
                                    .bg(glass(0.05))
                                    .border_1()
                                    .border_color(glass(0.08))
                                    .overflow_hidden()
                                    .child(sources_list),
                            ),
                    )
                    // путь сохранения
                    .child(
                        glass_panel()
                            .v_flex()
                            .p(px(12.0))
                            .gap(px(10.0))
                            .child(section_title("Куда сохранить"))
                            .child(
                                h_flex()
                                    .gap(px(8.0))
                                    .child(Input::new(&self.out).flex_1().cleanable(true))
                                    .child(
                                        Button::new("browse-out")
                                            .label("Обзор…")
                                            .small()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.browse_out_flow(window, cx)
                                            })),
                                    ),
                            )
                            .child(auraarc_ui::widgets::hint(
                                "Расширение подставляется автоматически под выбранный формат",
                            )),
                    )
                    // формат и уровень
                    .child(
                        glass_panel()
                            .v_flex()
                            .p(px(12.0))
                            .gap(px(12.0))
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
                                                .map(|(label, ext, fmt)| {
                                                    let ext = *ext;
                                                    let fmt = *fmt;
                                                    let id = SharedString::from(format!(
                                                        "fmt-{}",
                                                        ext.replace('.', "-")
                                                    ));
                                                    seg_button(
                                                        id,
                                                        label,
                                                        self.fmt == fmt,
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
                                            .child("Сжатие"),
                                    )
                                    .child(Slider::new(&self.level).w(px(300.0)))
                                    .child(
                                        div()
                                            .w(px(28.0))
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(tint(CYAN, 0.95))
                                            .child(format!("{:.0}", level_num)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(rgb_h(TEXT_FAINT))
                                            .child(level_name(
                                                (level_num.round() as u32).min(auraarc_ui::fmt::max_level_for(self.fmt)),
                                            )),
                                    )
                            )
                            // профили: пресеты «сила + метод». «Максимум» виден только
                            // для .aura — вне его шкалы (выше 9) пресет недостижим.
                            .child(
                                h_flex()
                                    .gap(px(12.0))
                                    .items_center()
                                    .child(
                                        div()
                                            .w(px(LABEL_W))
                                            .text_size(px(13.0))
                                            .text_color(rgb_h(TEXT_DIM))
                                            .child("Профиль"),
                                    )
                                    .child({
                                        let mut presets: Vec<(&str, &str, u32, CompressMethod)> = vec![
                                            ("prof-speed", "Скорость", 3, CompressMethod::Hybr),
                                            ("prof-bal", "Баланс", 9, CompressMethod::Hybr),
                                        ];
                                        if self.fmt == auraarc_core::archives::Format::Aura {
                                            presets.push(("prof-max", "Максимум", 22, CompressMethod::Hybr));
                                        }
                                        h_flex()
                                            .gap(px(6.0))
                                            .children(presets.into_iter().map(|(id, label, lvl, m)| {
                                                let active =
                                                    self.level_value == lvl && self.compress_method == m;
                                                seg_button(
                                                    id,
                                                    label,
                                                    active,
                                                    cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.compress_method = m;
                                                            this.level_value = lvl;
                                                            this.level.update(cx, |s, cx| {
                                                                s.set_value(
                                                                    SliderValue::Single(lvl as f32),
                                                                    window,
                                                                    cx,
                                                                )
                                                            });
                                                            if this.settings.default_level != lvl {
                                                                this.settings.default_level = lvl;
                                                                this.settings.save();
                                                            }
                                                            cx.notify();
                                                        },
                                                    ),
                                                )
                                            }))
                                    })
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(rgb_h(TEXT_FAINT))
                                            .child("пресеты силы и метода"),
                                    )
                            )
                            // метод сжатия (этап v3): Авто = best-of zstd+LZMA2 на чанк.
                            // Только .aura — для остальных форматов контрол фиктивный.
                            .when(self.fmt == auraarc_core::archives::Format::Aura, |row| {
                                row.child(
                                    h_flex()
                                        .gap(px(12.0))
                                        .items_center()
                                        .child(
                                            div()
                                                .w(px(LABEL_W))
                                                .text_size(px(13.0))
                                                .text_color(rgb_h(TEXT_DIM))
                                                .child("Метод"),
                                        )
                                        .child(
                                            h_flex()
                                                .gap(px(6.0))
                                                .children(
                                                    [
                                                        ("m-hybr", "HYBR", CompressMethod::Hybr),
                                                        ("m-auto", "Авто", CompressMethod::Auto),
                                                        ("m-zstd", "zstd", CompressMethod::Zstd),
                                                        ("m-lzma2", "LZMA2", CompressMethod::Lzma2),
                                                    ]
                                                    .into_iter()
                                                    .map(|(id, label, m)| {
                                                        seg_button(
                                                            id,
                                                            label,
                                                            self.compress_method == m,
                                                            cx.listener(move |this, _, _, cx| {
                                                                this.compress_method = m;
                                                                cx.notify();
                                                            }),
                                                        )
                                                    }),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(rgb_h(TEXT_FAINT))
                                                .child(match self.compress_method {
                                                    CompressMethod::Hybr => "собственный кодек (Split-LZ, BCJ2)",
                                                    CompressMethod::Auto => "старый best-of zstd+LZMA2",
                                                    CompressMethod::Zstd => "быстро",
                                                    CompressMethod::Lzma2 => "максимальное сжатие",
                                                }),
                                        ),
                                )
                            })
                            // дедупликация (этап 6) — отдельный ряд, только .aura
                            .when(self.fmt == auraarc_core::archives::Format::Aura, |row| {
                                row.child(
                                    h_flex()
                                        .gap(px(12.0))
                                        .items_center()
                                        .child(
                                            div()
                                                .w(px(LABEL_W))
                                                .text_size(px(13.0))
                                                .text_color(rgb_h(TEXT_DIM))
                                                .child("Дедупликация"),
                                        )
                                        .child(
                                            h_flex()
                                                .gap(px(6.0))
                                                .children(
                                                    [
                                                        ("dd-on", "Вкл", true),
                                                        ("dd-off", "Выкл", false),
                                                    ]
                                                    .into_iter()
                                                    .map(|(id, label, on)| {
                                                        seg_button(
                                                            id,
                                                            label,
                                                            self.dedup == on,
                                                            cx.listener(move |this, _, _, cx| {
                                                                this.dedup = on;
                                                                cx.notify();
                                                            }),
                                                        )
                                                    }),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(rgb_h(TEXT_FAINT))
                                                .child("одинаковые чанки хранятся один раз"),
                                        ),
                                )
                            })
                            // многотомность (этап 09) — только .aura: архив
                            // режется на data-N.aura заданного размера
                            .when(self.fmt == auraarc_core::archives::Format::Aura, |row| {
                                row.child(
                                    h_flex()
                                        .gap(px(12.0))
                                        .items_center()
                                        .child(
                                            div()
                                                .w(px(LABEL_W))
                                                .text_size(px(13.0))
                                                .text_color(rgb_h(TEXT_DIM))
                                                .child("Тома"),
                                        )
                                        .child(
                                            h_flex()
                                                .gap(px(6.0))
                                                .children(
                                                    [
                                                        ("v-0", "Нет", 0u64),
                                                        ("v-10", "10 МиБ", 10),
                                                        ("v-100", "100 МиБ", 100),
                                                        ("v-1g", "1 ГиБ", 1024),
                                                    ]
                                                    .into_iter()
                                                    .map(|(id, label, mib)| {
                                                        seg_button(
                                                            id,
                                                            label,
                                                            self.volume_mib == mib,
                                                            cx.listener(move |this, _, _, cx| {
                                                                this.volume_mib = mib;
                                                                cx.notify();
                                                            }),
                                                        )
                                                    }),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(rgb_h(TEXT_FAINT))
                                                .child("разбить архив на data-1.aura, data-2.aura…"),
                                        ),
                                )
                            }),
                    )
                    // пароль — в такой же панели, как остальные блоки.
                    // Поле дизейблится для форматов без шифрования (tar-семейство).
                    .child(
                        glass_panel()
                            .p(px(12.0))
                            .child(
                                h_flex()
                                    .gap(px(12.0))
                                    .items_center()
                                    .child(
                                        div()
                                            .w(px(LABEL_W))
                                            .text_size(px(13.0))
                                            .text_color(rgb_h(TEXT_DIM))
                                            .child("Пароль"),
                                    )
                                    .child(
                                        Input::new(&self.pw_field)
                                            .flex_1()
                                            .mask_toggle()
                                            .disabled(!auraarc_ui::fmt::supports_password(self.fmt)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(rgb_h(TEXT_FAINT))
                                            .child(auraarc_ui::fmt::password_hint(self.fmt)),
                                    ),
                            ),
                    )
                    // итог + кнопка
                    .child(
                        glass_panel()
                            .v_flex()
                            .p(px(12.0))
                            .gap(px(10.0))
                            .child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        v_flex()
                                            .child(section_title("Готово к созданию"))
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(rgb_h(TEXT_FAINT))
                                                    .truncate()
                                                    .max_w(px(430.0))
                                                    .child(if out_value.is_empty() {
                                                        "путь не указан — используйте «Обзор…»".to_string()
                                                    } else {
                                                        out_value.clone()
                                                    }),
                                            ),
                                    )
                                    .child(
                                        Button::new("do-create")
                                            .label("Создать архив")
                                            .primary()
                                            .large()
                                            .disabled(self.sources.is_empty() || out_value.trim().is_empty())
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.start_create(window, cx)
                                            })),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }
}

fn source_row(i: usize, name: String, is_dir: bool, size: String) -> impl IntoElement {
    h_flex()
        .id(i)
        .items_center()
        .gap(px(8.0))
        .px(px(10.0))
        .py(px(4.0))
        .mx(px(4.0))
        .my(px(1.0))
        .rounded(px(6.0))
        .hover(|s| s.bg(glass(0.06)))
        .child(if is_dir {
            Icon::new(IconName::FolderClosed)
                .text_color(tint(0x4FA3FF, 0.9))
                .with_size(gpui_component::Size::XSmall)
                .into_any_element()
        } else {
            Icon::new(IconName::File)
                .text_color(rgb_h(TEXT_FAINT))
                .with_size(gpui_component::Size::XSmall)
                .into_any_element()
        })
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb_h(TEXT_DIM))
                .truncate()
                .flex_1()
                .min_w_0()
                .child(name),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(rgb_h(TEXT_FAINT))
                .child(size),
        )
        .child(
            div()
                .id(SharedString::from(format!("rm-{i}")))
                .size(px(20.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(tint(RED, 0.18)))
                .child(
                    Icon::new(IconName::Close)
                        .text_color(rgb_h(TEXT_FAINT))
                        .with_size(gpui_component::Size::XSmall),
                )
                .on_click(move |_, _, cx| {
                    if let Some(appref) = cx.try_global::<crate::state::AppRef>() {
                        if let Some(entity) = appref.0.upgrade() {
                            entity.update(cx, |this, cx| this.remove_source(i, cx));
                        }
                    }
                }),
        )
}
