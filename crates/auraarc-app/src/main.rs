//! AuraArc — архиватор: Rust + GPUI Kit + aura-arc (чистый Rust, без 7z.dll).

#![windows_subsystem = "windows"]

mod assoc;
mod vault;
mod cli;
mod cliwin;
mod fmtchooser;
mod dialog;
mod dragout;
mod uchoice;
mod dragimg;
mod ops;
mod pages;
mod rewrite;
mod settings;
mod startup;
mod state;

use gpui::{prelude::*, px, App, Bounds, WindowBounds, WindowOptions, size};
use gpui_kit_assets::AllAssets;
use gpui_platform::application;
use gpui_component::{init as init_ui, Root, TitleBar};

use state::{AuraApp, Page};

fn main() {
    // Диагностика запуска: журнал + видимые паники (GUI-режим без консоли)
    startup::install_panic_hook();
    startup::log("---- AuraArc запуск ----");
    startup::log(&format!(
        "аргументы: {}",
        std::env::args().skip(1).collect::<Vec<_>>().join(" ")
    ));

    // AuraArc.exe --diag — сводка совместимости без запуска интерфейса
    if std::env::args()
        .skip(1)
        .any(|a| a == "--diag" || a == "/diag" || a == "-diag")
    {
        startup::run_diag();
        return;
    }

    // Команды контекстного меню Проводника (раунд 9): работают без
    // интерфейса и даже без gpui, поэтому проверяются до preflight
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

    // Иконки форматов: записать на диск и обновить DefaultIcon уже
    // установленных ассоциаций (иконки форматов появились позже самих ассоциаций).
    // AURAARC_SKIP_SHELL=1 отключает все shell-операции (диагностика мерцания).
    if std::env::var("AURAARC_SKIP_SHELL").map(|v| v != "1").unwrap_or(true) {
        let skip = |k: &str| std::env::var(k).map(|v| v == "1").unwrap_or(false);
        if !skip("AURAARC_SKIP_ICONS") {
            let n_icons = assoc::repair_icons();
            if n_icons > 0 {
                startup::log(&format!("repair_icons: {} ассоциаций получили иконки форматов", n_icons));
            }
        }
        if !skip("AURAARC_SKIP_ASSOC") {
            let n_old = uchoice::cleanup_stale_old();
            if n_old > 0 {
                startup::log(&format!("cleanup_stale_old: удалено осевших UserChoiceOld-*: {n_old}"));
            }
            let n_fixed = assoc::repair_associations();
            if !skip("AURAARC_SKIP_UCHOICE") {
                let n_uc = uchoice::repair_user_choice();
                if n_uc > 0 {
                    startup::log(&format!("repair_user_choice: {} ассоциаций получили UserChoice", n_uc));
                    assoc::notify_shell_changed_public();
                }
            }
            if n_fixed > 0 {
                startup::log(&format!("repair_associations: {} ассоциаций переустановлены (были неполные)", n_fixed));
            }
        }
        if !skip("AURAARC_SKIP_MENU") {
            match assoc::menu_state() {
                (true, _) => {
                    if let Err(e) = assoc::set_compress_verb() {
                        startup::log(&format!("repair_menu: сжатие не обновлено: {e}"));
                    } else {
                        startup::log("repair_menu: команда «Сжать в архив» проверена");
                    }
                }
                _ => {}
            }
            match assoc::menu_state() {
                (_, true) => {
                    if let Err(e) = assoc::set_extract_verbs() {
                        startup::log(&format!("repair_menu: извлечение не обновлено: {e}"));
                    } else {
                        startup::log("repair_menu: команда «Извлечь здесь» проверена");
                    }
                }
                _ => {}
            }
        }
    } else {
        startup::log("AURAARC_SKIP_SHELL: shell-операции пропущены");
    }

    let settings = settings::Settings::load();
    // Открыть архив из аргумента командной строки (ассоциация файлов)
    let cli_archive: Option<std::path::PathBuf> = std::env::args()
        .nth(1)
        .map(std::path::PathBuf::from)
        .filter(|p| auraarc_core::archives::is_openable_archive(p));

    application()
        .with_assets(AllAssets)
        .run(move |cx: &mut App| {
            state::AuraApp::cleanup_previews();
            cx.bind_keys(vec![
                gpui::KeyBinding::new("enter", state::BrowseEnter, None),
                gpui::KeyBinding::new("backspace", state::BrowseBack, None),
                gpui::KeyBinding::new("ctrl-a", state::BrowseSelectAll, None),
                gpui::KeyBinding::new("delete", state::BrowseDelete, None),
                gpui::KeyBinding::new("escape", state::OverlayCancel, None),
            ]);
            init_ui(cx);
            auraarc_ui::theme::apply_theme(settings.dark_theme, cx);

            let bounds = Bounds::centered(None, size(px(1080.0), px(680.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(760.0), px(540.0))),
                is_resizable: true,
                ..TitleBar::window_options()
            };

            let window = cx
                .open_window(options, |window, cx| {
                    let app = cx.new(|cx| AuraApp::new(settings.clone(), window, cx));
                    // Запрет закрытия окна во время фоновой операции
                    window.on_window_should_close(cx, |window, cx| {
                        let busy = cx
                            .try_global::<state::AppRef>()
                            .and_then(|r| r.0.upgrade())
                            .map(|e| e.read(cx).op.is_some())
                            .unwrap_or(false);
                        if busy {
                            if let Some(appref) = cx.try_global::<state::AppRef>() {
                                if let Some(entity) = appref.0.upgrade() {
                                    entity.update(cx, |this, cx| {
                                        this.toast_err(
                                            "Дождитесь завершения операции",
                                            window,
                                            cx,
                                        );
                                    });
                                }
                            }
                            false
                        } else {
                            // свои превью-каталоги удаляем при выходе
                            state::AuraApp::cleanup_own_previews();
                            true
                        }
                    });
                    cx.new(|cx| Root::new(app, window, cx))
                })
                .expect("не удалось открыть окно AuraArc");

            // Ассоциация файлов: AuraArc.exe путь\к\архиву.7z.
            // НЕ вызываем window.update по таймеру из асинхронного таска:
            // он стреляет в середине первой отрисовки Root и роняет
            // приложение («Root while it is already being updated» —
            // паника при открытии архива двойным кликом, в т.ч. из архива).
            // defer выполняется сразу после завершения текущего апдейта,
            // до первого WM_PAINT — без гонки.
            if let Some(path) = cli_archive {
                cx.defer(move |app| {
                    // Открытие разбито на два слоя: I/O выполняется вне
                    // window.update, а обновление состояния — внутри; тост
                    // об ошибке — через AnyWindowHandle (active_window).
                    // ВАЖНО: и vault (CredRead), и list_entries_with_password
                    // (парс индекса) — тоже ВНЕ window.update, иначе первый
                    // кадр замирает на секунды на больших/сетевых архивах.
                    let opened = auraarc_core::archives::list_entries(&path);
                    let needs_pw = auraarc_core::archives::password_required(&path);
                    // проверка сохранённого пароля — вне lease
                    let mut vault_ok: Option<String> = None;
                    if needs_pw {
                        if let Some(stored) = vault::load_password(&path) {
                            if auraarc_core::archives::list_entries_with_password(
                                &path,
                                Some(stored.as_str()),
                            )
                            .is_ok()
                            {
                                vault_ok = Some(stored.to_string());
                            } else {
                                vault::delete_password(&path);
                            }
                        }
                    }
                    match opened {
                        Ok(entries) => {
                            let pw = vault_ok.clone();
                            let _ = window.update(app, |_root, window, cx| {
                                if let Some(appref) = cx.try_global::<state::AppRef>() {
                                    if let Some(entity) = appref.0.upgrade() {
                                        entity.update(cx, |this, cx| {
                                            if let Some(pw) = pw {
                                                this.apply_browse_password(
                                                    entries,
                                                    path.clone(),
                                                    pw,
                                                    window,
                                                    cx,
                                                );
                                            } else {
                                                this.apply_browse(entries, path.clone(), window, cx);
                                            }
                                        });
                                    }
                                }
                            });
                        }
                        Err(e) if !needs_pw => {
                            // тост об ошибке — через AnyWindowHandle (active_window),
                            // НЕ через типизированный window — типизированный
                            // WindowHandle::update держит lease Root весь колбэк,
                            // а push_notification читает Root → паника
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
                        _ => {}
                    }
                    if needs_pw {
                        // оверлей пароля: ТОЛЬКО установка состояния, без I/O
                        let _ = window.update(app, |_root, _window, cx| {
                            if let Some(appref) = cx.try_global::<state::AppRef>() {
                                if let Some(entity) = appref.0.upgrade() {
                                    entity.update(cx, |this, cx| {
                                        this.show_pw_overlay(state::PwMode::Browse, path.clone(), cx);
                                    });
                                }
                            }
                        });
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
