//! GPUI Kit dialog for the Explorer command “Сжать в архив”.
//! The dialog runs before the main application window and returns the chosen
//! format, compression level, volume size, and optional password to `cli`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gpui::{
    div, prelude::*, px, size, App, Bounds, Context, Div, Entity, FontWeight,
    IntoElement, ParentElement, Render, SharedString, Stateful, Styled, Window, WindowBounds,
    WindowControlArea, WindowDecorations, WindowOptions,
};
use gpui_component::{
    init as init_ui,
    input::{Input, InputState},
    slider::{Slider, SliderEvent, SliderState},
    h_flex, v_flex,
};
use gpui_kit_assets::AllAssets;
use gpui_platform::application;

use auraarc_core::archives::Format;
use auraarc_ui::fmt::{level_name, max_level_for, supports_password, FORMAT_LIST};
use auraarc_ui::theme::apply_theme;

const BG: u32 = 0x0B0F17;
const CHIP_BG: u32 = 0x161B26;
const INPUT_BG: u32 = 0x111620;
const BORDER: u32 = 0x263042;
const ACCENT: u32 = 0x38BDF8;
const ACCENT_TEXT: u32 = 0x0B0F17;
const TEXT: u32 = 0xE5EAF2;
const MUTED: u32 = 0x8B96A8;

/// Fixed choices requested for Explorer compression; values are MiB.
const VOLUME_PRESETS: [(u64, &str); 6] = [
    (0, "Один файл"),
    (100, "100 МБ"),
    (700, "700 МБ"),
    (2 * 1024, "2 ГБ"),
    (4 * 1024, "4 ГБ"),
    (8 * 1024, "8 ГБ"),
];

pub(crate) type Choice = (Format, u32, u64, Option<String>);

struct FormatChooser {
    format: Format,
    level: u32,
    level_slider: Entity<SliderState>,
    volume_mib: u64,
    password: Entity<InputState>,
    result: Arc<Mutex<Option<Choice>>>,
}

impl FormatChooser {
    fn new(
        format: Format,
        level: u32,
        window: &mut Window,
        result: Arc<Mutex<Option<Choice>>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let level = level.min(max_level_for(format));
        let level_slider = Self::new_slider(level, max_level_for(format), cx);
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Без пароля")
                .masked(true)
        });

        Self {
            format,
            level,
            level_slider,
            volume_mib: 0,
            password,
            result,
        }
    }

    fn new_slider(level: u32, max: u32, cx: &mut Context<Self>) -> Entity<SliderState> {
        let slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(max as f32)
                .step(1.0)
                .default_value(level as f32)
        });
        cx.subscribe(&slider, |this, _, event: &SliderEvent, cx| {
            let value = match event {
                SliderEvent::Change(value) | SliderEvent::Release(value) => {
                    value.start().round().max(0.0) as u32
                }
            };
            if this.level != value {
                this.level = value;
                cx.notify();
            }
        })
        .detach();
        slider
    }

    fn select_format(&mut self, format: Format, cx: &mut Context<Self>) {
        self.format = format;
        let max = max_level_for(format);
        self.level = self.level.min(max);
        self.level_slider = Self::new_slider(self.level, max, cx);
        cx.notify();
    }

    fn confirm(&self, window: &mut Window, cx: &mut Context<Self>) {
        let password = self.password.read(cx).value().to_string();
        let password = (supports_password(self.format) && !password.is_empty()).then_some(password);
        let volume_mib = if self.format == Format::Aura {
            self.volume_mib
        } else {
            0
        };
        *self.result.lock().unwrap() = Some((
            self.format,
            self.level.min(max_level_for(self.format)),
            volume_mib,
            password,
        ));
        window.remove_window();
    }

    fn format_chips(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .w_full()
            .flex_wrap()
            .gap(px(8.0))
            .children(FORMAT_LIST.iter().enumerate().map(|(index, (label, _, format))| {
                let format = *format;
                let selected = self.format == format;
                let on_click = cx.listener(move |this, _, _, cx| {
                    this.select_format(format, cx);
                });
                let id = SharedString::from(format!("format-chip-{index}"));
                chip(id, *label, selected, on_click)
            }))
    }

    fn volume_chips(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let enabled = self.format == Format::Aura;
        h_flex()
            .w_full()
            .items_center()
            .gap(px(6.0))
            .opacity(if enabled { 1.0 } else { 0.48 })
            .children(VOLUME_PRESETS.iter().enumerate().map(|(index, (mib, label))| {
                let selected = self.volume_mib == *mib;
                let mib = *mib;
                let id = SharedString::from(format!("volume-chip-{index}"));
                let base = div()
                    .id(id)
                    .h(px(30.0))
                    .px(px(9.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.0))
                    .border_1()
                    .text_size(px(11.0));
                if enabled {
                    let on_click = cx.listener(move |this, _, _, cx| {
                        this.volume_mib = mib;
                        cx.notify();
                    });
                    volume_chip(base, label, selected, on_click).into_any_element()
                } else {
                    base.border_color(gpui::rgb(BORDER))
                        .bg(gpui::rgb(CHIP_BG))
                        .text_color(gpui::rgb(TEXT))
                        .child(*label)
                        .into_any_element()
                }
            }))
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let cancel = div()
            .id("compress-cancel")
            .h(px(34.0))
            .px(px(15.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(7.0))
            .border_1()
            .border_color(gpui::rgb(BORDER))
            .bg(gpui::rgb(CHIP_BG))
            .cursor_pointer()
            .hover(|style| style.bg(gpui::rgb(0x1D2533)))
            .text_size(px(12.0))
            .text_color(gpui::rgb(TEXT))
            .on_click(cx.listener(|_, _, window, _| window.remove_window()))
            .child("Отмена");

        let compress = div()
            .id("compress-confirm")
            .h(px(34.0))
            .px(px(18.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(7.0))
            .border_1()
            .border_color(gpui::rgb(ACCENT))
            .bg(gpui::rgb(ACCENT))
            .cursor_pointer()
            .hover(|style| style.bg(gpui::rgb(0x59C8F7)))
            .text_size(px(12.0))
            .font_weight(FontWeight::BOLD)
            .text_color(gpui::rgb(ACCENT_TEXT))
            .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx)))
            .child("Сжать");

        h_flex()
            .w_full()
            .justify_end()
            .gap(px(8.0))
            .child(cancel)
            .child(compress)
    }
}

impl Render for FormatChooser {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.format == Format::Aura;
        let max_level = max_level_for(self.format);
        let level = self.level.min(max_level);
        let level_label = format!("{level} — {}", chooser_level_name(level));
        let supports_password = supports_password(self.format);

        let titlebar = h_flex()
            .id("compress-titlebar")
            .w_full()
            .h(px(30.0))
            .min_h(px(30.0))
            .items_center()
            .child(
                div()
                    .id("compress-title-drag")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .window_control_area(WindowControlArea::Drag)
                    .text_size(px(16.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(gpui::rgb(TEXT))
                    .child("Сжать в архив"),
            )
            .child(
                div()
                    .id("compress-window-close")
                    .w(px(30.0))
                    .h(px(30.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .window_control_area(WindowControlArea::Close)
                    .hover(|style| style.bg(gpui::rgb(0x273143)))
                    .text_size(px(20.0))
                    .text_color(gpui::rgb(MUTED))
                    .child("×"),
            );

        let level_header = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(section_label("Уровень сжатия"))
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(gpui::rgb(ACCENT))
                    .child(level_label),
            );
        let level_slider = Slider::new(&self.level_slider)
            .accessibility_label("Уровень сжатия")
            .w_full()
            .h(px(26.0))
            .bg(gpui::rgb(ACCENT))
            .text_color(gpui::rgb(ACCENT));

        let password_input = Input::new(&self.password)
            .mask_toggle()
            .disabled(!supports_password)
            .size_full()
            .bg(gpui::rgb(INPUT_BG))
            .border_color(gpui::rgb(BORDER))
            .text_color(gpui::rgb(TEXT));
        let password_field = div()
            .w_full()
            .h(px(34.0))
            .rounded(px(7.0))
            .overflow_hidden()
            .child(password_input);

        let volume_note = if active {
            None
        } else {
            Some(
                div()
                    .text_size(px(10.0))
                    .text_color(gpui::rgb(MUTED))
                    .child("Тома доступны только для .aura")
                    .into_any_element(),
            )
        };

        let mut volumes = v_flex()
            .w_full()
            .gap(px(7.0))
            .child(section_label("Тома"))
            .child(self.volume_chips(cx));
        if let Some(note) = volume_note {
            volumes = volumes.child(note);
        }

        v_flex()
            .id("compress-format-chooser")
            .size_full()
            .overflow_hidden()
            .bg(gpui::rgb(BG))
            .p(px(16.0))
            .gap(px(12.0))
            .child(titlebar)
            .child(
                v_flex()
                    .w_full()
                    .gap(px(7.0))
                    .child(section_label("Формат"))
                    .child(self.format_chips(cx)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(6.0))
                    .child(level_header)
                    .child(level_slider),
            )
            .child(volumes)
            .child(
                v_flex()
                    .w_full()
                    .gap(px(7.0))
                    .child(section_label("Пароль"))
                    .child(password_field),
            )
            .child(div().flex_1())
            .child(self.render_footer(cx))
    }
}

fn chip(
    id: SharedString,
    label: &'static str,
    selected: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let base = div()
        .id(id)
        .h(px(32.0))
        .px(px(11.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.0))
        .border_1()
        .text_size(px(11.5))
        .cursor_pointer()
        .on_click(on_click);
    if selected {
        base.border_color(gpui::rgb(ACCENT))
            .bg(gpui::rgb(ACCENT))
            .font_weight(FontWeight::BOLD)
            .text_color(gpui::rgb(ACCENT_TEXT))
            .child(label)
    } else {
        base.border_color(gpui::rgb(BORDER))
            .bg(gpui::rgb(CHIP_BG))
            .text_color(gpui::rgb(TEXT))
            .hover(|style| style.bg(gpui::rgb(0x1D2533)))
            .child(label)
    }
}

fn volume_chip(
    base: Stateful<Div>,
    label: &'static str,
    selected: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let base = base.cursor_pointer().on_click(on_click);
    if selected {
        base.border_color(gpui::rgb(ACCENT))
            .bg(gpui::rgb(ACCENT))
            .font_weight(FontWeight::BOLD)
            .text_color(gpui::rgb(ACCENT_TEXT))
            .child(label)
    } else {
        base.border_color(gpui::rgb(BORDER))
            .bg(gpui::rgb(CHIP_BG))
            .text_color(gpui::rgb(TEXT))
            .hover(|style| style.bg(gpui::rgb(0x1D2533)))
            .child(label)
    }
}

fn chooser_level_name(level: u32) -> &'static str {
    if level >= 19 {
        "Максимальный"
    } else {
        level_name(level)
    }
}

fn section_label(label: &'static str) -> impl IntoElement {
    div()
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(gpui::rgb(MUTED))
        .child(label)
}

fn apply_chooser_theme(cx: &mut App) {
    init_ui(cx);
    // The chooser is a focused, dark client-decorated dialog with the exact
    // palette specified for this flow, independent of the main window theme.
    apply_theme(true, cx);
    gpui_component::theme::Theme::update(cx, |theme| {
        theme.colors.background = gpui::rgb(BG).into();
        theme.colors.foreground = gpui::rgb(TEXT).into();
        theme.colors.primary = gpui::rgb(ACCENT).into();
        theme.colors.primary_hover = gpui::rgb(0x59C8F7).into();
        theme.colors.primary_active = gpui::rgb(0x59C8F7).into();
        theme.colors.primary_foreground = gpui::rgb(ACCENT_TEXT).into();
        theme.colors.secondary = gpui::rgb(CHIP_BG).into();
        theme.colors.secondary_foreground = gpui::rgb(TEXT).into();
        theme.colors.border = gpui::rgb(BORDER).into();
        theme.colors.input = gpui::rgb(BORDER).into();
        theme.colors.ring = gpui::rgb(ACCENT).into();
    });
}

/// Open the GPUI Kit chooser and block until the user confirms or cancels.
pub(crate) fn choose(default_format: Format, default_level: u32) -> Option<Choice> {
    if let Err(error) = crate::startup::preflight() {
        crate::startup::log("fmtchooser: предпусковая проверка GPUI не пройдена");
        crate::startup::log(&error);
        crate::startup::fatal("AuraArc", &error);
        return None;
    }

    let result = Arc::new(Mutex::new(None));
    let result_for_app = result.clone();
    let opened = Arc::new(AtomicBool::new(false));
    let opened_for_app = opened.clone();

    application().with_assets(AllAssets).run(move |cx: &mut App| {
        apply_chooser_theme(cx);
        let bounds = Bounds::centered(None, size(px(540.0), px(414.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(500.0), px(390.0))),
            is_resizable: false,
            is_minimizable: false,
            titlebar: None,
            window_decorations: Some(WindowDecorations::Client),
            ..WindowOptions::default()
        };
        let result_for_window = result_for_app.clone();
        match cx.open_window(options, move |window, cx| {
            window.set_window_title("AuraArc — Сжать в архив");
            window.on_window_should_close(cx, |_, _| true);
            cx.new(|cx| {
                FormatChooser::new(
                    default_format,
                    default_level,
                    window,
                    result_for_window,
                    cx,
                )
            })
        }) {
            Ok(_) => {
                opened_for_app.store(true, Ordering::SeqCst);
                cx.activate(true);
            }
            Err(error) => {
                crate::startup::log(&format!("fmtchooser: не удалось открыть GPUI-окно: {error}"));
            }
        }
    });

    if !opened.load(Ordering::SeqCst) {
        crate::startup::fatal("AuraArc", "Не удалось открыть окно выбора формата архива.");
    }
    let choice = result.lock().unwrap().take();
    choice
}

#[cfg(test)]
mod tests {
    use super::{chooser_level_name, VOLUME_PRESETS};

    #[test]
    fn volume_choices_match_the_compact_dialog_presets() {
        assert_eq!(
            VOLUME_PRESETS,
            [
                (0, "Один файл"),
                (100, "100 МБ"),
                (700, "700 МБ"),
                (2 * 1024, "2 ГБ"),
                (4 * 1024, "4 ГБ"),
                (8 * 1024, "8 ГБ"),
            ]
        );
    }

    #[test]
    fn maximum_level_label_does_not_repeat_the_level_number() {
        assert_eq!(chooser_level_name(22), "Максимальный");
    }
}
