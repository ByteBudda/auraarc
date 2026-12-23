//! AuraArc — архиватор: Rust + GPUI Kit + aura-arc (чистый Rust, без 7z.dll).

#![cfg_attr(windows, windows_subsystem = "windows")]

mod assoc;
mod browse_state;
mod cli;
mod cliwin;
mod dialog;
#[cfg(windows)]
mod dragimg;
#[cfg(windows)]
mod dragout;
mod fmtchooser;
mod keystore;
mod op_status;
mod ops;
mod pages;
mod progress_window;
mod rewrite;
mod settings;
mod startup;
mod state;
#[cfg(windows)]
mod uchoice;
mod vault;

// Drag-out в Проводник (OLE) и ремонт UserChoice в реестре — Windows-фичи.
// На прочих платформах тот же API — заглушки (drag просто не стартует).
#[cfg(not(windows))]
mod dragout {
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;

    pub static DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);

    pub fn run_drag_out(
        _paths: Vec<String>,
        _indices: Vec<u32>,
        _archive: PathBuf,
        _password: Option<String>,
        _kem_sk: Option<auraarc_core::kem::MlKemSecretKey>,
    ) -> bool {
        false
    }
}

#[cfg(not(windows))]
mod uchoice {
    pub fn cleanup_stale_old() -> usize {
        0
    }

    pub fn repair_user_choice() -> usize {
        0
    }
}

use gpui::{prelude::*, px, size, App, Bounds, WindowBounds, WindowOptions};
use gpui_component::{init as init_ui, Root, TitleBar};
use gpui_kit_assets::AllAssets;
use gpui_platform::application;

use state::{AuraApp, Page};

fn main() {
    // Диагностика запуска: журнал + видимые паники (GUI-режим без консоли)
    startup::install_panic_hook();
    startup::log("---- AuraArc запуск ----");
    startup::log(&format!(
        "аргументы: {}",
        std::env::args().skip(1).collect::<Vec<_>>().join(" ")
    ));
    startup::log_rescue_files();

    // AuraArc.exe --diag — сводка совместимости без запуска интерфейса
    if std::env::args()
        .skip(1)
        .any(|a| a == "--diag" || a == "/diag" || a == "-diag")
    {
        startup::run_diag();
        return;
    }

    // Команды контекстного меню Проводника (раунд 9): обрабатываются до
    // запуска главного окна; операция показывает отдельное окно прогресса.
    let argv: Vec<String> = std::env::args().skip(1).collect();
    match argv.first().map(String::as_str) {
        Some("--extract") => {
            let code = cli::run_extract(&argv[1..]);
            startup::log(&format!("CLI extract завершён, код {code}"));
            std::process::exit(code);
        }
        Some("--compress") => {
            let code = cli::run_compress(&argv[1..]);
            startup::log(&format!("CLI compress завершён, код {code}"));
            std::process::exit(code);
        }
        _ => {}
    }

    // Проверка системных библиотек ДО инициализации gpui:
    // отказ загрузчика (нет DLL) раньше убивал процесс молча
    if let Err(msg) = startup::preflight() {
        startup::log("предпусковая проверка НЕ пройдена");
        startup::fatal("AuraArc", &msg);
        return;
    }
    startup::log("предпусковая проверка пройдена, запуск gpui");

    // Пароли из старых версий больше не используются: очищаем только записи
    // с префиксом AuraArc, не затрагивая остальные credentials пользователя.
    let removed_passwords = vault::clear_legacy_passwords();
    if removed_passwords > 0 {
        startup::log(&format!(
            "очищено сохранённых паролей архивов AuraArc: {removed_passwords}"
        ));
    }

    // Иконки форматов: записать на диск и обновить DefaultIcon уже
    // установленных ассоциаций (иконки форматов появились позже самих ассоциаций).
    // AURAARC_SKIP_SHELL=1 отключает все shell-операции (диагностика мерцания).
    if std::env::var("AURAARC_SKIP_SHELL")
        .map(|v| v != "1")
        .unwrap_or(true)
    {
        let skip = |k: &str| std::env::var(k).map(|v| v == "1").unwrap_or(false);
        if !skip("AURAARC_SKIP_ICONS") {
            let n_icons = assoc::repair_icons();
            if n_icons > 0 {
                startup::log(&format!(
                    "repair_icons: {} ассоциаций получили иконки форматов",
                    n_icons
                ));
            }
        }
        if !skip("AURAARC_SKIP_ASSOC") {
            let n_old = uchoice::cleanup_stale_old();
            if n_old > 0 {
                startup::log(&format!(
                    "cleanup_stale_old: удалено осевших UserChoiceOld-*: {n_old}"
                ));
            }
            let n_fixed = assoc::repair_associations();
            if !skip("AURAARC_SKIP_UCHOICE") {
                let n_uc = uchoice::repair_user_choice();
                if n_uc > 0 {
                    startup::log(&format!(
                        "repair_user_choice: {} ассоциаций получили UserChoice",
                        n_uc
                    ));
                    assoc::notify_shell_changed_public();
                }
            }
            if n_fixed > 0 {
                startup::log(&format!(
                    "repair_associations: {} ассоциаций переустановлены (были неполные)",
                    n_fixed
                ));
            }
        }
        if !skip("AURAARC_SKIP_MENU") {
            if let (true, _) = assoc::menu_state() {
                if let Err(e) = assoc::set_compress_verb() {
                    startup::log(&format!("repair_menu: сжатие не обновлено: {e}"));
                } else {
                    startup::log("repair_menu: команда «Сжать в архив» проверена");
                }
            }
            if let (_, true) = assoc::menu_state() {
                if let Err(e) = assoc::set_extract_verbs() {
                    startup::log(&format!("repair_menu: извлечение не обновлено: {e}"));
                } else {
                    startup::log("repair_menu: команда «Извлечь здесь» проверена");
                }
            }
        }
    } else {
        startup::log("AURAARC_SKIP_SHELL: shell-операции пропущены");
    }

    let settings = settings::Settings::load();
    // Раунд 58 (54), аудит K-15: бэкапы перезаписи (x.bak) — по настройке
    aura_arc::extractor::safe_fs::set_overwrite_backups(settings.overwrite_backups);
    // Открыть архив из аргумента командной строки (ассоциация файлов)
    let cli_archive: Option<std::path::PathBuf> = std::env::args()
        .nth(1)
        .map(std::path::PathBuf::from)
        .filter(|p| auraarc_core::archives::is_openable_archive(p));

    application()
        .with_assets(AllAssets)
        .run(move |cx: &mut App| {
            state::AuraApp::cleanup_previews();
            // Клавиатура «Обзора» привязана к контексту "Browse" (корень
            // страницы — track_focus/key_context в render_browse): вне
            // страницы действия не срабатывают. Esc остаётся глобальным —
            // цепочка оверлеев живёт на корне AuraApp.
            cx.bind_keys(vec![
                gpui::KeyBinding::new("enter", state::BrowseEnter, Some("Browse")),
                gpui::KeyBinding::new("backspace", state::BrowseBack, Some("Browse")),
                gpui::KeyBinding::new("alt-left", state::BrowseBack, Some("Browse")),
                gpui::KeyBinding::new("alt-right", state::BrowseForward, Some("Browse")),
                gpui::KeyBinding::new("alt-up", state::BrowseUpLevel, Some("Browse")),
                gpui::KeyBinding::new("ctrl-a", state::BrowseSelectAll, Some("Browse")),
                gpui::KeyBinding::new("delete", state::BrowseDelete, Some("Browse")),
                gpui::KeyBinding::new("escape", state::OverlayCancel, None),
                // Tab в модальном оверлее с полем ввода не уходит в фон.
                gpui::KeyBinding::new("tab", state::OverlayFocusNext, Some("Overlay")),
                gpui::KeyBinding::new("shift-tab", state::OverlayFocusPrev, Some("Overlay")),
                // Клавиатурный курсор «Обзора» (Shift — диапазон от якоря).
                gpui::KeyBinding::new("up", state::BrowseCursorUp, Some("Browse")),
                gpui::KeyBinding::new("down", state::BrowseCursorDown, Some("Browse")),
                gpui::KeyBinding::new("shift-up", state::BrowseCursorUpExtend, Some("Browse")),
                gpui::KeyBinding::new("shift-down", state::BrowseCursorDownExtend, Some("Browse")),
                gpui::KeyBinding::new("home", state::BrowseHome, Some("Browse")),
                gpui::KeyBinding::new("end", state::BrowseEnd, Some("Browse")),
                gpui::KeyBinding::new("pageup", state::BrowsePageUp, Some("Browse")),
                gpui::KeyBinding::new("pagedown", state::BrowsePageDown, Some("Browse")),
                // Ранее объявленные, но ни к чему не привязанные действия.
                gpui::KeyBinding::new("ctrl-enter", state::BrowsePreview, Some("Browse")),
                gpui::KeyBinding::new("ctrl-e", state::BrowseExtractSel, Some("Browse")),
                gpui::KeyBinding::new("f2", state::BrowseRename, Some("Browse")),
            ]);
            init_ui(cx);
            auraarc_ui::theme::apply_theme(settings.dark_theme, cx);
            // Раунд 59 (10.8): язык интерфейса из настроек ("" — авто).
            let lang_code = if settings.language.is_empty() {
                "ru"
            } else {
                &settings.language
            };
            auraarc_ui::i18n::set_lang(auraarc_ui::i18n::resolve_lang(lang_code));

            let bounds = Bounds::centered(None, size(px(1080.0), px(680.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(760.0), px(540.0))),
                is_resizable: true,
                ..TitleBar::window_options()
            };

            let window = match cx.open_window(options, |window, cx| {
                let app = cx.new(|cx| AuraApp::new(settings.clone(), window, cx));
                // Упаковка архива может продолжаться в своём окне прогресса
                // после закрытия главного; остальные операции по-прежнему
                // требуют оставить приложение открытым.
                window.on_window_should_close(cx, |window, cx| {
                    let (can_close, background_operation_active) = cx
                        .try_global::<state::AppRef>()
                        .and_then(|appref| appref.0.upgrade())
                        .map(|entity| {
                            let state = entity.read(cx);
                            let can_close = state.operations.is_empty()
                                || state.operations.values().all(|operation| {
                                    operation.allow_main_close && operation.window.is_some()
                                });
                            let background_operation_active = state
                                .operations
                                .values()
                                .any(|operation| operation.allow_main_close);
                            (can_close, background_operation_active)
                        })
                        .unwrap_or((true, false));
                    if !can_close {
                        if let Some(appref) = cx.try_global::<state::AppRef>() {
                            if let Some(entity) = appref.0.upgrade() {
                                entity.update(cx, |this, cx| {
                                    this.toast_err("Дождитесь завершения операции", window, cx);
                                });
                            }
                        }
                        false
                    } else {
                        if background_operation_active {
                            let app_entity = cx
                                .try_global::<state::AppRef>()
                                .and_then(|appref| appref.0.upgrade());
                            if let Some(app_entity) = app_entity {
                                cx.set_global(state::AppRetainer {
                                    app: Some(app_entity),
                                    main_window_closed: true,
                                });
                            }
                        } else {
                            // Не удаляем превью-каталоги, пока архив упаковывается:
                            // источники могут находиться в таком каталоге.
                            state::AuraApp::cleanup_own_previews();
                        }
                        true
                    }
                });
                cx.new(|cx| Root::new(app, window, cx))
            }) {
                Ok(window) => window,
                Err(error) => {
                    startup::log(&format!("main: не удалось открыть окно AuraArc: {error}"));
                    cx.quit();
                    return;
                }
            };

            // Ассоциация файлов: AuraArc.exe путь\к\архиву.7z.
            // НЕ вызываем window.update по таймеру из асинхронного таска:
            // он стреляет в середине первой отрисовки Root и роняет
            // приложение («Root while it is already being updated» —
            // паника при открытии архива двойным кликом, в т.ч. из архива).
            // defer выполняется сразу после завершения текущего апдейта,
            // до первого WM_PAINT — без гонки.
            if let Some(path) = cli_archive {
                cx.defer(move |app| {
                    // Пароль всегда спрашиваем при запуске с защищённым архивом.
                    // Раунд 58 (64): KEM-архив тоже запечатан (MAC футера)
                    // — ключ применит kem_gate при открытии; оверлей только
                    // для парольных архивов.
                    if auraarc_core::archives::password_required(&path)
                        && !auraarc_core::archives::aura_is_kem(&path)
                    {
                        let _ = window.update(app, |_root, _window, cx| {
                            if let Some(appref) = cx.try_global::<state::AppRef>() {
                                if let Some(entity) = appref.0.upgrade() {
                                    entity.update(cx, |this, cx| {
                                        this.show_pw_overlay(
                                            state::PwMode::Browse,
                                            path.clone(),
                                            cx,
                                        );
                                    });
                                }
                            }
                        });
                        return;
                    }

                    // I/O выполняется вне window.update; ошибка показывается
                    // через AnyWindowHandle, чтобы не обращаться к Root под lease.
                    // Раунд 58 (64): KEM-архив запечатан — открытие через
                    // open_archive (kem_gate попросит ключ/хранилище).
                    if auraarc_core::archives::aura_is_kem(&path) {
                        let _ = window.update(app, |_root, window, cx| {
                            if let Some(appref) = cx.try_global::<state::AppRef>() {
                                if let Some(entity) = appref.0.upgrade() {
                                    entity.update(cx, |this, cx| {
                                        this.open_archive(path.clone(), window, cx);
                                    });
                                }
                            }
                        });
                        return;
                    }
                    match auraarc_core::archives::list_entries(&path) {
                        Ok(entries) => {
                            let _ = window.update(app, |_root, window, cx| {
                                if let Some(appref) = cx.try_global::<state::AppRef>() {
                                    if let Some(entity) = appref.0.upgrade() {
                                        entity.update(cx, |this, cx| {
                                            this.apply_browse(entries, path.clone(), window, cx);
                                        });
                                    }
                                }
                            });
                        }
                        Err(e) => {
                            let msg = format!("Не удалось открыть архив: {e}");
                            app.defer(move |app| {
                                if let Some(win) = app.active_window() {
                                    let _ = win.update(app, |_, window, cx| {
                                        if let Some(appref) = cx.try_global::<state::AppRef>() {
                                            if let Some(entity) = appref.0.upgrade() {
                                                entity.update(cx, |this, cx| {
                                                    this.toast_err(msg, window, cx);
                                                });
                                            }
                                        }
                                    });
                                }
                            });
                        }
                    }
                });
            } else {
                let _ = window.update(cx, |_root, _window, cx| {
                    if let Some(appref) = cx.try_global::<state::AppRef>() {
                        if let Some(entity) = appref.0.upgrade() {
                            entity.update(cx, |this, cx| this.set_page(Page::Home, cx));
                        }
                    }
                });
            }

            cx.activate(true);
        });
}
