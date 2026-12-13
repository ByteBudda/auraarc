//! Compact GPUI progress window for archive operations.

use std::sync::Arc;

use gpui::{
    div, prelude::*, px, relative, AnyElement, Context, FontWeight, IntoElement, ParentElement,
    Render, Styled, Window, WindowControlArea,
};
use gpui_component::{h_flex, v_flex};

use crate::cliwin::{Shared, UiState};
use crate::op_status::{BarMode, OpHint, OpPhase, OperationStatus};
use auraarc_ui::i18n::{tr, trf};
use auraarc_ui::theme::{
    rgb_h, tint, ACCENT, BAD, BG, LINE, MUTED, PANEL, RAISED, SIDE, SUB, TEXT,
};

pub(crate) struct ProgressView {
    shared: Arc<Shared>,
    header: String,
    source: String,
    destination: Option<String>,
}

impl ProgressView {
    pub(crate) fn new(shared: Arc<Shared>, header: String, subtitle: String) -> Self {
        let (source, destination) = split_route(&subtitle);
        Self {
            shared,
            header,
            source,
            destination,
        }
    }

    fn render_titlebar(&self, maximized: bool) -> impl IntoElement {
        h_flex()
            .w_full()
            .h(px(36.0))
            .min_h(px(36.0))
            .items_center()
            .bg(rgb_h(SIDE))
            .border_b_1()
            .border_color(rgb_h(LINE))
            .child(
                h_flex()
                    .id("progress-title-drag")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .px(px(12.0))
                    .items_center()
                    .gap(px(9.0))
                    .window_control_area(WindowControlArea::Drag)
                    .child(div().size(px(7.0)).rounded_full().bg(rgb_h(ACCENT)))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb_h(TEXT))
                            .child("AuraArc"),
                    )
                    .child(div().h(px(15.0)).w(px(1.0)).bg(rgb_h(LINE)))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(rgb_h(SUB))
                            .child(self.header.clone()),
                    ),
            )
            .child(titlebar_control(
                "progress-title-minimize",
                WindowControlArea::Min,
                "—",
                false,
            ))
            .child(titlebar_maximize_control(maximized))
            .child(titlebar_control(
                "progress-title-close",
                WindowControlArea::Close,
                "×",
                true,
            ))
    }

    /// Строка маршрута: путь источника/назначения и честная подпись фазы.
    /// Проценты показываются только там, где у ядра есть точная доля.
    fn render_route(&self, status: &OperationStatus, animation: f32) -> impl IntoElement {
        let mut route = h_flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(8.0))
            .child(path_token("progress-route-source", &self.source));

        if let Some(destination) = &self.destination {
            route = route
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(rgb_h(MUTED))
                        .child("→"),
                )
                .child(path_token("progress-route-destination", destination));
        }

        // Точка «жизни»: дышит, пока операция активна, и гаснет после итога.
        if status.phase.is_active() {
            let breath = triangle_wave(crate::op_status::progress_emblem_offset(animation, 1.6));
            route = route.child(
                div()
                    .flex_none()
                    .size(px(6.0))
                    .rounded_full()
                    .bg(rgb_h(ACCENT))
                    .opacity(0.25 + 0.75 * breath),
            );
        }

        let label = if status.overall_label.is_empty() {
            "—".to_string()
        } else {
            status.overall_label.clone()
        };
        let wide = label.chars().count() > 6;
        h_flex()
            .w_full()
            .h(px(24.0))
            .min_h(px(24.0))
            .items_center()
            .gap(px(10.0))
            .child(route)
            .child(
                div()
                    .flex_none()
                    .w(px(if wide { 150.0 } else { 48.0 }))
                    .truncate()
                    .text_size(px(if wide { 11.0 } else { 14.0 }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb_h(ACCENT))
                    .text_right()
                    .child(label),
            )
    }

    /// Карточка прогресса: общая шкала и (когда ядро даёт точные байты)
    /// подробная шкала текущей записи. Ложных процентов здесь нет.
    fn render_progress_card(
        &self,
        snapshot: &UiState,
        status: &OperationStatus,
        animation: f32,
    ) -> impl IntoElement {
        let per_file_phase = matches!(status.phase, OpPhase::Packing | OpPhase::Preparing);
        let files = if snapshot.entries_total > 0 && per_file_phase {
            trf(
                "prog_files_suffix",
                &[
                    &(snapshot.entries_done.min(snapshot.entries_total)).to_string(),
                    &(snapshot.entries_total).to_string(),
                ],
            )
        } else {
            String::new()
        };
        let current_file = if snapshot.file.is_empty() {
            status.headline.clone()
        } else {
            truncate_from_start(&snapshot.file, 48)
        };
        let current_full_path = if snapshot.file.is_empty() {
            None
        } else {
            Some(snapshot.file.clone())
        };

        // Тишина ядра: не застывшая шкала со старым процентом, а бегущая
        // полоса и известные байты/этап без выдуманных цифр.
        let overall_mode = if status.quiet {
            BarMode::Indeterminate
        } else {
            status.overall
        };
        let overall_label = if status.quiet && matches!(status.overall, BarMode::Fill(_)) {
            "…".to_string()
        } else {
            status.overall_label.clone()
        };

        let mut card = v_flex()
            .id("progress-progress-card")
            .w_full()
            .p(px(9.0))
            .gap(px(4.0))
            .bg(rgb_h(PANEL))
            .border_1()
            .border_color(rgb_h(LINE))
            .rounded(px(8.0))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb_h(SUB))
                            .child(format!("{}{files}", status.headline)),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb_h(TEXT))
                            .child(if overall_label.is_empty() {
                                "—".to_string()
                            } else {
                                overall_label.clone()
                            }),
                    ),
            )
            .child(status_bar(
                "progress-overall-bar",
                overall_mode,
                5.0,
                animation,
            ));

        if let Some(detail) = status.detail {
            let caption = if status.detail_caption.is_empty() {
                tr("prog_working").to_string()
            } else {
                status.detail_caption.clone()
            };
            card = card
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(10.0))
                                .text_color(rgb_h(MUTED))
                                .child(caption),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(rgb_h(SUB))
                                .child(status.detail_label.clone()),
                        ),
                )
                .child(status_bar(
                    "progress-current-file-bar",
                    detail,
                    4.0,
                    animation,
                ));
        } else if status.quiet {
            card = card.child(
                div()
                    .text_size(px(10.0))
                    .text_color(rgb_h(MUTED))
                    .child(tr("prog_working")),
            );
        }

        if per_file_phase {
            let mut file_name = div()
                .id("progress-current-file")
                .min_w_0()
                .flex_1()
                .truncate()
                .text_size(px(11.0))
                .text_color(rgb_h(SUB));
            if let Some(full_path) = current_full_path {
                file_name = file_name
                    .tooltip(move |_, cx| cx.new(|_| FullPathTooltip(full_path.clone())).into());
            }
            card = card.child(file_name.child(current_file));
        }

        // Замена файла/привязка uid — короткая, но критичная фаза: честно
        // предупреждаем, что закрывать окно в этот момент не стоит.
        if status.hint == OpHint::KeepAppOpen {
            card = card.child(
                div()
                    .text_size(px(9.5))
                    .text_color(rgb_h(MUTED))
                    .child(tr("prog_do_not_close")),
            );
        }

        card
    }

    /// Нижние карточки: только известные величины. Во время записи архива,
    /// нарезки и замены файла скорость/ETA скрываются — ядро их не считает.
    fn render_metrics(&self, snapshot: &UiState, status: &OperationStatus) -> impl IntoElement {
        let finalizing = matches!(
            status.phase,
            OpPhase::Writing
                | OpPhase::Syncing
                | OpPhase::Splitting
                | OpPhase::Committing
                | OpPhase::Linking
        );
        let estimate = self.shared.estimate_bytes();
        let elapsed_secs = self.shared.elapsed_secs();
        let elapsed_secs_f = elapsed_secs as f64;
        // Скорость и ETA — только при честной доле и живой связи с ядром:
        // в записи архива, на паузе и в тихой фазе это были бы выдумки.
        let speed_mib = if elapsed_secs_f > 0.5
            && matches!(status.overall, BarMode::Fill(_))
            && !status.quiet
            && !status.paused
        {
            estimate / 1_048_576.0 / elapsed_secs_f
        } else {
            0.0
        };
        let processed = if finalizing || snapshot.done {
            trf(
                "prog_mb",
                &[&(format_mb(snapshot.file_bytes_done)).to_string()],
            )
        } else if snapshot.bytes_total > 0 {
            trf(
                "prog_mb_of",
                &[
                    &(format_mb(estimate as u64)).to_string(),
                    &(format_mb(snapshot.bytes_total)).to_string(),
                ],
            )
        } else if snapshot.entries_total > 0 {
            format!(
                "{} / {}",
                snapshot.entries_done.min(snapshot.entries_total),
                snapshot.entries_total
            )
        } else {
            "—".to_string()
        };
        let speed = if finalizing || snapshot.done || speed_mib <= 0.0 {
            "—".to_string()
        } else {
            trf("prog_mb_s", &[&(format_speed(speed_mib)).to_string()])
        };
        let elapsed = format_duration(elapsed_secs);
        let eta = if finalizing || snapshot.done {
            "—".to_string()
        } else if let BarMode::Fill(percent) = status.overall {
            if speed_mib > 0.0 && percent > 0.0 && percent < 100.0 {
                let remain = (snapshot.bytes_total as f64 - estimate).max(0.0);
                let seconds = (remain / (speed_mib * 1_048_576.0)).ceil() as u64;
                format!("~{}", format_duration(seconds))
            } else {
                "—".to_string()
            }
        } else {
            "—".to_string()
        };
        // Когда ядро молчит, вместо остановившегося ETA показывается честная
        // подпись «Работает…», а часы «Прошло» продолжают идти.
        let (tail_label, tail_value) = if status.quiet {
            (tr("prog_status_label"), tr("prog_working").to_string())
        } else {
            (tr("prog_remaining_label"), eta)
        };

        h_flex()
            .w_full()
            .h(px(30.0))
            .min_h(px(30.0))
            .items_center()
            .child(metric(
                if finalizing {
                    tr("prog_written_label")
                } else {
                    tr("prog_processed_label")
                },
                &processed,
            ))
            .child(metric_divider())
            .child(metric(tr("prof_speed"), &speed))
            .child(metric_divider())
            .child(metric(tr("prog_elapsed_label"), &elapsed))
            .child(metric_divider())
            .child(metric(tail_label, &tail_value))
    }

    fn render_actions(&self, snapshot: &UiState, cx: &mut Context<Self>) -> impl IntoElement {
        let paused = self.shared.is_paused();
        let cancelling = self.shared.is_cancelling();
        let done = snapshot.done;

        let background = div()
            .id("progress-background")
            .h(px(30.0))
            .px(px(11.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .border_1()
            .border_color(rgb_h(LINE))
            .bg(rgb_h(RAISED))
            .cursor_pointer()
            .hover(|style| style.bg(rgb_h(SIDE)))
            .text_size(px(11.0))
            .text_color(rgb_h(SUB))
            .on_click(cx.listener(|this, _, window, _| {
                this.shared.mark_hidden();
                window.minimize_window();
            }))
            .child(tr("prog_to_background"));

        let pause_button = if done || cancelling {
            div()
                .id("progress-pause-disabled")
                .h(px(30.0))
                .px(px(11.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .border_1()
                .border_color(rgb_h(LINE))
                .bg(rgb_h(SIDE))
                .text_size(px(11.0))
                .text_color(rgb_h(MUTED))
                .child(if paused {
                    tr("btn_continue")
                } else {
                    tr("act_pause")
                })
                .into_any_element()
        } else {
            div()
                .id("progress-pause")
                .h(px(30.0))
                .px(px(11.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .border_1()
                .border_color(tint(ACCENT, 0.35))
                .bg(tint(ACCENT, 0.11))
                .cursor_pointer()
                .hover(|style| style.bg(tint(ACCENT, 0.20)))
                .text_size(px(11.0))
                .text_color(rgb_h(ACCENT))
                .on_click(cx.listener(|this, _, _, cx| {
                    let paused = !this.shared.is_paused();
                    this.shared.set_paused_state(paused);
                    cx.notify();
                }))
                .child(if paused {
                    tr("btn_continue")
                } else {
                    tr("act_pause")
                })
                .into_any_element()
        };

        let cancel_button = if done || cancelling {
            div()
                .id("progress-cancel-disabled")
                .h(px(30.0))
                .px(px(11.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .border_1()
                .border_color(tint(BAD, 0.24))
                .bg(tint(BAD, 0.07))
                .text_size(px(11.0))
                .text_color(if done { rgb_h(MUTED) } else { rgb_h(BAD) })
                .child(if cancelling {
                    tr("btn_cancelling")
                } else {
                    tr("btn_cancel")
                })
                .into_any_element()
        } else {
            div()
                .id("progress-cancel")
                .h(px(30.0))
                .px(px(11.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .border_1()
                .border_color(tint(BAD, 0.32))
                .bg(tint(BAD, 0.10))
                .cursor_pointer()
                .hover(|style| style.bg(tint(BAD, 0.18)))
                .text_size(px(11.0))
                .text_color(rgb_h(BAD))
                .on_click(cx.listener(|this, _, _, cx| {
                    // Окно НЕ закрываем мгновенно: работник ещё выполняет
                    // очистку cancelling-пути, и пользователь должен видеть
                    // этап «Отмена…». Закроет окно refresh-цикл cliwin по
                    // can_close() после done от воркера.
                    this.shared.request_cancel();
                    cx.notify();
                }))
                .child(tr("btn_cancel"))
                .into_any_element()
        };

        h_flex()
            .w_full()
            .h(px(30.0))
            .min_h(px(30.0))
            .items_center()
            .justify_end()
            .gap(px(7.0))
            .child(background)
            .child(pause_button)
            .child(cancel_button)
    }
}

impl Render for ProgressView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // При cancelling окно не закрываем здесь: воркер ещё выполняет
        // очистку. Закрытие — refresh-цикл cliwin по can_close() (done).
        // Явное закрытие пользователем (крестик/×) по-прежнему работает
        // через WindowControlArea::Close → on_window_should_close.
        let snapshot = self.shared.snapshot();
        let status = self.shared.status();
        let animation = self.shared.elapsed().as_secs_f32();
        let maximized = window.is_maximized();

        v_flex()
            .id("progress-window")
            .size_full()
            .overflow_hidden()
            .bg(rgb_h(BG))
            .border_1()
            .border_color(rgb_h(LINE))
            .child(self.render_titlebar(maximized))
            .child(
                v_flex()
                    .id("progress-window-body")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(px(14.0))
                    .py(px(8.0))
                    .gap(px(6.0))
                    .child(self.render_route(&status, animation))
                    .child(self.render_progress_card(&snapshot, &status, animation))
                    .child(self.render_metrics(&snapshot, &status))
                    .child(div().flex_1())
                    .child(self.render_actions(&snapshot, cx)),
            )
    }
}

fn path_token(id: &'static str, full_path: &str) -> impl IntoElement {
    let label = path_leaf(full_path);
    let full_path = full_path.to_string();
    div()
        .id(id)
        .flex_1()
        .min_w_0()
        .truncate()
        .text_size(px(11.0))
        .text_color(rgb_h(TEXT))
        .tooltip(move |_, cx| cx.new(|_| FullPathTooltip(full_path.clone())).into())
        .child(label)
}

fn titlebar_control(
    id: &'static str,
    area: WindowControlArea,
    glyph: &'static str,
    close: bool,
) -> impl IntoElement {
    let base = div()
        .id(id)
        .w(px(42.0))
        .h(px(35.0))
        .flex()
        .items_center()
        .justify_center()
        .window_control_area(area)
        .text_size(px(16.0))
        .text_color(rgb_h(SUB));

    if close {
        base.hover(|style| style.bg(tint(BAD, 0.24)).text_color(rgb_h(BAD)))
            .child(glyph)
    } else {
        base.hover(|style| style.bg(rgb_h(RAISED)).text_color(rgb_h(TEXT)))
            .child(glyph)
    }
}

fn titlebar_maximize_control(maximized: bool) -> impl IntoElement {
    let icon: AnyElement = if maximized {
        div()
            .relative()
            .w(px(14.0))
            .h(px(14.0))
            .child(
                div()
                    .absolute()
                    .top(px(0.0))
                    .right(px(0.0))
                    .w(px(9.0))
                    .h(px(9.0))
                    .border_1()
                    .border_color(rgb_h(SUB))
                    .bg(rgb_h(SIDE)),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(0.0))
                    .left(px(0.0))
                    .w(px(9.0))
                    .h(px(9.0))
                    .border_1()
                    .border_color(rgb_h(SUB))
                    .bg(rgb_h(SIDE)),
            )
            .into_any_element()
    } else {
        div()
            .w(px(10.0))
            .h(px(10.0))
            .border_1()
            .border_color(rgb_h(SUB))
            .into_any_element()
    };

    div()
        .id("progress-title-maximize")
        .w(px(42.0))
        .h(px(35.0))
        .flex()
        .items_center()
        .justify_center()
        .window_control_area(WindowControlArea::Max)
        .hover(|style| style.bg(rgb_h(RAISED)).text_color(rgb_h(TEXT)))
        .child(icon)
}

/// Шкала по режиму: точная доля или «скачок» активности.
fn status_bar(
    id: &'static str,
    mode: crate::op_status::BarMode,
    height: f32,
    animation: f32,
) -> AnyElement {
    match mode {
        crate::op_status::BarMode::Fill(percent) => {
            progress_bar(id, percent, height).into_any_element()
        }
        crate::op_status::BarMode::Indeterminate => {
            progress_bar_pulse(id, height, animation).into_any_element()
        }
    }
}

/// Треугольная волна 0..=1 из позиции 0..=100: плавное «дыхание» без скачков.
fn triangle_wave(offset: f32) -> f32 {
    let t = (offset / 100.0).clamp(0.0, 1.0);
    if t < 0.5 {
        t * 2.0
    } else {
        (1.0 - t) * 2.0
    }
}

fn progress_bar(id: &'static str, percent: f32, height: f32) -> impl IntoElement {
    let fraction = (percent.clamp(0.0, 100.0) / 100.0).clamp(0.0, 1.0);
    div()
        .id(id)
        .relative()
        .w_full()
        .h(px(height))
        .rounded_full()
        .overflow_hidden()
        .bg(rgb_h(LINE))
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .left(px(0.0))
                .h_full()
                .w(relative(fraction))
                .rounded_full()
                .bg(rgb_h(ACCENT)),
        )
}

/// «Скачок» indeterminate-полосы: положение считает общий op_status, поэтому
/// анимация одинакова во всех представлениях и замирает после завершения.
fn progress_bar_pulse(id: &'static str, height: f32, elapsed_secs: f32) -> impl IntoElement {
    let mut bar = div()
        .id(id)
        .relative()
        .w_full()
        .h(px(height))
        .rounded_full()
        .overflow_hidden()
        .bg(rgb_h(LINE));
    let (start, end) = crate::op_status::pulse_span(elapsed_secs, 1.6);
    let width = ((end - start) / 100.0).clamp(0.02, 1.0);
    let left = (start / 100.0).clamp(0.0, 1.0 - width);
    bar = bar.child(
        div()
            .absolute()
            .top(px(0.0))
            .left(relative(left))
            .h_full()
            .w(relative(width))
            .rounded_full()
            .bg(rgb_h(ACCENT)),
    );
    bar
}

fn metric(label: &str, value: &str) -> impl IntoElement {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap(px(1.0))
        .child(
            div()
                .truncate()
                .text_size(px(9.0))
                .text_color(rgb_h(MUTED))
                .child(label.to_string()),
        )
        .child(
            div()
                .truncate()
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb_h(TEXT))
                .child(value.to_string()),
        )
}

fn metric_divider() -> impl IntoElement {
    div().mx(px(7.0)).w(px(1.0)).h(px(19.0)).bg(rgb_h(LINE))
}

struct FullPathTooltip(String);

impl Render for FullPathTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(440.0))
            .p(px(8.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(rgb_h(LINE))
            .bg(rgb_h(RAISED))
            .text_size(px(11.0))
            .text_color(rgb_h(TEXT))
            .child(self.0.clone())
    }
}

fn split_route(subtitle: &str) -> (String, Option<String>) {
    match subtitle.split_once('→') {
        Some((source, destination)) => (
            source.trim().to_string(),
            Some(destination.trim().to_string()),
        ),
        None => (subtitle.trim().to_string(), None),
    }
}

fn path_leaf(value: &str) -> String {
    let value = value.trim();
    // Протокол с продюсерами subtitle вне фазы 2 (state/cli пока пишут
    // по-русски): разделитель разреза остаётся русским литералом, а
    // собранный обратно текст уже идёт через trf (prog_and_more).
    let (path, extra) = value
        .split_once(" и ещё ")
        .map(|(path, extra)| (path, Some(extra)))
        .unwrap_or((value, None));
    let path = path.trim().trim_end_matches(['\\', '/']);
    let leaf = path
        .rsplit(['\\', '/'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path);
    match extra {
        Some(extra) => trf(
            "prog_and_more",
            &[&(leaf).to_string(), &(extra).to_string()],
        ),
        None => leaf.to_string(),
    }
}

/// Keep the useful tail of a long path. When possible, preserve the full filename;
/// if the filename itself is exceptionally long, retain its ending (including its
/// extension) rather than an unhelpful prefix.
fn truncate_from_start(path: &str, max_chars: usize) -> String {
    let chars: Vec<char> = path.chars().collect();
    let max_chars = max_chars.max(3);
    if chars.len() <= max_chars {
        return path.to_string();
    }

    let file_start = chars
        .iter()
        .rposition(|ch| *ch == '/' || *ch == '\\')
        .map(|index| index + 1)
        .unwrap_or(0);
    let file_len = chars.len().saturating_sub(file_start);
    let visible_chars = max_chars - 1;

    if file_len >= visible_chars {
        let tail: String = chars[chars.len() - visible_chars..].iter().collect();
        return format!("…{tail}");
    }

    let before_budget = visible_chars.saturating_sub(file_len + 1);
    let start = file_start.saturating_sub(before_budget);
    let tail: String = chars[start..].iter().collect();
    format!("…{tail}")
}

fn format_mb(bytes: u64) -> String {
    let mib = bytes as f64 / 1_048_576.0;
    let formatted = if mib >= 100.0 {
        format!("{mib:.0}")
    } else {
        format!("{mib:.1}")
    };
    formatted.replace('.', ",")
}

fn format_speed(mib_per_second: f64) -> String {
    let formatted = if mib_per_second >= 100.0 {
        format!("{mib_per_second:.0}")
    } else {
        format!("{mib_per_second:.1}")
    };
    formatted.replace('.', ",")
}

fn format_duration(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

#[cfg(test)]
mod tests {
    use super::{path_leaf, split_route, truncate_from_start};

    #[test]
    fn route_paths_are_kept_separately_for_tooltips() {
        let (source, destination) = split_route(r"C:\archive\source.zip → D:\output\folder");
        assert_eq!(source, r"C:\archive\source.zip");
        assert_eq!(destination.as_deref(), Some(r"D:\output\folder"));
    }

    #[test]
    fn route_leaf_shows_source_and_destination_names() {
        assert_eq!(path_leaf(r"C:\archive\source.zip"), "source.zip");
        assert_eq!(path_leaf(r"D:\output\folder\"), "folder");
    }

    #[test]
    fn current_file_truncation_keeps_filename_and_extension() {
        let short = truncate_from_start(r"C:\one\two\very-useful-name.tar.zst", 28);
        assert!(short.starts_with('…'));
        assert!(short.ends_with(r"very-useful-name.tar.zst"));

        let long_filename = truncate_from_start(&format!("{}example.tar.zst", "x".repeat(80)), 24);
        assert!(long_filename.starts_with('…'));
        assert!(long_filename.ends_with("example.tar.zst"));
    }
}
