//! Оверлеи: операция в фоне и подсказка при перетаскивании файлов.

use gpui::{
    div, px, AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled,
};
use gpui_component::{h_flex, scroll::ScrollableElement as _, v_flex, StyledExt as _};

use auraarc_ui::theme::{rgb_h, tint, BG_DEEP, CYAN, TEXT, TEXT_DIM, TEXT_FAINT};
use auraarc_ui::widgets::glass_panel;

use crate::op_status::{BarMode, OpPhase};
use crate::state::AuraApp;

/// ETA опирается на общий прогресс, включая байты текущего файла.
/// Если формат ещё не сообщил ни одного байта или общий размер неизвестен,
/// оценку не показываем.
fn estimate_eta_seconds(
    bytes_total: Option<u64>,
    estimated_done: u64,
    elapsed_seconds: f32,
    done: bool,
) -> Option<f64> {
    if done || elapsed_seconds <= 0.5 {
        return None;
    }
    let total = bytes_total.filter(|total| *total > 0)?;
    if estimated_done == 0 {
        return None;
    }
    let speed = estimated_done as f64 / elapsed_seconds as f64;
    Some(total.saturating_sub(estimated_done) as f64 / speed)
}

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
            crate::state::PwMode::Gc => "Сжатие (GC): введите пароль архива",
            crate::state::PwMode::Rename => "Переименование: введите пароль архива",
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
            crate::state::PwMode::Gc => "Сжать",
            crate::state::PwMode::Add => "Продолжить",
            crate::state::PwMode::Rename => "Переименовать",
            crate::state::PwMode::Browse => "Открыть",
        };
        div()
            .id("pw-overlay")
            .key_context("Overlay")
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
                    // Раунд 58 (56), UX-6: сохранённые пароли/ключ —
                    // выпадающий список (их могут быть десятки)
                    .children((!self.pw_candidates.is_empty()).then(|| {
                        let n = self.pw_candidates.len();
                        v_flex()
                            .gap(px(4.0))
                            .child(
                                Button::new("pw-candidates-toggle")
                                    .label(format!("Использовать сохранённое ({n})"))
                                    .small()
                                    .ghost()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.pw_list_open = !this.pw_list_open;
                                        cx.notify();
                                    })),
                            )
                            .children(self.pw_list_open.then(|| {
                                let mut list = v_flex()
                                    .gap(px(2.0))
                                    .p(px(6.0))
                                    .rounded(px(8.0))
                                    .border_1()
                                    .border_color(tint(BG_DEEP, 0.5))
                                    .max_h(px(220.0))
                                    .overflow_y_scrollbar();
                                for (label, value) in self.pw_candidates.clone() {
                                    let v = value.clone();
                                    list = list.child(
                                        Button::new(SharedString::from(format!("pw-cand-{label}")))
                                            .label(label)
                                            .small()
                                            .ghost()
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.pw_apply_candidate(&v, window, cx);
                                            })),
                                    );
                                }
                                list
                            }))
                    }))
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
            .key_context("Overlay")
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

    /// Оверлей переименования записи: новое имя листа в той же папке.
    pub fn render_rename_overlay(&self, cx: &mut gpui::Context<Self>) -> AnyElement {
        use gpui_component::button::{Button, ButtonVariants};
        use gpui_component::input::Input;
        use gpui_component::Sizable as _;
        let Some(idx) = self.rename_entry else {
            return div().into_any_element();
        };
        let old_path = self
            .entries
            .get(idx as usize)
            .map(|e| e.path.clone())
            .unwrap_or_default();
        div()
            .id("rename-overlay")
            .key_context("Overlay")
            .absolute()
            .inset_0()
            .block_mouse_except_scroll()
            .bg(gpui::rgba(0x00000073))
            .flex()
            .items_center()
            .justify_center()
            .child(
                glass_panel()
                    .w(px(440.0))
                    .p(px(22.0))
                    .gap(px(12.0))
                    .bg(tint(BG_DEEP, 0.97))
                    .v_flex()
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb_h(TEXT))
                            .child("Переименовать запись"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb_h(TEXT_FAINT))
                            .child(format!("Текущий путь: {old_path}")),
                    )
                    .child(Input::new(&self.rename_input))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb_h(TEXT_FAINT))
                            .child(
                            "Новое имя — внутри той же папки. Enter — подтвердить, Esc — отмена.",
                        ),
                    )
                    .child(
                        h_flex()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                Button::new("rename-cancel")
                                    .label("Отмена")
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.rename_cancel(cx);
                                    })),
                            )
                            .child(
                                Button::new("rename-yes")
                                    .label("Переименовать")
                                    .primary()
                                    .small()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.rename_submit(window, cx);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// Оверлей подтверждения удаления записей из архива.
    pub fn render_delete_confirm_overlay(&self, cx: &mut gpui::Context<Self>) -> AnyElement {
        use gpui_component::button::{Button, ButtonVariants};
        use gpui_component::Sizable as _;
        let Some(indices) = &self.delete_confirm else {
            return div().into_any_element();
        };
        let total_size: u64 = indices
            .iter()
            .filter_map(|i| self.entries.get(*i as usize))
            .map(|e| e.size)
            .sum();
        let desc = format!(
            "Выделено записей: {} ({} в распакованном виде).\nОни будут удалены из архива. Действие нельзя отменить из «Обзора» — восстановить записи можно только из резервной копии архива.",
            indices.len(),
            auraarc_ui::fmt::fmt_size(total_size)
        );
        div()
            .id("delete-confirm-overlay")
            .key_context("Overlay")
            .absolute()
            .inset_0()
            .block_mouse_except_scroll()
            .bg(gpui::rgba(0x00000073))
            .flex()
            .items_center()
            .justify_center()
            .child(
                glass_panel()
                    .w(px(440.0))
                    .p(px(22.0))
                    .gap(px(12.0))
                    .bg(tint(BG_DEEP, 0.97))
                    .v_flex()
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb_h(TEXT))
                            .child("Удалить из архива?"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb_h(TEXT_FAINT))
                            .child(desc),
                    )
                    .child(
                        h_flex()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                Button::new("delete-cancel")
                                    .label("Отмена")
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.delete_confirm_no(cx);
                                    })),
                            )
                            .child(
                                Button::new("delete-yes")
                                    .label("Удалить")
                                    .primary()
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.delete_confirm_yes(cx);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// Карточка свойств записи архива.
    pub fn render_props_overlay(&self, cx: &mut gpui::Context<Self>) -> AnyElement {
        use gpui_component::button::{Button, ButtonVariants};
        use gpui_component::Sizable as _;
        let Some(idx) = self.entry_props else {
            return div().into_any_element();
        };
        let Some(entry) = self.entries.get(idx as usize) else {
            return div().into_any_element();
        };
        let date = auraarc_core::archives::mtime_display(entry.mtime_ft)
            .map(auraarc_ui::fmt::fmt_date)
            .unwrap_or_else(|| "—".to_string());
        let ratio = if !entry.is_dir && entry.size > 0 {
            format!("{:.1}%", entry.packed as f64 * 100.0 / entry.size as f64)
        } else {
            "—".to_string()
        };
        let arc_line = match &self.arc_path {
            Some(p) => format!(
                "{} ({})",
                p.display(),
                if self.arc_method.is_empty() {
                    "метод не определён"
                } else {
                    &self.arc_method
                }
            ),
            None => "архив не открыт".to_string(),
        };
        let lines: [(&str, String); 7] = [
            ("Путь в архиве", entry.path.clone()),
            (
                "Тип",
                if entry.is_dir {
                    "Папка"
                } else {
                    "Файл"
                }
                .to_string(),
            ),
            (
                "Размер",
                if entry.is_dir {
                    "—".to_string()
                } else {
                    auraarc_ui::fmt::fmt_size(entry.size)
                },
            ),
            (
                "Сжатый размер",
                if entry.is_dir {
                    "—".to_string()
                } else {
                    auraarc_ui::fmt::fmt_size(entry.packed)
                },
            ),
            ("Коэффициент", ratio),
            ("Изменён", date),
            ("Архив", arc_line),
        ];
        let mut body = v_flex().gap(px(6.0));
        for (label, value) in lines {
            body = body.child(
                h_flex()
                    .gap(px(10.0))
                    .child(
                        div()
                            .w(px(130.0))
                            .text_size(px(12.0))
                            .text_color(rgb_h(TEXT_FAINT))
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.0))
                            .text_color(rgb_h(TEXT))
                            .child(value),
                    ),
            );
        }
        div()
            .id("props-overlay")
            .key_context("Overlay")
            .absolute()
            .inset_0()
            .block_mouse_except_scroll()
            .bg(gpui::rgba(0x00000073))
            .flex()
            .items_center()
            .justify_center()
            .child(
                glass_panel()
                    .w(px(520.0))
                    .p(px(22.0))
                    .gap(px(12.0))
                    .bg(tint(BG_DEEP, 0.97))
                    .v_flex()
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb_h(TEXT))
                            .child("Свойства записи"),
                    )
                    .child(body)
                    .child(
                        h_flex()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                Button::new("props-close")
                                    .label("Закрыть")
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.entry_props = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("props-extract")
                                    .label("Извлечь эту запись")
                                    .primary()
                                    .small()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let Some(i) = this.entry_props.take() else {
                                            return;
                                        };
                                        this.extract_flow(Some(vec![i]), window, cx);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// Подтверждение открытия исполняемого файла из архива во внешней программе.
    pub fn render_preview_confirm_overlay(&self, cx: &mut gpui::Context<Self>) -> AnyElement {
        use gpui_component::button::{Button, ButtonVariants};
        use gpui_component::Sizable as _;
        let Some(indices) = &self.preview_confirm else {
            return div().into_any_element();
        };
        let mut sorted: Vec<u32> = indices.to_vec();
        sorted.sort_unstable();
        let name = sorted
            .iter()
            .filter_map(|i| self.entries.get(*i as usize))
            .find(|e| !e.is_dir)
            .map(|e| e.path.clone())
            .unwrap_or_default();
        let desc = format!(
            "«{name}» — исполняемый файл. Просмотр извлечёт его во временный каталог и запустит связанную программу. Открывать только если содержимому архива доверяете."
        );
        div()
            .id("preview-confirm-overlay")
            .key_context("Overlay")
            .absolute()
            .inset_0()
            .block_mouse_except_scroll()
            .bg(gpui::rgba(0x00000073))
            .flex()
            .items_center()
            .justify_center()
            .child(
                glass_panel()
                    .w(px(460.0))
                    .p(px(22.0))
                    .gap(px(12.0))
                    .bg(tint(BG_DEEP, 0.97))
                    .v_flex()
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb_h(TEXT))
                            .child("Исполняемый файл"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb_h(TEXT_FAINT))
                            .child(desc),
                    )
                    .child(
                        h_flex()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                Button::new("preview-cancel")
                                    .label("Отмена")
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.preview_confirm_no(cx);
                                    })),
                            )
                            .child(
                                Button::new("preview-yes")
                                    .label("Открыть всё равно")
                                    .primary()
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.preview_confirm_yes(cx);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// Оверлей подробностей операции. Для отдельного окна он открывается
    /// по нажатию на progress в статус-баре и может быть скрыт обратно.
    pub fn render_op_overlay(&self, cx: &mut gpui::Context<Self>) -> AnyElement {
        let Some(id) = self.op_details_open else {
            return div().into_any_element();
        };
        let Some(op) = self.operations.get(&id) else {
            return div().into_any_element();
        };
        // Статус считает общий модуль: честная фаза, шкалы и подписи.
        // Раньше оверлей сам выводил проценты из байтов и показывал 99% в
        // «Сохранение архива» — теперь проценты только там, где они есть.
        let status = op.status();
        let elapsed = op.started.elapsed().as_secs_f32();
        let activity_text = status.activity_text(std::time::Duration::from_secs_f32(elapsed));
        let current_bytes = op.file_bytes_done;
        let operation_partial = if op.done { 0 } else { current_bytes };
        let estimated_done = op.bytes_done.saturating_add(operation_partial);
        let speed = if elapsed > 0.5 && !status.quiet && !status.paused {
            estimated_done as f64 / elapsed as f64
        } else {
            0.0
        };
        let eta_text = if matches!(status.overall, BarMode::Fill(_))
            && !status.quiet
            && !status.paused
        {
            estimate_eta_seconds(op.bytes_total, estimated_done, elapsed, op.done).map(|seconds| {
                if seconds < 60.0 {
                    format!("~{:.0} с", seconds)
                } else {
                    format!(
                        "~{}:{:02}",
                        (seconds / 60.0) as u32,
                        (seconds % 60.0) as u32
                    )
                }
            })
        } else {
            None
        };

        let status_detail = if op.file.is_empty() {
            status.headline.clone()
        } else {
            format!("{}: {}", status.headline, format_file(&op.file, 46))
        };
        let mut overall_text = match status.phase {
            OpPhase::Writing
            | OpPhase::Syncing
            | OpPhase::Splitting
            | OpPhase::Committing
            | OpPhase::Linking
            | OpPhase::Done => status.overall_label.clone(),
            _ => match op.bytes_total.filter(|total| *total > 0) {
                Some(total) => format!(
                    "{} из {}",
                    fmt_bytes(estimated_done.min(total)),
                    fmt_bytes(total)
                ),
                None => op
                    .entries_total
                    .filter(|total| *total > 0)
                    .map(|total| format!("{} / {} файлов", op.index.min(total), total))
                    .unwrap_or_default(),
            },
        };
        if matches!(status.overall, BarMode::Fill(_))
            && !status.quiet
            && !status.paused
            && speed > 1.0
        {
            overall_text.push_str(&format!(" · {:.1} МБ/с", speed / 1024.0 / 1024.0));
        }
        if let Some(eta) = eta_text {
            overall_text.push_str(&format!(" · осталось {}", eta));
        }
        let file_text = match status.detail {
            Some(BarMode::Fill(_)) => match op.file_size.filter(|size| *size > 0) {
                Some(size) => format!(
                    "{} · {} / {}",
                    status.detail_caption,
                    fmt_bytes(current_bytes.min(size)),
                    fmt_bytes(size)
                ),
                None => status.detail_caption.clone(),
            },
            Some(BarMode::Indeterminate) => {
                if status.detail_label.is_empty() || status.detail_label == status.detail_caption {
                    status.detail_caption.clone()
                } else {
                    format!("{} · {}", status.detail_caption, status.detail_label)
                }
            }
            None => String::new(),
        };
        // Замерший процент при молчащем ядре не рисуем: общая шкала
        // становится бегущей, пока известные байты остаются в подписи.
        let overall_mode = if status.quiet {
            BarMode::Indeterminate
        } else {
            status.overall
        };
        let overall_progress = match overall_mode {
            BarMode::Fill(percent) => {
                gpui_component::progress::Progress::new("op-overall-progress").value(percent)
            }
            BarMode::Indeterminate => {
                gpui_component::progress::Progress::new("op-overall-progress").loading(true)
            }
        };
        let file_progress = status.detail.map(|mode| match mode {
            BarMode::Fill(percent) => {
                gpui_component::progress::Progress::new("op-file-progress").value(percent)
            }
            BarMode::Indeterminate => {
                gpui_component::progress::Progress::new("op-file-progress").loading(true)
            }
        });
        let paused = op.pause.load(std::sync::atomic::Ordering::SeqCst);
        let cancelling = op.cancel.load(std::sync::atomic::Ordering::SeqCst);
        let label = op.label.clone();
        let can_pause = !cancelling;

        div()
            .id("op-overlay")
            .key_context("Overlay")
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
                    .gap(px(12.0))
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
                                h_flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(rgb_h(TEXT_FAINT))
                                            .child(activity_text),
                                    )
                                    .child(
                                        div()
                                            .id("op-details-hide")
                                            .cursor_pointer()
                                            .text_size(px(11.0))
                                            .text_color(rgb_h(CYAN))
                                            .hover(|style| style.text_color(rgb_h(TEXT)))
                                            .child("Скрыть")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.op_details_open = None;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .children(file_progress.map(|progress| {
                        v_flex()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(rgb_h(TEXT_FAINT))
                                    .child(file_text.clone()),
                            )
                            .child(progress)
                    }))
                    .child(
                        v_flex()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(rgb_h(TEXT_FAINT))
                                    .child("Операция целиком"),
                            )
                            .child(overall_progress),
                    )
                    .child(
                        v_flex()
                            .gap(px(3.0))
                            .children((!status_detail.is_empty()).then(|| {
                                div()
                                    .text_size(px(12.0))
                                    .text_color(rgb_h(TEXT_DIM))
                                    .child(status_detail.clone())
                            }))
                            .children((!overall_text.is_empty()).then(|| {
                                div()
                                    .text_size(px(12.0))
                                    .text_color(rgb_h(TEXT_FAINT))
                                    .child(std::mem::take(&mut overall_text))
                            })),
                    )
                    .child(
                        h_flex()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("op-pause")
                                    .px(px(12.0))
                                    .py(px(7.0))
                                    .rounded(px(6.0))
                                    .bg(tint(CYAN, 0.12))
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .text_color(rgb_h(CYAN))
                                    .child(if paused {
                                        "Продолжить"
                                    } else {
                                        "Пауза"
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if can_pause {
                                            this.toggle_pause_operation(id, cx);
                                        }
                                    })),
                            )
                            .child(
                                div()
                                    .id("op-cancel")
                                    .px(px(12.0))
                                    .py(px(7.0))
                                    .rounded(px(6.0))
                                    .bg(tint(CYAN, 0.12))
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .text_color(rgb_h(CYAN))
                                    .child(if cancelling {
                                        "Отмена…"
                                    } else {
                                        "Отменить операцию"
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.cancel_operation(id, cx);
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(14.0))
                    .text_size(px(11.5))
                    .text_color(rgb_h(TEXT_FAINT))
                    .child("Операция выполняется отдельно — окно можно скрыть"),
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

#[cfg(test)]
mod eta_tests {
    use super::estimate_eta_seconds;

    #[test]
    fn one_large_file_has_eta_before_any_file_is_completed() {
        // bytes_done файлов = 0, но текущий файл уже отчитался о 250/1000 байт.
        assert_eq!(
            estimate_eta_seconds(Some(1_000), 250, 10.0, false),
            Some(30.0)
        );
    }

    #[test]
    fn eta_is_omitted_without_rate_or_for_completed_work() {
        assert_eq!(estimate_eta_seconds(Some(1_000), 0, 10.0, false), None);
        assert_eq!(estimate_eta_seconds(None, 250, 10.0, false), None);
        assert_eq!(estimate_eta_seconds(Some(1_000), 250, 0.5, false), None);
        assert_eq!(estimate_eta_seconds(Some(1_000), 1_000, 10.0, true), None);
    }
}
