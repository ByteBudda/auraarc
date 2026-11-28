//! Оверлеи: операция в фоне и подсказка при перетаскивании файлов.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, px, AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled,
};
use gpui_component::{h_flex, v_flex, StyledExt as _};

use auraarc_ui::theme::{rgb_h, tint, BG_DEEP, CYAN, TEXT, TEXT_DIM, TEXT_FAINT};
use auraarc_ui::widgets::glass_panel;

use crate::state::AuraApp;

impl AuraApp {
    /// Оверлей ввода пароля зашифрованного архива.
    pub fn render_password_overlay(&self, cx: &mut gpui::Context<Self>) -> AnyElement {
        use gpui::MouseButton;
        use gpui_component::button::{Button, ButtonVariants};
        use gpui_component::input::Input;
        use gpui_component::{Disableable as _, Sizable as _};
        let Some(pw) = &self.pw else {
            return div().into_any_element();
        };
        let busy = self.pw_busy;
        let title = match pw.mode {
            crate::state::PwMode::Extract => "Архив защищён паролем",
            crate::state::PwMode::Test => "Тест: архив защищён паролем",
            crate::state::PwMode::Browse => "Введите пароль архива",
            crate::state::PwMode::Delete => "Удаление: введите пароль архива",
            crate::state::PwMode::Add => "Добавление: введите пароль архива",
        };
        // текст шифрования — по формату архива (аудит: раньше был неверный
        // текст про 7z/zip даже для .aura и режимов Delete/Add)
        let ext = pw
            .path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let method_line = match ext.as_str() {
            "aura" => "Шифрование .aura — XChaCha20-Poly1305.",
            "7z" => "Шифрование 7z — AES-256.",
            "zip" | "jar" | "war" | "ear" => "Шифрование zip — ZipCrypto/AES-256.",
            _ => "",
        };
        let note = if method_line.is_empty() {
            "Введите пароль:".to_string()
        } else {
            format!("{method_line} Введите пароль:")
        };
        // подпись кнопки — по режиму (аудит: всегда была «Открыть»)
        let submit_label = match pw.mode {
            crate::state::PwMode::Extract => "Извлечь",
            crate::state::PwMode::Test => "Проверить",
            crate::state::PwMode::Delete => "Удалить",
            crate::state::PwMode::Add => "Продолжить",
            crate::state::PwMode::Browse => "Открыть",
        };
        div()
            .id("pw-overlay")
            .absolute()
            .inset_0()
            .block_mouse_except_scroll()
            .bg(gpui::rgba(0x00000073))
            .on_click(|_, _, _| {})
            .on_mouse_down(MouseButton::Left, |_, _, _| {})
            .flex()
            .items_center()
            .justify_center()
            .child(
                glass_panel()
                    .w(px(480.0))
                    .p(px(22.0))
                    .gap(px(12.0))
                    .bg(tint(BG_DEEP, 0.97))
                    .v_flex()
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb_h(TEXT))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb_h(TEXT_FAINT))
                            .child(note),
                    )
                    .child(Input::new(&self.pw_entry).mask_toggle().disabled(busy))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                Button::new("pw-cancel")
                                    .label("Отмена")
                                    .small()
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.password_cancel(cx);
                                    })),
                            )
                            .child(if busy {
                                Button::new("pw-submit")
                                    .label("Проверка…")
                                    .primary()
                                    .small()
                                    .disabled(true)
                            } else {
                                Button::new("pw-submit")
                                    .label(submit_label)
                                    .primary()
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.password_submit(cx);
                                    }))
                            }),
                    ),
            )
            .into_any_element()
    }

    /// Оверлей конфликта файлов: заменить/пропустить/отмена.
    pub fn render_ow_overlay(&self, cx: &mut gpui::Context<Self>) -> AnyElement {
        use gpui_component::button::{Button, ButtonVariants};
        use gpui_component::Sizable as _;
        let Some(ow) = &self.ow else {
            return div().into_any_element();
        };
        let desc = format!(
            "В каталоге\n{}\nуже есть {} из {} распаковываемых файлов.\nЗаменить их, пропустить, извлечь новые рядом с номером «(2)» или отменить?",
            ow.dir.display(),
            ow.conflicts,
            ow.total
        );
        div()
            .id("ow-overlay")
            .absolute()
            .inset_0()
            .block_mouse_except_scroll()
            .bg(gpui::rgba(0x00000073))
            .flex()
            .items_center()
            .justify_center()
            .child(
                glass_panel()
                    .w(px(480.0))
                    .p(px(22.0))
                    .gap(px(12.0))
                    .bg(tint(BG_DEEP, 0.97))
                    .v_flex()
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb_h(TEXT))
                            .child("Файлы уже существуют"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb_h(TEXT_FAINT))
                            .child(desc),
                    )
                    // порядок кнопок (аудит): [Отмена][Пропустить][Переименовать][Заменить всё]
                    .child(
                        h_flex()
                            .justify_end()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(Button::new("ow-cancel").label("Отмена").small().on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.ow_cancel(cx);
                                }),
                            ))
                            .child(Button::new("ow-skip").label("Пропустить").small().on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.ow_skip(cx);
                                }),
                            ))
                            .child(
                                Button::new("ow-rename")
                                    .label("Переименовать")
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.ow_rename(cx);
                                    })),
                            )
                            .child(
                                Button::new("ow-replace")
                                    .label("Заменить всё")
                                    .primary()
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.ow_replace(cx);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// Оверлей подробностей операции. Для отдельного окна он открывается
    /// по нажатию на progress в статус-баре и может быть скрыт обратно.
    pub fn render_op_overlay(&self, cx: &mut gpui::Context<Self>) -> AnyElement {
        let separate_window = self
            .op
            .as_ref()
            .map(|op| op.window.is_some())
            .unwrap_or(false);
        if separate_window && !self.op_details_open {
            return div().into_any_element();
        }
        use std::time::Instant;
        let (
            label,
            started,
            stage,
            file,
            index,
            bytes_done,
            file_size,
            done,
            bytes_total,
            entries_total,
        ) = self
            .op
            .as_ref()
            .map(|op| {
                (
                    op.label.clone(),
                    op.started,
                    op.stage.clone(),
                    op.file.clone(),
                    op.index,
                    op.bytes_done,
                    op.file_size,
                    op.done,
                    op.bytes_total,
                    op.entries_total,
                )
            })
            .unwrap_or_else(|| {
                (
                    "Работа…".into(),
                    Instant::now(),
                    String::new(),
                    String::new(),
                    0,
                    0,
                    None,
                    true,
                    None,
                    None,
                )
            });
        let elapsed = started.elapsed().as_secs_f32();
        let elapsed_text = if elapsed < 60.0 {
            format!("{:.0} с", elapsed)
        } else {
            format!("{}:{:02}", (elapsed / 60.0) as u32, (elapsed % 60.0) as u32)
        };

        // раунд 52: внутрифайловая интерполяция — пока текущая запись не
        // завершена, её частичный объём (file_size при done=false) добавляется
        // к завершённым байтам: на одно-двух больших файлах больше нет 0%
        // и «время неизвестно» до конца первого файла.
        let intra = if !done { file_size.unwrap_or(0) } else { 0 };
        let mut effective_done = bytes_done + intra;
        // 11.5 (раунд 56): прочитанный файл ещё КОДИРУЕТСЯ — не показываем
        // 100% до done=true (одиночный большой файл долетал до 100% сразу
        // после чтения и «висел» на 100% всю фазу кодирования)
        if !done {
            if let Some(t) = bytes_total.filter(|t| *t > 0) {
                effective_done = effective_done.min(t * 97 / 100);
            }
        }

        let speed = if elapsed > 0.5 {
            effective_done as f64 / elapsed as f64
        } else {
            0.0
        };
        // 11.5: ETA считаем только по РЕАЛЬНО завершённым байтам — скорость
        // от интерполированного объёма фиктивна (одиночный файл: 0 завершено,
        // ETA честно «неизвестно» до первого реально завершённого файла)
        let eta = if bytes_done > 0 && speed > 0.0 {
            bytes_total.map(|t| (t.saturating_sub(effective_done)) as f64 / speed)
        } else {
            None
        };
        let eta_text = eta.map(|s| {
            if s < 60.0 {
                format!("~{:.0} с", s)
            } else {
                format!("~{}:{:02}", (s / 60.0) as u32, (s % 60.0) as u32)
            }
        });

        // строка статуса: этап/файл и объёмы
        let file_short = if file.is_empty() {
            String::new()
        } else {
            format_file(&file, 46)
        };
        let mut detail = String::new();
        if !stage.is_empty() {
            detail.push_str(&stage);
            if !file_short.is_empty() {
                detail.push_str(": ");
                detail.push_str(&file_short);
            }
        } else if !file_short.is_empty() {
            detail.push_str(&file_short);
        }
        let has_totals = bytes_total.is_some() && bytes_total.unwrap_or(0) > 0;
        let percent = if has_totals {
            (effective_done as f32 / bytes_total.unwrap_or(1) as f32 * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        let counts = match entries_total {
            Some(t) if t > 0 => format!("{} / {} файлов", index.min(t), t),
            _ if index > 0 => format!("{} файлов", index),
            _ => String::new(),
        };
        let mut volume = if has_totals {
            format!(
                "{} из {}",
                fmt_bytes(effective_done),
                fmt_bytes(bytes_total.unwrap_or(0))
            )
        } else if effective_done > 0 {
            fmt_bytes(effective_done)
        } else {
            String::new()
        };
        if speed > 1.0 {
            volume.push_str(&format!(" · {:.1} МБ/с", speed / 1024.0 / 1024.0));
        }
        if let Some(eta) = &eta_text {
            volume.push_str(&format!(" · осталось {}", eta));
        }

        // полоса: точный процент, а пока 0% (например, единственный большой
        // файл ещё пишется) — ползущая анимация неопределённого прогресса
        let bar = if has_totals && percent > 0.0 {
            gpui_component::progress::Progress::new("op-progress").value(percent)
        } else {
            gpui_component::progress::Progress::new("op-progress").loading(true)
        };

        // Поглощаем клики, чтобы под оверлеем ничего не нажималось
        div()
            .id("op-overlay")
            .absolute()
            .inset_0()
            .block_mouse_except_scroll()
            .bg(gpui::rgba(0x00000073))
            .on_click(|_, _, _| {})
            .on_mouse_down(gpui::MouseButton::Left, |_, _, _| {})
            .flex()
            .items_center()
            .justify_center()
            .child(
                glass_panel()
                    .w(px(560.0))
                    .p(px(22.0))
                    .gap(px(14.0))
                    .bg(tint(BG_DEEP, 0.95))
                    .v_flex()
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb_h(TEXT))
                                    .child(label),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(rgb_h(TEXT_FAINT))
                                    .child(elapsed_text),
                            )
                            .when(separate_window, |header| {
                                header.child(
                                    div()
                                        .id("op-details-hide")
                                        .cursor_pointer()
                                        .text_size(px(11.0))
                                        .text_color(rgb_h(CYAN))
                                        .hover(|style| style.text_color(rgb_h(TEXT)))
                                        .child("Скрыть")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.op_details_open = false;
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .child(bar)
                    .child(
                        v_flex()
                            .gap(px(3.0))
                            .children((!detail.is_empty()).then(|| {
                                div()
                                    .text_size(px(12.0))
                                    .text_color(rgb_h(TEXT_DIM))
                                    .child(detail)
                            }))
                            .children((!counts.is_empty() || !volume.is_empty()).then(|| {
                                div()
                                    .text_size(px(12.0))
                                    .text_color(rgb_h(TEXT_FAINT))
                                    .child(if counts.is_empty() {
                                        volume.clone()
                                    } else if volume.is_empty() {
                                        counts.clone()
                                    } else {
                                        format!("{} · {}", counts, volume)
                                    })
                            })),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(14.0))
                    .text_size(px(11.5))
                    .text_color(rgb_h(TEXT_FAINT))
                    .child("Идёт работа — окно закроется только после завершения"),
            )
            .into_any_element()
    }
}

/// Укоротить путь для строки статуса: «…\конец».
fn format_file(path: &str, max: usize) -> String {
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= max {
        return path.to_string();
    }
    let tail: String = chars[chars.len() - (max - 12)..].iter().collect();
    format!("…{}", tail)
}

/// Байты в человекочитаемый вид.
fn fmt_bytes(b: u64) -> String {
    let kib = b as f64 / 1024.0;
    if kib < 1024.0 {
        format!("{:.0} КБ", kib)
    } else if kib / 1024.0 < 1024.0 {
        format!("{:.1} МБ", kib / 1024.0)
    } else {
        format!("{:.2} ГБ", kib / 1024.0 / 1024.0)
    }
}

/// Рамка-подсказка при перетаскивании файлов над окном.
pub fn drop_overlay() -> AnyElement {
    div()
        .absolute()
        .inset_0()
        // ВАЖНО: без block_mouse_except_scroll — блокирующий hitbox
        // делает is_hovered корневого элемента false, и on_drop не
        // срабатывает (gpui учитывает перекрывающие hitbox'ы)
        .bg(tint(CYAN, 0.08))
        .border_2()
        .border_color(tint(CYAN, 0.65))
        .rounded(px(12.0))
        .flex()
        .items_center()
        .justify_center()
        .child(
            v_flex()
                .items_center()
                .gap(px(6.0))
                .p(px(18.0))
                .rounded(px(14.0))
                .bg(tint(BG_DEEP, 0.88))
                .border_1()
                .border_color(tint(CYAN, 0.5))
                .child(
                    div()
                        .text_size(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb_h(TEXT))
                        .child("Отпустите, чтобы открыть или добавить"),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(rgb_h(TEXT_DIM))
                        // текст соответствует handle_dropped (state.rs):
                        // один архив — обзор; остальное — источники «Создать»;
                        // при открытом архиве на «Обзоре» — добавление в архив
                        .child("архив — откроется в обзоре; файлы и папки — в источники «Создать»; на странице «Обзор» — добавление в открытый архив"),
                ),
        )
        .into_any_element()
}
