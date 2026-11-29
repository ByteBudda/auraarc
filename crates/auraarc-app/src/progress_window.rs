//! Compact GPUI progress window for archive operations.

use std::sync::Arc;

use gpui::{
    div, prelude::*, px, relative, AnyElement, Context, FontWeight, IntoElement, ParentElement,
    Render, Styled, Window, WindowControlArea,
};
use gpui_component::{h_flex, v_flex};

use crate::cliwin::{Shared, UiState};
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

    fn render_route(
        &self,
        percent: Option<f32>,
        finalizing: bool,
        stage: &str,
    ) -> impl IntoElement {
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

        h_flex()
            .w_full()
            .h(px(24.0))
            .min_h(px(24.0))
            .items_center()
            .gap(px(10.0))
            .child(route)
            .child(
                div()
                    .w(px(if finalizing { 128.0 } else { 48.0 }))
                    .text_size(px(if finalizing { 11.0 } else { 14.0 }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb_h(ACCENT))
                    .text_right()
                    .child(if finalizing {
                        finalizing_label(stage).to_string()
                    } else {
                        percent
                            .map(|value| format!("{value:.0}%"))
                            .unwrap_or_else(|| "—".to_string())
                    }),
            )
    }

    fn render_progress_card(
        &self,
        snapshot: &UiState,
        overall_percent: Option<f32>,
        file_percent: Option<f32>,
        finalizing: bool,
        animation_elapsed: f32,
    ) -> impl IntoElement {
        let files = if snapshot.entries_total > 0 {
            format!(
                " · {} / {} файлов",
                snapshot.entries_done.min(snapshot.entries_total),
                snapshot.entries_total
            )
        } else {
            String::new()
        };
        let current_file = if snapshot.file.is_empty() {
            if snapshot.stage.is_empty() {
                "Ожидание файла".to_string()
            } else {
                snapshot.stage.clone()
            }
        } else {
            truncate_from_start(&snapshot.file, 48)
        };
        let current_full_path = if snapshot.file.is_empty() {
            None
        } else {
            Some(snapshot.file.clone())
        };
        let file_pct = if finalizing {
            format!("{} МБ записано", format_mb(snapshot.file_bytes_done))
        } else {
            file_percent
                .map(|value| format!("{value:.0}%"))
                .unwrap_or_else(|| "—".to_string())
        };
        let overall_bar = if finalizing {
            progress_bar_indeterminate("progress-overall-bar", 5.0, animation_elapsed)
                .into_any_element()
        } else {
            progress_bar("progress-overall-bar", overall_percent.unwrap_or(0.0), 5.0)
                .into_any_element()
        };
        let file_bar = if finalizing {
            progress_bar_indeterminate("progress-current-file-bar", 4.0, animation_elapsed)
                .into_any_element()
        } else {
            progress_bar("progress-current-file-bar", file_percent.unwrap_or(0.0), 4.0)
                .into_any_element()
        };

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
        file_name = file_name.child(current_file);

        v_flex()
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
                            .child(if finalizing {
                                format!("{}{files}", finalizing_heading(&snapshot.stage))
                            } else {
                                format!("Общий прогресс{files}")
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb_h(TEXT))
                            .child(if finalizing {
                                finalizing_label(&snapshot.stage).to_string()
                            } else {
                                overall_percent
                                    .map(|value| format!("{value:.0}%"))
                                    .unwrap_or_else(|| "—".to_string())
                            }),
                    ),
            )
            .child(overall_bar)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(rgb_h(MUTED))
                            .child(if finalizing {
                                finalizing_detail(&snapshot.stage)
                            } else {
                                "Текущий файл"
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(rgb_h(SUB))
                            .child(file_pct),
                    ),
            )
            .child(file_name)
            .child(file_bar)
    }

    fn render_metrics(&self, snapshot: &UiState, finalizing: bool) -> impl IntoElement {
        let estimate = self.shared.estimate_bytes();
        let elapsed = self.shared.elapsed().as_secs_f64();
        let speed_mib = if elapsed > 0.5 {
            estimate / 1_048_576.0 / elapsed
        } else {
            0.0
        };
        let processed = if finalizing {
            format!("{} МБ", format_mb(snapshot.file_bytes_done))
        } else if snapshot.bytes_total > 0 {
            format!(
                "{} / {} МБ",
                format_mb(estimate as u64),
                format_mb(snapshot.bytes_total)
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
            format!("{} МБ/с", format_speed(speed_mib))
        };
        let elapsed = format_duration(self.shared.elapsed_secs());
        let eta = if finalizing || snapshot.done {
            "—".to_string()
        } else if speed_mib > 0.0
            && snapshot.bytes_total > 0
            && self.shared.percent() > 0.0
            && self.shared.percent() < 100.0
        {
            let remain = (snapshot.bytes_total as f64 - estimate).max(0.0);
            let seconds = (remain / (speed_mib * 1_048_576.0)).ceil() as u64;
            format!("~{}", format_duration(seconds))
        } else {
            "—".to_string()
        };

        h_flex()
            .w_full()
            .h(px(30.0))
            .min_h(px(30.0))
            .items_center()
            .child(metric(
                if finalizing { "Записано" } else { "Обработано" },
                &processed,
            ))
            .child(metric_divider())
            .child(metric("Скорость", &speed))
            .child(metric_divider())
            .child(metric("Прошло", &elapsed))
            .child(metric_divider())
            .child(metric("Осталось", &eta))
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
            .child("В фон");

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
                    "Продолжить"
                } else {
                    "Пауза"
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
                    "Продолжить"
                } else {
                    "Пауза"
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
                    "Отмена…"
                } else {
                    "Отмена"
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
                .on_click(cx.listener(|this, _, window, cx| {
                    this.shared.request_cancel();
                    cx.notify();
                    window.remove_window();
                }))
                .child("Отмена")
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
        if self.shared.is_cancelling() {
            // GuiWindow::request_cancel can originate from the parent window;
            // close this view on its next render while the worker unwinds.
            window.remove_window();
        }
        let snapshot = self.shared.snapshot();
        let has_overall = snapshot.done || snapshot.bytes_total > 0 || snapshot.entries_total > 0;
        let finalizing = crate::cliwin::is_finalizing_snapshot(&snapshot);
        let overall_percent = if snapshot.done {
            100.0
        } else {
            self.shared.percent().clamp(0.0, 100.0)
        };
        let overall_label_percent = (has_overall && !finalizing).then_some(overall_percent);
        let file_percent = if finalizing {
            None
        } else if snapshot.done || snapshot.file_done {
            Some(100.0)
        } else {
            snapshot
                .file_size
                .filter(|size| *size > 0)
                .map(|_| self.shared.file_percent().clamp(0.0, 100.0))
        };
        let animation_elapsed = self.shared.elapsed().as_secs_f32();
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
                    .child(self.render_route(
                        overall_label_percent,
                        finalizing,
                        &snapshot.stage,
                    ))
                    .child(self.render_progress_card(
                        &snapshot,
                        overall_label_percent,
                        file_percent,
                        finalizing,
                        animation_elapsed,
                    ))
                    .child(self.render_metrics(&snapshot, finalizing))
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

fn finalizing_heading(stage: &str) -> &'static str {
    match stage {
        "Сохранение томов" => "Сохранение томов",
        "Синхронизация с диском" => "Синхронизация архива",
        _ => "Сохранение архива",
    }
}

fn finalizing_label(stage: &str) -> &'static str {
    match stage {
        "Сохранение томов" => "Сохранение томов…",
        "Синхронизация с диском" => "Синхронизация…",
        _ => "Сохранение…",
    }
}

fn finalizing_detail(stage: &str) -> &'static str {
    if stage == "Сохранение томов" {
        "Запись томов"
    } else {
        "Запись архива"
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

fn progress_bar_indeterminate(
    id: &'static str,
    height: f32,
    elapsed_secs: f32,
) -> impl IntoElement {
    let width = 0.28;
    let cycle = elapsed_secs.rem_euclid(1.6) / 1.6;
    let sweep = if cycle < 0.5 {
        cycle * 2.0
    } else {
        (1.0 - cycle) * 2.0
    };
    let left = sweep * (1.0 - width);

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
                .left(relative(left))
                .h_full()
                .w(relative(width))
                .rounded_full()
                .bg(rgb_h(ACCENT)),
        )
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
        Some(extra) => format!("{leaf} и ещё {extra}"),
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
