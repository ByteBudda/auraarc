//! Страница «SFX-установщик»: конфигурация и сборка установщика.

use gpui::{
    div, px, AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled,
};
use gpui::prelude::FluentBuilder as _;
use gpui_component::{
    button::{Button, ButtonVariants},
    h_flex, input::Input, switch::Switch, v_flex, Disableable, IconName, Sizable,
    StyledExt as _,
};

use crate::state::AuraApp;
use auraarc_ui::theme::{rgb_h, tint, LABEL_W, TEXT_DIM, TEXT_FAINT};
use auraarc_ui::widgets::{glass_panel, page_title, section_title};

impl AuraApp {
    pub fn render_sfx(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let sfx_out_value = self.sfx_out.read(cx).value().to_string();
        let stub_ok = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("auraarc-sfx.exe").is_file()))
            .unwrap_or(false);

        v_flex()
            .id("page-sfx")
            .size_full()
            .items_center()
            .overflow_y_scroll()
            .p(px(20.0))
            .gap(px(16.0))
            .child(page_title(
                "SFX-установщик",
                "Собственный самораспаковывающийся установщик: конфиг, ярлыки, автозапуск",
            ))
            // содержимое
            .child(
                glass_panel()
                    .w_full()
                    .max_w(px(760.0))
                    .v_flex()
                    .p(px(12.0))
                    .gap(px(10.0))
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(section_title(&format!(
                                "Содержимое установщика ({})",
                                self.sources.len()
                            )))
                            .child(
                                h_flex()
                                    .gap(px(8.0))
                                    .child(
                                        Button::new("sfx-add")
                                            .label("Добавить файлы")
                                            .small()
                                            .icon(IconName::Plus)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.add_files_flow(window, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new("sfx-add-folder")
                                            .label("Добавить папку")
                                            .small()
                                            .icon(IconName::FolderClosed)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.add_folder_flow(window, cx)
                                            })),
                                    ),
                            )
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb_h(TEXT_FAINT))
                            .truncate()
                            .child(if self.sources.is_empty() {
                                "Пусто — добавьте файлы или папки для установки".to_string()
                            } else {
                                self.sources
                                    .iter()
                                    .map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())
                                    .collect::<Vec<_>>()
                                    .join("  •  ")
                            }),
                    ),
            )
            // параметры
            .child(
                glass_panel()
                    .w_full()
                    .max_w(px(760.0))
                    .v_flex()
                    .p(px(12.0))
                    .gap(px(12.0))
                    // режим SFX — первым: он определяет, какие поля вообще
                    // влияют на сборку (аудит: при plain_sfx активные поля
                    // молча игнорируются установщиком)
                    .child(
                        Switch::new("sfx-plain")
                            .checked(self.plain_sfx)
                            .label("Обычный SFX — только распаковка (без шагов установки)")
                            .on_change(cx.listener(|this, v: &bool, _, cx| {
                                this.set_plain_sfx(*v, cx);
                            })),
                    )
                    .child(field("Заголовок окна:", Input::new(&self.sfx_title).flex_1()))
                    // шаги установки — только для полного SFX
                    .when(!self.plain_sfx, |panel| {
                        panel
                            .child(field(
                                "Вопрос перед установкой:",
                                Input::new(&self.sfx_begin).flex_1(),
                            ))
                            .child(field(
                                "Запустить после установки:",
                                Input::new(&self.sfx_run).flex_1(),
                            ))
                            .child(field(
                                "Сообщение в конце:",
                                Input::new(&self.sfx_fin).flex_1(),
                            ))
                            .child(auraarc_ui::widgets::hint(
                                "Если указан README, показывается он, а «Сообщение в конце» не выводится",
                            ))
                    })
                    .child(field(
                        "Каталог установки:",
                        Input::new(&self.sfx_path).flex_1(),
                    ))
                    .child(
                        h_flex().gap(px(6.0)).children(
                            ["%ProgramFiles%\\AuraArc", "%LOCALAPPDATA%\\AuraArc", "%APPDATA%\\AuraArc", "%TEMP%\\AuraArc"]
                                .iter()
                                .enumerate()
                                .map(|(i, tpl)| {
                                    let b = Button::new(SharedString::from(format!("sfx-tpl-{i}")))
                                        .label(*tpl)
                                        .small();
                                    b.on_click({
                                        let tpl = *tpl;
                                        cx.listener(move |this, _, window, cx| {
                                            this.sfx_path.update(cx, |s, cx| {
                                                s.set_value(tpl.to_string(), window, cx)
                                            });
                                        })
                                    })
                                })
                                .collect::<Vec<_>>(),
                        ),
                    )
                    .child(auraarc_ui::widgets::hint(
                        "«*» в конце каталога — путь запрашивается у пользователя при установке; переменные окружения поддерживаются: %ProgramFiles%, %LOCALAPPDATA%, %APPDATA%, %TEMP% и другие — кнопки выше подставляют готовые шаблоны",
                    ))
                    // раунд 56: пароль payload и лицензионные ключи
                    .child(field(
                        "Пароль payload:",
                        Input::new(&self.sfx_pw).flex_1(),
                    ))
                    .child(auraarc_ui::widgets::hint(
                        "Если задан, payload шифруется (XChaCha20-Poly1305), установщик запросит пароль перед распаковкой (в тихом режиме — только /P=пароль)",
                    ))
                    .child(field(
                        "Лицензионные ключи:",
                        Input::new(&self.sfx_keys).flex_1(),
                    ))
                    .child(auraarc_ui::widgets::hint(
                        "Через запятую. В установщик попадают только BLAKE3-хэши; пользователь вводит любой из ключей (регистр и разделители не важны); в тихом режиме — /KEY=ключ",
                    ))
                    // ярлыки, автозапуск и ожидание — только для полного SFX
                    .when(!self.plain_sfx, |panel| {
                        panel
                            .child(auraarc_ui::widgets::hint(
                                "Ярлыки создаются только если заполнено «Запустить после установки»",
                            ))
                            .child(
                                h_flex()
                                    .gap(px(26.0))
                                    .flex_wrap()
                                    .child(
                                        Switch::new("sc-desktop")
                                            .checked(self.sc_desktop)
                                            .label("Ярлык на рабочий стол")
                                            .on_change(cx.listener(|this, v: &bool, _, cx| {
                                                this.sc_desktop = *v;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Switch::new("sc-startmenu")
                                            .checked(self.sc_startmenu)
                                            .label("Ярлык в меню «Пуск»")
                                            .on_change(cx.listener(|this, v: &bool, _, cx| {
                                                this.sc_startmenu = *v;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Switch::new("autorun")
                                            .checked(self.auto_start)
                                            .label("Запустить сразу")
                                            .on_change(cx.listener(|this, v: &bool, _, cx| {
                                                this.auto_start = *v;
                                                cx.notify();
                                            })),
                                    )
                                    // раунд 49: раньше run_wait был без UI и всегда
                                    // true — «Запустить сразу» фактически не работало
                                    .child(
                                        Switch::new("run-wait")
                                            .checked(self.run_wait)
                                            .label("Ждать завершения программы")
                                            .on_change(cx.listener(|this, v: &bool, _, cx| {
                                                this.run_wait = *v;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Switch::new("elevation")
                                            .checked(self.elevation)
                                            .label("Права администратора")
                                            .on_change(cx.listener(|this, v: &bool, _, cx| {
                                                this.elevation = *v;
                                                cx.notify();
                                            })),
                                    ),
                            )
                    })
                    .child(
                        Switch::new("silent")
                            .checked(self.silent)
                            .label("Тихая установка (/S)")
                            .on_change(cx.listener(|this, v: &bool, _, cx| {
                                this.silent = *v;
                                cx.notify();
                            })),
                    ),
            )
            // оформление установщика — отдельная панель верхнего уровня
            // (аудит: раньше была вложенной стеклянной панелью с двойной рамкой)
            .child(
                glass_panel()
                    .w_full()
                    .max_w(px(760.0))
                    .v_flex()
                    .p(px(12.0))
                    .gap(px(10.0))
                    .child(section_title("Оформление установщика (опционально)"))
                    .child(
                        h_flex()
                            .gap(px(8.0))
                            .child(Input::new(&self.sfx_image).flex_1().cleanable(true))
                            .child(
                                Button::new("browse-sfx-image")
                                    .label("Обзор…")
                                    .small()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.browse_sfx_image_flow(window, cx)
                                    })),
                            ),
                    )
                    // раунд 57 (10.2): своя иконка установщика
                    .child(
                        h_flex()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .w(px(LABEL_W))
                                    .text_size(px(13.0))
                                    .text_color(rgb_h(TEXT_DIM))
                                    .child("Иконка (.ico):".to_string()),
                            )
                            .child(Input::new(&self.sfx_ico).flex_1().cleanable(true))
                            .child(
                                Button::new("browse-sfx-ico")
                                    .label("Обзор…")
                                    .small()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.browse_sfx_ico_flow(window, cx)
                                    })),
                            ),
                    )
                    // README и лицензия действуют только в полном SFX
                    .when(!self.plain_sfx, |panel| {
                        panel
                            .child(
                                h_flex()
                                    .gap(px(8.0))
                                    .child(Input::new(&self.sfx_readme).flex_1().cleanable(true))
                                    .child(
                                        Button::new("browse-sfx-readme")
                                            .label("Обзор…")
                                            .small()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.browse_sfx_readme_flow(window, cx)
                                            })),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap(px(8.0))
                                    .child(Input::new(&self.sfx_license).flex_1().cleanable(true))
                                    .child(
                                        Button::new("browse-sfx-license")
                                            .label("Обзор…")
                                            .small()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.browse_sfx_license_flow(window, cx)
                                            })),
                                    ),
                            )
                    })
                    .child(auraarc_ui::widgets::hint(
                        "Картинка — фон карточек установщика; иконка (.ico) встраивается в exe установщика, ставится на его окна и ярлыки (при ярлыках берётся основной exe из «Запустить после установки»); README показывается после установки и имеет приоритет над «Сообщением в конце»; лицензия — «Принимаю/Отмена» перед установкой",
                    )),
            )
            // вывод + сборка
            .child(
                glass_panel()
                    .w_full()
                    .max_w(px(760.0))
                    .v_flex()
                    .p(px(12.0))
                    .gap(px(10.0))
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(section_title("SFX-модуль")),
                    )
                    .child(
                        // выбор модуля: дизайн карточек установщика
                        // (в дальнейшем — новые модули в этом списке)
                        h_flex()
                            .gap(px(8.0))
                            .flex_wrap()
                            .child({
                                let b = Button::new("sfx-mod-glass")
                                    .label("AuraArc Glass (тёмный)")
                                    .small();
                                let b = if self.sfx_module == "glass" { b.primary() } else { b };
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    this.set_sfx_module("glass", cx);
                                }))
                            })
                            .child({
                                let b = Button::new("sfx-mod-classic")
                                    .label("Классический (светлый)")
                                    .small();
                                let b = if self.sfx_module == "classic" { b.primary() } else { b };
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    this.set_sfx_module("classic", cx);
                                }))
                            }),
                    )
                    .child(div().h(px(2.0)))
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(section_title("Файл установщика"))
                            .when(!stub_ok, |d| {
                                d.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(tint(0xFF6B7A, 0.9))
                                        .child("auraarc-sfx.exe не найден рядом с AuraArc.exe".to_string()),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap(px(8.0))
                            .child(Input::new(&self.sfx_out).flex_1().cleanable(true))
                            .child(
                                Button::new("browse-sfx-out")
                                    .label("Обзор…")
                                    .small()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.browse_sfx_out_flow(window, cx)
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .justify_end()
                            .child(
                                Button::new("do-build-sfx")
                                    .label("Собрать установщик")
                                    .primary()
                                    .large()
                                    .disabled(self.sources.is_empty() || sfx_out_value.trim().is_empty() || !stub_ok)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.start_build_sfx(window, cx)
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }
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
