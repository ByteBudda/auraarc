//! UI установщика на GPUI Kit (Windows/Linux — один и тот же интерфейс).
//!
//! Архитектура: логика стаба (main.rs обоих бинарников) выполняется в
//! фоновом потоке и вызывает блокирующие функции этого модуля так же, как
//! раньше вызывала MessageBox/Win32-карточки (`ask`, `input_card`,
//! `ask_install`, …). Первый UI-запрос поднимает единственное GPUI-приложение
//! на главном потоке (`run_flow`); view показывает текущую карточку и
//! отвечает в поток логики по каналу. Второго `application().run()` в
//! процессе не бывает (он не поднимает окно — см. cliwin в приложении).
//!
//! Тихий режим (`/S`): если поток логики завершился, ни разу не запросив
//! UI, GPUI-приложение вообще не стартует — установщик работает headless.
//!
//! Progress: воркер распаковки пишет (permille, текст) в `ProgressShared`,
//! карточка прогресса опрашивает его; отмена — глобальный AtomicBool
//! (`progress_cancelled`), как в прежней Win32-реализации.
//!
//! Платформенные остатки (не UI): выбор папки (COM-диалог на Windows,
//! rfd на прочих), создание ярлыков (.lnk / .desktop), запуск программ
//! (ShellExecuteEx / Command+pkexec), раскрытие %VAR% (чистый Rust).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use gpui::size;
use gpui::{
    div, div as gpui_div, prelude::*, px, relative, AnyElement, App, Bounds, Context, Entity,
    FocusHandle, Focusable as _, FontWeight, IntoElement, ParentElement, Render, SharedString,
    Styled, Window, WindowBounds, WindowControlArea, WindowDecorations, WindowOptions,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{h_flex, v_flex, Disableable as _};

use auraarc_ui::theme::{
    apply_theme, rgb_h, tint, ACCENT, BAD, BG, LINE, MUTED, PANEL, SIDE, SUB, TEXT,
};

use crate::LockRecover as _;

gpui::actions!(auraarc_sfx, [SfxConfirm, SfxCancel]);

// ---------------------------------------------------------------------------
// Прогресс: общее состояние воркер ->view, флаг отмены
// ---------------------------------------------------------------------------

/// Флаг отмены установки из окна прогресса: ставится UI, читается хуком
/// прогресса воркера (прерывает распаковку; созданные файлы чистит логика
/// стаба — см. snapshot_dest/delete_untracked в common.rs).
static PROG_CANCEL: AtomicBool = AtomicBool::new(false);

/// Установку отменили из окна прогресса?
pub fn progress_cancelled() -> bool {
    PROG_CANCEL.load(Ordering::SeqCst)
}

/// Сброс флага отмены перед новой операцией: старый флаг без сброса
/// трактовал бы ошибку после прошлого «Отмена» как отмену новой операции.
pub fn reset_progress_cancelled() {
    PROG_CANCEL.store(false, Ordering::SeqCst);
}

/// Состояние прогресса, обновляемое воркером распаковки.
pub struct ProgressShared {
    inner: Mutex<(u32, String)>,
}

impl ProgressShared {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new((0, String::new())),
        })
    }

    /// Обновить полосу (permille 0..=1000) и подпись (потокобезопасно).
    pub fn update(&self, permille: u32, text: &str) {
        let mut slot = self.inner.lock_recover();
        if slot.0 != permille || slot.1 != text {
            slot.0 = permille;
            slot.1 = text.to_string();
        }
    }

    pub fn snapshot(&self) -> (u32, String) {
        self.inner.lock_recover().clone()
    }
}

// ---------------------------------------------------------------------------
// Сессия flow <-> UI
// ---------------------------------------------------------------------------

enum MessageKind {
    Info,
    Error,
    Question,
    Question3,
}

enum MessageReply {
    Ok,
    Yes,
    No,
    Cancel,
}

enum UiRequest {
    Message {
        title: String,
        text: String,
        kind: MessageKind,
        reply: Sender<MessageReply>,
    },
    Input {
        title: String,
        prompt: String,
        masked: bool,
        light: bool,
        reply: Sender<Option<String>>,
    },
    AskDir {
        title: String,
        prompt: String,
        path_label: String,
        initial_path: String,
        primary_label: String,
        light: bool,
        image: Option<Arc<gpui::RenderImage>>,
        reply: Sender<Option<String>>,
    },
    License {
        title: String,
        lead: String,
        text: String,
        light: bool,
        image: Option<Arc<gpui::RenderImage>>,
        reply: Sender<bool>,
    },
    TextCard {
        title: String,
        lead: String,
        text: String,
        light: bool,
        image: Option<Arc<gpui::RenderImage>>,
        reply: Sender<()>,
    },
    ProgressShow {
        title: String,
        label: String,
        light: bool,
        shared: Arc<ProgressShared>,
        reply: Sender<()>,
    },
    ProgressHide {
        reply: Sender<()>,
    },
    PickFolder {
        title: String,
        reply: Sender<Option<PathBuf>>,
    },
}

struct GateInner {
    /// Поток логики хотя бы раз запросил UI: главный поток поднимает GPUI.
    ui_needed: bool,
    /// GPUI-приложение поднято и обслуживает запросы.
    serving: bool,
    /// GPUI не поднялось (нет дисплея и т.п.): запросы получают отказ.
    ui_failed: bool,
    flow_done: bool,
    /// Тихий режим: error/info карточки подавляются (только stderr).
    silent: bool,
    exit_code: i32,
}

struct Session {
    gate: Mutex<GateInner>,
    cv: Condvar,
    req_tx: Sender<UiRequest>,
}

static SESSION: OnceLock<Arc<Session>> = OnceLock::new();

impl Session {
    fn new(req_tx: Sender<UiRequest>) -> Self {
        Self {
            gate: Mutex::new(GateInner {
                ui_needed: false,
                serving: false,
                ui_failed: false,
                flow_done: false,
                silent: false,
                exit_code: 1,
            }),
            cv: Condvar::new(),
            req_tx,
        }
    }

    /// Гарантировать, что GPUI обслуживает запросы; false — UI недоступен
    /// (тогда вызывающий получает значение по умолчанию = отмена).
    fn ensure_serving(&self) -> bool {
        let mut g = self.gate.lock_recover();
        if g.ui_failed {
            return false;
        }
        if g.serving {
            return true;
        }
        g.ui_needed = true;
        self.cv.notify_all();
        while !g.serving && !g.ui_failed {
            g = self
                .cv
                .wait(g)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        g.serving && !g.ui_failed
    }

    fn set_silent(&self, v: bool) {
        self.gate.lock_recover().silent = v;
    }

    fn is_silent(&self) -> bool {
        self.gate.lock_recover().silent
    }

    fn flow_done(&self) -> bool {
        self.gate.lock_recover().flow_done
    }

    fn mark_serving(&self) {
        let mut g = self.gate.lock_recover();
        g.serving = true;
        self.cv.notify_all();
    }

    fn mark_failed(&self) {
        let mut g = self.gate.lock_recover();
        g.ui_failed = true;
        g.serving = true;
        self.cv.notify_all();
    }

    fn finish(&self, code: i32) {
        let mut g = self.gate.lock_recover();
        g.flow_done = true;
        g.exit_code = code;
        self.cv.notify_all();
    }
}

fn session() -> Option<&'static Arc<Session>> {
    SESSION.get()
}

/// Тихий режим установщика (выставляется стабами после разбора конфига).
pub fn set_ui_silent(v: bool) {
    if let Some(s) = session() {
        s.set_silent(v);
    }
}

fn ui_silent() -> bool {
    session().map(|s| s.is_silent()).unwrap_or(false)
}

/// Блокирующий запрос к UI: отправляет карточку и ждёт ответа view.
fn roundtrip<R>(build: impl FnOnce(Sender<R>) -> UiRequest) -> Option<R> {
    let session = session()?;
    if !session.ensure_serving() {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::channel::<R>();
    session.req_tx.send(build(tx)).ok()?;
    rx.recv().ok()
}

// ---------------------------------------------------------------------------
// Блокирующий API стабов (подписи прежней Win32-реализации)
// ---------------------------------------------------------------------------

/// Да/нет: primary-кнопка «Да», Esc/закрытие окна — «нет».
pub fn ask(title: &str, text: &str) -> bool {
    matches!(
        roundtrip(|reply| UiRequest::Message {
            title: title.to_string(),
            text: text.to_string(),
            kind: MessageKind::Question,
            reply,
        }),
        Some(MessageReply::Yes)
    )
}

/// Три варианта (7z-стиль): Some(true) — «Да», Some(false) — «Нет»,
/// None — «Отмена».
pub fn ask3(title: &str, text: &str) -> Option<bool> {
    match roundtrip(|reply| UiRequest::Message {
        title: title.to_string(),
        text: text.to_string(),
        kind: MessageKind::Question3,
        reply,
    }) {
        Some(MessageReply::Yes) => Some(true),
        Some(MessageReply::No) => Some(false),
        _ => None,
    }
}

pub fn error_box(title: &str, text: &str) {
    if ui_silent() {
        eprintln!("[AuraArc SFX] {title}: {text}");
        return;
    }
    let _ = roundtrip(|reply| UiRequest::Message {
        title: title.to_string(),
        text: text.to_string(),
        kind: MessageKind::Error,
        reply,
    });
}

pub fn info_box(title: &str, text: &str) {
    if ui_silent() {
        eprintln!("[AuraArc SFX] {title}: {text}");
        return;
    }
    let _ = roundtrip(|reply| UiRequest::Message {
        title: title.to_string(),
        text: text.to_string(),
        kind: MessageKind::Info,
        reply,
    });
}

/// Диалог выбора каталога: выполняется на UI-потоке (нативный диалог).
pub fn pick_folder(title: &str) -> Option<PathBuf> {
    roundtrip(|reply| UiRequest::PickFolder {
        title: title.to_string(),
        reply,
    })
    .flatten()
}

/// Окно ввода ключа/пароля: Some(текст) — «Продолжить» (в т.ч. пустой),
/// None — отмена/Esc. Enter = «Продолжить».
pub fn input_card(title: &str, prompt: &str, password: bool, light: bool) -> Option<String> {
    roundtrip(|reply| UiRequest::Input {
        title: title.to_string(),
        prompt: prompt.to_string(),
        masked: password,
        light,
        reply,
    })
    .flatten()
}

fn ask_dir(
    title: &str,
    prompt: &str,
    path_label: &str,
    initial_path: &str,
    primary_label: &str,
    light: bool,
    image: &[u8],
) -> Option<String> {
    let reply = roundtrip(|reply| UiRequest::AskDir {
        title: title.to_string(),
        prompt: prompt.to_string(),
        path_label: path_label.to_string(),
        initial_path: initial_path.to_string(),
        primary_label: primary_label.to_string(),
        light,
        image: decode_card_image(image),
        reply,
    });
    ask_dir_reply(reply, initial_path)
}

/// Разбор ответа карточки каталога (`roundtrip`):
/// `Some(Some(p))` — подтверждение кнопкой (p может быть пустым, если поле
/// очистили: прежняя карточка в этом случае возвращала исходный путь);
/// `Some(None)` — пользователь нажал «Отмена»/Esc/крестик окна
/// (`answer_cancel`): это ОТКАЗ, а не пустое поле. Раньше обе ветки падали
/// в `Some(_) => исходный путь`, и установка продолжалась вопреки отмене
/// (жалоба пользователя: «нажал отмена — он распаковался»).
/// `None` — UI недоступен: тоже отказ (семантика `roundtrip`).
fn ask_dir_reply(reply: Option<Option<String>>, initial_path: &str) -> Option<String> {
    match reply {
        Some(Some(p)) if !p.trim().is_empty() => Some(p),
        Some(Some(_)) => Some(initial_path.to_string()),
        _ => None,
    }
}

/// Стилизованный вопрос перед установкой: каталог установки (поле +
/// «Обзор…»), кнопки primary/«Отмена». None — отказ.
pub fn ask_install(
    title: &str,
    prompt: &str,
    install_path: &str,
    light: bool,
    image: &[u8],
) -> Option<String> {
    ask_dir(
        title,
        prompt,
        "Каталог установки:",
        install_path,
        "Установить",
        light,
        image,
    )
}

/// Тот же запрос каталога с терминологией распаковки (Lite SFX).
pub fn ask_extract(
    title: &str,
    prompt: &str,
    destination: &str,
    light: bool,
    image: &[u8],
) -> Option<String> {
    ask_dir(
        title,
        prompt,
        "Распаковать в:",
        destination,
        "Распаковать",
        light,
        image,
    )
}

/// Карточка лицензии: Enter/«Принимаю» — true, Esc/«Отклоняю» — false.
pub fn license_card(title: &str, text: &str, light: bool, image: &[u8]) -> bool {
    matches!(
        roundtrip(|reply| UiRequest::License {
            title: title.to_string(),
            lead: "Прочитайте условия лицензии:".to_string(),
            text: text.to_string(),
            light,
            image: decode_card_image(image),
            reply,
        }),
        Some(true)
    )
}

/// Стилизованное финальное окно.
pub fn finish_card(title: &str, message: &str, light: bool, image: &[u8]) {
    let _ = roundtrip(|reply| UiRequest::TextCard {
        title: title.to_string(),
        lead: String::new(),
        text: message.to_string(),
        light,
        image: decode_card_image(image),
        reply,
    });
}

/// Карточка README после установки.
pub fn readme_card(title: &str, text: &str, light: bool, image: &[u8]) {
    let _ = roundtrip(|reply| UiRequest::TextCard {
        title: title.to_string(),
        lead: "Что нового и важное:".to_string(),
        text: text.to_string(),
        light,
        image: decode_card_image(image),
        reply,
    });
}

/// Показать окно прогресса; возвращает общее состояние для воркера.
/// Сбрасывает флаг отмены (новая операция).
pub fn progress_begin(title: &str, label: &str, light: bool) -> Arc<ProgressShared> {
    reset_progress_cancelled();
    let shared = ProgressShared::new();
    let _ = roundtrip(|reply| UiRequest::ProgressShow {
        title: title.to_string(),
        label: label.to_string(),
        light,
        shared: shared.clone(),
        reply,
    });
    shared
}

/// Скрыть окно прогресса (после завершения воркера).
pub fn progress_end() {
    let _ = roundtrip(|reply| UiRequest::ProgressHide { reply });
}

// ---------------------------------------------------------------------------
// Картинка фона карточек и иконка окон
// ---------------------------------------------------------------------------

/// Декодировать фоновую BMP/PNG карточки в RenderImage (None — битая
/// картинка: карточка рисуется на сплошном фоне темы, без падения).
fn decode_card_image(bytes: &[u8]) -> Option<Arc<gpui::RenderImage>> {
    if bytes.is_empty() {
        return None;
    }
    let decoded = image::load_from_memory(bytes).ok()?;
    let mut rgba = decoded.to_rgba8();
    // GPUI рендерит BGRA: каналы R/B меняются местами (как decode_static_image).
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Some(Arc::new(gpui::RenderImage::new(vec![image::Frame::new(
        rgba,
    )])))
}

/// Байты иконки окон из конфига (PNG или .ico; пусто — системная иконка).
/// GPUI использует WindowOptions.icon на платформах, которые это умеют (X11).
static WIN_ICON_BYTES: Mutex<Vec<u8>> = Mutex::new(Vec::new());

pub fn set_window_icon_bytes(bytes: &[u8]) {
    *WIN_ICON_BYTES.lock_recover() = bytes.to_vec();
}

fn decode_window_icon() -> Option<Arc<image::RgbaImage>> {
    let bytes = WIN_ICON_BYTES.lock_recover().clone();
    if bytes.is_empty() {
        return None;
    }
    image::load_from_memory(&bytes)
        .ok()
        .map(|d| Arc::new(d.to_rgba8()))
}

// ---------------------------------------------------------------------------
// Точка входа: единственное GPUI-приложение на процесс
// ---------------------------------------------------------------------------

/// Выполнить логику стаба (`flow` возвращает код выхода) в фоновом потоке,
/// обслуживая её UI-запро­сы из GPUI на главном потоке. Если логика не
/// запрашивала UI (тихая установка), GPUI не стартует вовсе.
pub fn run_flow<F>(flow: F) -> i32
where
    F: FnOnce() -> i32 + Send + 'static,
{
    let (req_tx, req_rx) = std::sync::mpsc::channel::<UiRequest>();
    let session = Arc::new(Session::new(req_tx));
    let _ = SESSION.set(session.clone());

    let flow_session = session.clone();
    let handle = std::thread::spawn(move || {
        let code =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(flow)).unwrap_or_else(|_| {
                eprintln!("AuraArc SFX: внутренняя ошибка (panic в логике установщика)");
                1
            });
        flow_session.finish(code);
    });

    // Ждём первого UI-запроса или завершения без UI (тихий режим).
    {
        let mut g = session.gate.lock_recover();
        while !g.ui_needed && !g.flow_done {
            g = session
                .cv
                .wait(g)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if g.flow_done && !g.ui_needed {
            let code = g.exit_code;
            drop(g);
            let _ = handle.join();
            return code;
        }
    }

    run_gpui_app(session.clone(), req_rx);

    // Приложение завершилось (штатно — по flow_done). Любой ещё
    // заблокированный поток логики должен получить отказ, а не висеть.
    session.mark_failed();
    let _ = handle.join();
    let code = session.gate.lock_recover().exit_code;
    code
}

fn run_gpui_app(session: Arc<Session>, req_rx: Receiver<UiRequest>) {
    use gpui_component::Root;
    use gpui_kit_assets::AllAssets;
    use gpui_platform::application;

    let icon = decode_window_icon();
    application()
        .with_assets(AllAssets)
        .run(move |cx: &mut App| {
            gpui_component::init(cx);
            // По умолчанию тёмная тема; карточка с light=true переключает её
            // при активации (см. poll task ниже).
            apply_theme(true, cx);
            cx.bind_keys(vec![
                gpui::KeyBinding::new("enter", SfxConfirm, Some("SfxCard")),
                gpui::KeyBinding::new("escape", SfxCancel, Some("SfxCard")),
                gpui::KeyBinding::new("escape", SfxCancel, None),
            ]);

            let bounds = Bounds::centered(None, size(px(620.0), px(460.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(520.0), px(380.0))),
                is_resizable: false,
                is_minimizable: false,
                titlebar: None,
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some("AuraArcSfx".to_string()),
                icon,
                ..WindowOptions::default()
            };

            let poll_session = session.clone();
            let opened = cx.open_window(options, move |window, cx| {
                window.set_window_title("AuraArc SFX");
                let view = cx.new(|cx| SfxView::new(window, cx));

                // Окно есть: поток логики может отправлять запросы (канал
                // неограниченный, poll task ниже их разберёт).
                poll_session.mark_serving();

                let close_view = view.clone();
                window.on_window_should_close(cx, move |_, app| {
                    // Закрытие окна никогда не завершает приложение: это
                    // семантический Esc для текущей карточки (для прогресса —
                    // запрос отмены), окно остаётся на случай следующих шагов.
                    close_view.update(app, |this, cx| this.on_close_request(cx));
                    false
                });

                spawn_poll_task(view.clone(), req_rx, poll_session.clone(), cx, window);
                cx.new(|cx| Root::new(view, window, cx))
            });
            if let Err(error) = opened {
                eprintln!("AuraArc SFX: не удалось открыть окно: {error}");
                session.mark_failed();
            }
        });
}

/// Фоновый цикл: разбирает очередь запросов потока логики, обновляет
/// прогресс и завершает приложение при flow_done.
fn spawn_poll_task(
    view: Entity<SfxView>,
    req_rx: Receiver<UiRequest>,
    session: Arc<Session>,
    cx: &mut App,
    _window: &mut Window,
) {
    let task = cx.spawn(async move |cx| {
        let mut seq: u64 = 0;
        let mut applied_light: Option<bool> = None;
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(60))
                .await;
            let mut incoming: Vec<UiRequest> = Vec::new();
            while let Ok(req) = req_rx.try_recv() {
                incoming.push(req);
            }
            let done = session.flow_done();
            cx.update(|app| {
                for req in incoming {
                    match req {
                        UiRequest::PickFolder { title, reply } => {
                            let _ = reply.send(pick_folder_native(&title));
                        }
                        UiRequest::ProgressHide { reply } => {
                            view.update(app, |this, cx| this.hide_progress(cx));
                            let _ = reply.send(());
                        }
                        other => {
                            seq += 1;
                            let card = CardState::from_request(other, seq);
                            if let Some(light) = card.light {
                                if applied_light != Some(light) {
                                    apply_theme(!light, app);
                                    applied_light = Some(light);
                                }
                            }
                            view.update(app, |this, cx| {
                                if this.current.is_none() {
                                    this.set_current(card, cx);
                                } else {
                                    this.pending.push_back(card);
                                }
                            });
                        }
                    }
                }
                view.update(app, |this, cx| {
                    this.poll_progress(cx);
                    this.promote_pending(cx);
                });
                if done {
                    app.quit();
                }
            });
            if done {
                break;
            }
        }
    });
    task.detach();
}

// ---------------------------------------------------------------------------
// View: текущая карточка установщика
// ---------------------------------------------------------------------------

enum CardBody {
    Message {
        text: String,
        kind: MessageKind,
        reply: Option<Sender<MessageReply>>,
    },
    Input {
        prompt: String,
        masked: bool,
        reply: Option<Sender<Option<String>>>,
    },
    AskDir {
        prompt: String,
        path_label: String,
        initial_path: String,
        primary_label: String,
        reply: Option<Sender<Option<String>>>,
    },
    License {
        lead: String,
        text: String,
        reply: Option<Sender<bool>>,
    },
    Text {
        lead: String,
        text: String,
        reply: Option<Sender<()>>,
    },
    Progress {
        label: String,
        shared: Arc<ProgressShared>,
        reply: Option<Sender<()>>,
    },
}

struct CardState {
    seq: u64,
    title: String,
    light: Option<bool>,
    image: Option<Arc<gpui::RenderImage>>,
    body: CardBody,
}

impl CardState {
    fn from_request(req: UiRequest, seq: u64) -> Self {
        match req {
            UiRequest::Message {
                title,
                text,
                kind,
                reply,
            } => Self {
                seq,
                title,
                light: None,
                image: None,
                body: CardBody::Message {
                    text,
                    kind,
                    reply: Some(reply),
                },
            },
            UiRequest::Input {
                title,
                prompt,
                masked,
                light,
                reply,
            } => Self {
                seq,
                title,
                light: Some(light),
                image: None,
                body: CardBody::Input {
                    prompt,
                    masked,
                    reply: Some(reply),
                },
            },
            UiRequest::AskDir {
                title,
                prompt,
                path_label,
                initial_path,
                primary_label,
                light,
                image,
                reply,
            } => Self {
                seq,
                title,
                light: Some(light),
                image,
                body: CardBody::AskDir {
                    prompt,
                    path_label,
                    initial_path,
                    primary_label,
                    reply: Some(reply),
                },
            },
            UiRequest::License {
                title,
                lead,
                text,
                light,
                image,
                reply,
            } => Self {
                seq,
                title,
                light: Some(light),
                image,
                body: CardBody::License {
                    lead,
                    text,
                    reply: Some(reply),
                },
            },
            UiRequest::TextCard {
                title,
                lead,
                text,
                light,
                image,
                reply,
            } => Self {
                seq,
                title,
                light: Some(light),
                image,
                body: CardBody::Text {
                    lead,
                    text,
                    reply: Some(reply),
                },
            },
            UiRequest::ProgressShow {
                title,
                label,
                light,
                shared,
                reply,
            } => Self {
                seq,
                title,
                light: Some(light),
                image: None,
                body: CardBody::Progress {
                    label,
                    shared,
                    reply: Some(reply),
                },
            },
            // PickFolder/ProgressHide обрабатываются poll task до сюда.
            UiRequest::PickFolder { .. } | UiRequest::ProgressHide { .. } => Self {
                seq,
                title: String::new(),
                light: None,
                image: None,
                body: CardBody::Text {
                    lead: String::new(),
                    text: String::new(),
                    reply: None,
                },
            },
        }
    }
}

struct SfxView {
    input: Entity<InputState>,
    /// seq карточки, для которой input уже сконфигурирован (1 раз на карточку).
    input_seq: u64,
    focus: FocusHandle,
    current: Option<CardState>,
    pending: VecDeque<CardState>,
    started: bool,
    last_title: String,
    title_seq: u64,
    // кэш последнего показанного прогресса (notify только при изменениях)
    prog_permille: u32,
    prog_text: String,
    prog_cancelled: bool,
}

impl SfxView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        cx.subscribe(&input, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.answer_primary(cx);
            }
        })
        .detach();
        Self {
            input,
            input_seq: 0,
            focus: cx.focus_handle(),
            current: None,
            pending: VecDeque::new(),
            started: false,
            last_title: "AuraArc SFX".to_string(),
            title_seq: 0,
            prog_permille: 0,
            prog_text: String::new(),
            prog_cancelled: false,
        }
    }

    /// Сделать карточку текущей: подтвердить показ прогресса, запомнить заголовок.
    fn set_current(&mut self, mut card: CardState, cx: &mut Context<Self>) {
        self.last_title = card.title.clone();
        self.started = true;
        if let CardBody::Progress { reply, .. } = &mut card.body {
            if let Some(tx) = reply.take() {
                let _ = tx.send(());
            }
        }
        self.current = Some(card);
        cx.notify();
    }

    fn promote_pending(&mut self, cx: &mut Context<Self>) {
        if self.current.is_none() {
            if let Some(card) = self.pending.pop_front() {
                self.set_current(card, cx);
            }
        }
    }

    fn hide_progress(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.current.as_ref().map(|c| &c.body),
            Some(CardBody::Progress { .. })
        ) {
            self.current = None;
        }
        // Прогресс не должен залеживаться в очереди (последовательный flow
        // этого не допускает, но подтвердим получателей на всякий случай).
        let mut kept: VecDeque<CardState> = VecDeque::new();
        while let Some(mut card) = self.pending.pop_front() {
            if let CardBody::Progress { reply, .. } = &mut card.body {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(());
                }
            } else {
                kept.push_back(card);
            }
        }
        self.pending = kept;
        cx.notify();
    }

    fn poll_progress(&mut self, cx: &mut Context<Self>) {
        let Some(card) = &self.current else { return };
        if let CardBody::Progress { shared, .. } = &card.body {
            let (permille, text) = shared.snapshot();
            let cancelled = progress_cancelled();
            if permille != self.prog_permille
                || text != self.prog_text
                || cancelled != self.prog_cancelled
            {
                self.prog_permille = permille;
                self.prog_text = text;
                self.prog_cancelled = cancelled;
                cx.notify();
            }
        }
    }

    /// Закрытие окна (крестик): семантический Esc; для прогресса — отмена.
    fn on_close_request(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.current.as_ref().map(|c| &c.body),
            Some(CardBody::Progress { .. })
        ) {
            PROG_CANCEL.store(true, Ordering::SeqCst);
            cx.notify();
            return;
        }
        self.answer_cancel(cx);
    }

    fn input_value(&self, cx: &mut Context<Self>) -> String {
        self.input.read(cx).value().to_string()
    }

    /// Primary-действие карточки (кнопка по умолчанию / Enter).
    fn answer_primary(&mut self, cx: &mut Context<Self>) {
        let Some(mut card) = self.current.take() else {
            return;
        };
        match &mut card.body {
            CardBody::Message { kind, reply, .. } => {
                let value = match kind {
                    MessageKind::Info | MessageKind::Error => MessageReply::Ok,
                    MessageKind::Question | MessageKind::Question3 => MessageReply::Yes,
                };
                if let Some(tx) = reply.take() {
                    let _ = tx.send(value);
                }
            }
            CardBody::Input { reply, .. } => {
                let value = self.input_value(cx);
                if let Some(tx) = reply.take() {
                    let _ = tx.send(Some(value));
                }
            }
            CardBody::AskDir { reply, .. } => {
                let value = self.input_value(cx);
                if let Some(tx) = reply.take() {
                    let _ = tx.send(Some(value));
                }
            }
            CardBody::License { reply, .. } => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(true);
                }
            }
            CardBody::Text { reply, .. } => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(());
                }
            }
            CardBody::Progress { .. } => {
                PROG_CANCEL.store(true, Ordering::SeqCst);
                self.current = Some(card);
                cx.notify();
                return;
            }
        }
        self.promote_pending(cx);
        cx.notify();
    }

    /// Отмена карточки (Esc / «Отмена» / закрытие окна).
    fn answer_cancel(&mut self, cx: &mut Context<Self>) {
        let Some(mut card) = self.current.take() else {
            return;
        };
        match &mut card.body {
            CardBody::Message { kind, reply, .. } => {
                let value = match kind {
                    MessageKind::Info | MessageKind::Error => MessageReply::Ok,
                    MessageKind::Question => MessageReply::No,
                    MessageKind::Question3 => MessageReply::Cancel,
                };
                if let Some(tx) = reply.take() {
                    let _ = tx.send(value);
                }
            }
            CardBody::Input { reply, .. } => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(None);
                }
            }
            CardBody::AskDir { reply, .. } => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(None);
                }
            }
            CardBody::License { reply, .. } => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(false);
                }
            }
            CardBody::Text { reply, .. } => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(());
                }
            }
            CardBody::Progress { .. } => {
                PROG_CANCEL.store(true, Ordering::SeqCst);
                self.current = Some(card);
                cx.notify();
                return;
            }
        }
        self.promote_pending(cx);
        cx.notify();
    }

    /// Один раз на карточку Input/AskDir: (пере)создать поле ввода с нужной
    /// маской/начальным значением, подписаться на Enter, сфокусироваться.
    /// Вызывается из render (там есть &mut Window).
    fn ensure_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = &self.current else { return };
        let (masked, initial) = match &card.body {
            CardBody::Input { masked, .. } => (*masked, String::new()),
            CardBody::AskDir { initial_path, .. } => (false, initial_path.clone()),
            _ => return,
        };
        if self.input_seq == card.seq {
            return;
        }
        self.input_seq = card.seq;
        let entity = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(masked)
                .default_value(SharedString::from(initial))
        });
        self.input = entity.clone();
        cx.subscribe(&entity, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.answer_primary(cx);
            }
        })
        .detach();
        let handle = entity.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    fn render_titlebar(&self) -> impl IntoElement {
        let title = match &self.current {
            Some(card) => card.title.clone(),
            None => self.last_title.clone(),
        };
        h_flex()
            .w_full()
            .h(px(36.0))
            .min_h(px(36.0))
            .items_center()
            .bg(rgb_h(SIDE))
            .border_b_1()
            .border_color(rgb_h(LINE))
            .child(
                gpui_div()
                    .id("sfx-title-drag")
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
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb_h(TEXT))
                            .child(title),
                    ),
            )
            .child(
                gpui_div()
                    .id("sfx-title-close")
                    .w(px(42.0))
                    .h(px(35.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .window_control_area(WindowControlArea::Close)
                    .text_size(px(16.0))
                    .text_color(rgb_h(SUB))
                    .hover(|style| style.bg(tint(BAD, 0.24)).text_color(rgb_h(BAD)))
                    .child("×"),
            )
    }

    fn primary_button(&self, label: SharedString, cx: &mut Context<Self>) -> AnyElement {
        Button::new("sfx-primary")
            .primary()
            .label(label)
            .on_click(cx.listener(|this, _, _, cx| this.answer_primary(cx)))
            .into_any_element()
    }

    fn cancel_button(&self, label: SharedString, cx: &mut Context<Self>) -> AnyElement {
        Button::new("sfx-cancel")
            .label(label)
            .on_click(cx.listener(|this, _, _, cx| this.answer_cancel(cx)))
            .into_any_element()
    }

    fn buttons_row(&self, buttons: Vec<AnyElement>) -> impl IntoElement {
        h_flex()
            .w_full()
            .flex_none()
            .justify_end()
            .gap(px(8.0))
            .children(buttons)
    }

    fn render_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(card) = &self.current else {
            return if self.started {
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb_h(MUTED))
                            .child("Работает…"),
                    )
                    .into_any_element()
            } else {
                div().flex_1().into_any_element()
            };
        };

        // flex_1, а не h_full: процентная высота в GPUI Fast не даёт
        // определённой высоты flex-цепочке — скролл-панель лицензии тогда
        // раздувалась по контенту и уносила кнопки за окно. Вся цепочка
        // (root → padded → content → scroll) идёт через flex_1/min_h_0.
        let mut content = v_flex()
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .gap(px(14.0))
            .child(
                div()
                    .text_size(px(16.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb_h(TEXT))
                    .child(card.title.clone()),
            );

        match &card.body {
            CardBody::Message { text, kind, .. } => {
                content = content.child(
                    div()
                        .text_size(px(13.0))
                        .text_color(rgb_h(TEXT))
                        .child(text.clone()),
                );
                let buttons: Vec<AnyElement> = match kind {
                    MessageKind::Question => vec![
                        self.cancel_button(SharedString::from(auraarc_ui::i18n::tr("btn_no")), cx),
                        self.primary_button(
                            SharedString::from(auraarc_ui::i18n::tr("btn_yes")),
                            cx,
                        ),
                    ],
                    MessageKind::Question3 => vec![
                        self.cancel_button(
                            SharedString::from(auraarc_ui::i18n::tr("btn_cancel")),
                            cx,
                        ),
                        self.cancel_button(SharedString::from(auraarc_ui::i18n::tr("btn_no")), cx),
                        self.primary_button(
                            SharedString::from(auraarc_ui::i18n::tr("btn_yes")),
                            cx,
                        ),
                    ],
                    MessageKind::Info | MessageKind::Error => {
                        vec![self
                            .primary_button(SharedString::from(auraarc_ui::i18n::tr("btn_ok")), cx)]
                    }
                };
                content = content
                    .child(div().flex_1())
                    .child(self.buttons_row(buttons));
            }
            CardBody::Input { prompt, masked, .. } => {
                let mut field = Input::new(&self.input).w_full();
                if *masked {
                    field = field.mask_toggle();
                }
                content = content
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(rgb_h(TEXT))
                            .child(prompt.clone()),
                    )
                    .child(field)
                    .child(div().flex_1())
                    .child(self.buttons_row(vec![
                        self.cancel_button(
                            SharedString::from(auraarc_ui::i18n::tr("btn_cancel")),
                            cx,
                        ),
                        self.primary_button(
                            SharedString::from(auraarc_ui::i18n::tr("btn_continue")),
                            cx,
                        ),
                    ]));
            }
            CardBody::AskDir {
                prompt,
                path_label,
                primary_label,
                ..
            } => {
                content = content
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(rgb_h(TEXT))
                            .child(prompt.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb_h(SUB))
                            .child(path_label.clone()),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .gap(px(8.0))
                            .child(Input::new(&self.input).flex_1().min_w_0())
                            .child(
                                Button::new("sfx-browse")
                                    .label(auraarc_ui::i18n::tr("btn_browse"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if let Some(path) =
                                            pick_folder_native("Выберите каталог установки")
                                        {
                                            let text = path.to_string_lossy().to_string();
                                            this.input
                                                .update(cx, |s, cx| s.set_value(text, window, cx));
                                        }
                                    })),
                            ),
                    )
                    .child(div().flex_1())
                    .child(self.buttons_row(vec![
                        self.cancel_button(
                            SharedString::from(auraarc_ui::i18n::tr("btn_cancel")),
                            cx,
                        ),
                        self.primary_button(SharedString::from(primary_label.clone()), cx),
                    ]));
            }
            CardBody::License { lead, text, .. } => {
                content = content
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(rgb_h(TEXT))
                            .child(lead.clone()),
                    )
                    .child(scrollable_text(text))
                    .child(self.buttons_row(vec![
                        self.cancel_button(
                            SharedString::from(auraarc_ui::i18n::tr("btn_decline")),
                            cx,
                        ),
                        self.primary_button(
                            SharedString::from(auraarc_ui::i18n::tr("btn_accept")),
                            cx,
                        ),
                    ]));
            }
            CardBody::Text { lead, text, .. } => {
                if !lead.is_empty() {
                    content = content.child(
                        div()
                            .text_size(px(13.0))
                            .text_color(rgb_h(TEXT))
                            .child(lead.clone()),
                    );
                }
                content = content
                    .child(scrollable_text(text))
                    .child(self.buttons_row(vec![self.primary_button(
                        SharedString::from(auraarc_ui::i18n::tr("btn_done")),
                        cx,
                    )]));
            }
            CardBody::Progress { label, .. } => {
                let text = if self.prog_text.is_empty() {
                    label.clone()
                } else {
                    self.prog_text.clone()
                };
                let percent = self.prog_permille / 10;
                content = content
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .text_color(rgb_h(SUB))
                            .child(text),
                    )
                    .child(progress_bar(self.prog_permille))
                    .child(div().flex_1())
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(rgb_h(MUTED))
                                    .child(format!("{percent}%")),
                            )
                            .child(
                                Button::new("sfx-progress-cancel")
                                    .label(if self.prog_cancelled {
                                        auraarc_ui::i18n::tr("btn_cancelling")
                                    } else {
                                        auraarc_ui::i18n::tr("btn_cancel")
                                    })
                                    .disabled(self.prog_cancelled)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.on_close_request(cx);
                                    })),
                            ),
                    );
            }
        }

        // Фоновая картинка карточки (если задана в конфиге): подложка под
        // полупрозрачной панелью темы; битая картинка уже отсечена декодером.
        let padded = v_flex()
            .w_full()
            .flex_1()
            .min_h_0()
            .p(px(20.0))
            .child(content);
        match &card.image {
            Some(image) => gpui_div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(
                    gpui_div().absolute().inset_0().child(
                        gpui::img(image.clone())
                            .object_fit(gpui::ObjectFit::Cover)
                            .size_full(),
                    ),
                )
                .child(
                    gpui_div()
                        .relative()
                        .flex()
                        .flex_col()
                        .w_full()
                        .h_full()
                        .bg(tint(BG, 0.82))
                        .child(padded),
                )
                .into_any_element(),
            None => padded.into_any_element(),
        }
    }
}

impl Render for SfxView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_input(window, cx);
        if let Some(card) = &self.current {
            if self.title_seq != card.seq {
                self.title_seq = card.seq;
                window.set_window_title(&card.title);
            }
        }
        v_flex()
            .id("sfx-root")
            .size_full()
            .overflow_hidden()
            .bg(rgb_h(BG))
            .track_focus(&self.focus)
            .key_context("SfxCard")
            .on_action(cx.listener(|this, _: &SfxConfirm, _, cx| {
                this.answer_primary(cx);
            }))
            .on_action(cx.listener(|this, _: &SfxCancel, _, cx| {
                this.answer_cancel(cx);
            }))
            .child(self.render_titlebar())
            .child(self.render_body(cx))
    }
}

/// Прокручиваемая текстовая панель (лицензия / README / финал).
///
/// Лейаут как в Dialog gpui-component: внешняя flex_1-обёртка с
/// overflow_hidden держит высоту, внутренний size_full-скролл прокручивается
/// внутри неё. Страховочный max_h гарантирует границу даже если цепочка
/// высот окажется неопределённой — раньше панель без него раздувалась по
/// контенту, кнопки уезжали за окно, а скролл не появлялся.
fn scrollable_text(text: &str) -> impl IntoElement {
    div()
        .w_full()
        .flex_1()
        .min_h_0()
        .max_h(px(260.0))
        .overflow_hidden()
        .rounded(px(8.0))
        .border_1()
        .border_color(rgb_h(LINE))
        .bg(rgb_h(PANEL))
        .child(
            v_flex()
                .id("sfx-text-scroll")
                .size_full()
                .overflow_y_scrollbar()
                .child(
                    div()
                        .w_full()
                        .p(px(12.0))
                        .pr(px(20.0))
                        .text_size(px(12.5))
                        .text_color(rgb_h(TEXT))
                        .child(text.to_string()),
                ),
        )
}

fn progress_bar(permille: u32) -> impl IntoElement {
    let fraction = (permille.min(1000) as f32 / 1000.0).clamp(0.0, 1.0);
    div()
        .id("sfx-progress-bar")
        .relative()
        .w_full()
        .h(px(8.0))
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

// ---------------------------------------------------------------------------
// Платформенные операции (не UI)
// ---------------------------------------------------------------------------

/// Раскрыть переменные окружения (%VAR%) чистым Rust: известная переменная
/// заменяется значением, неизвестная остаётся как есть. Работает на всех
/// платформах и не зависит от ExpandEnvironmentStringsW.
pub fn expand_env(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(v) => out.push_str(&v),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            _ => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Каталог ярлыков по location из конфига: "desktop" / "startmenu" /
/// произвольный путь (с раскрытием %VAR%).
pub fn shortcut_dir(loc: &str) -> String {
    match loc {
        "desktop" => desktop_dir(),
        "startmenu" => start_menu_dir(),
        other => expand_env(other),
    }
}

#[cfg(windows)]
fn desktop_dir() -> String {
    expand_env("%USERPROFILE%\\Desktop")
}

#[cfg(windows)]
fn start_menu_dir() -> String {
    expand_env("%APPDATA%\\Microsoft\\Windows\\Start Menu\\Programs")
}

#[cfg(not(windows))]
fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(not(windows))]
fn desktop_dir() -> String {
    if let Ok(x) = std::env::var("XDG_DESKTOP_DIR") {
        if !x.is_empty() {
            return x;
        }
    }
    home_dir().join("Desktop").to_string_lossy().to_string()
}

#[cfg(not(windows))]
fn start_menu_dir() -> String {
    if let Ok(x) = std::env::var("XDG_DATA_HOME") {
        if !x.is_empty() {
            return PathBuf::from(x)
                .join("applications")
                .to_string_lossy()
                .to_string();
        }
    }
    home_dir()
        .join(".local/share/applications")
        .to_string_lossy()
        .to_string()
}

fn split_cmdline(program: &str) -> (String, String) {
    let program = program.trim();
    if let Some(rest) = program.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return (rest[..end].to_string(), rest[end + 1..].trim().to_string());
        }
    }
    match program.split_once(' ') {
        Some((a, b)) => (a.to_string(), b.to_string()),
        None => (program.to_string(), String::new()),
    }
}

/// Создать ярлык: Windows — .lnk (IShellLinkW), unix — .desktop.
/// `icon` — «путь[,индекс]»; индекс на unix игнорируется.
pub fn create_shortcut(
    dir: &str,
    name: &str,
    target: &str,
    args: &str,
    icon: &str,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        create_shortcut_windows(dir, name, target, args, icon)
    }
    #[cfg(unix)]
    {
        create_shortcut_unix(dir, name, target, args, icon)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (dir, name, target, args, icon);
        Err("Создание ярлыков на этой платформе не поддерживается".to_string())
    }
}

#[cfg(unix)]
fn create_shortcut_unix(
    dir: &str,
    name: &str,
    target: &str,
    args: &str,
    icon: &str,
) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{dir}: {e}"))?;
    let exec = if args.trim().is_empty() {
        format!("\"{target}\"")
    } else {
        format!("\"{target}\" {args}")
    };
    let workdir = std::path::Path::new(target)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut body = format!(
        "[Desktop Entry]\nType=Application\nVersion=1.0\nName={name}\nExec={exec}\nTerminal=false\nCategories=Utility;\n"
    );
    if !workdir.is_empty() {
        body.push_str(&format!("Path={workdir}\n"));
    }
    if !icon.is_empty() {
        let (ipath, _) = match icon.rsplit_once(',') {
            Some((p, sfx)) if !p.is_empty() && sfx.trim().parse::<i32>().is_ok() => {
                (p.to_string(), sfx.trim().parse::<i32>().unwrap_or(0))
            }
            _ => (icon.to_string(), 0),
        };
        let ipath = expand_env(&ipath);
        body.push_str(&format!("Icon={ipath}\n"));
    }
    let safe_name: String = name
        .chars()
        .map(|c| if c == '/' || c == '\\' { '_' } else { c })
        .collect();
    let path = std::path::PathBuf::from(dir).join(format!("{safe_name}.desktop"));
    std::fs::write(&path, body).map_err(|e| format!("{}: {e}", path.display()))?;
    // Файлы на рабочем столе Linux запускаются только с битом исполнения.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
    }
    Ok(())
}

/// Запуск программы (опционально с ожиданием). verb = Some("runas") —
/// запрос прав администратора (UAC на Windows, pkexec на unix).
pub fn run_program_verb(
    dir: &str,
    program: &str,
    wait: bool,
    verb: Option<&str>,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        run_program_windows(dir, program, wait, verb)
    }
    #[cfg(unix)]
    {
        run_program_unix(dir, program, wait, verb)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (dir, program, wait, verb);
        Err("Запуск программ на этой платформе не поддерживается".to_string())
    }
}

/// Запуск программы (опционально с ожиданием завершения).
pub fn run_program(dir: &str, program: &str, wait: bool) -> Result<(), String> {
    run_program_verb(dir, program, wait, None)
}

#[cfg(unix)]
fn split_args(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut has_token = false;
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\'' if !in_double => {
                in_single = !in_single;
                has_token = true;
            }
            '"' if !in_single => {
                in_double = !in_double;
                has_token = true;
            }
            '\\' if in_double => {
                if let Some(next) = chars.next() {
                    cur.push(next);
                    has_token = true;
                }
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if has_token {
                    out.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            c => {
                cur.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        out.push(cur);
    }
    out
}

#[cfg(unix)]
fn run_program_unix(
    dir: &str,
    program: &str,
    wait: bool,
    verb: Option<&str>,
) -> Result<(), String> {
    let (prog, args_str) = split_cmdline(program);
    let prog = expand_env(&prog);
    let args = split_args(&expand_env(&args_str));
    let mut cmd = if verb == Some("runas") {
        let mut c = std::process::Command::new("pkexec");
        c.arg(&prog).args(&args);
        c
    } else {
        let mut c = std::process::Command::new(&prog);
        c.args(&args);
        c
    };
    if !dir.is_empty() {
        cmd.current_dir(dir);
    }
    if wait {
        let status = cmd
            .status()
            .map_err(|e| format!("Не удалось запустить «{prog}»: {e}"))?;
        // pkexec: 126 — диалог отклонён/ошибка авторизации, 127 — не найден.
        if verb == Some("runas") && matches!(status.code(), Some(126) | Some(127)) {
            return Err("Запуск с правами администратора отменён пользователем".to_string());
        }
        Ok(())
    } else {
        cmd.spawn()
            .map_err(|e| format!("Не удалось запустить «{prog}»: {e}"))?;
        Ok(())
    }
}

/// Нативный диалог выбора каталога (вызывается на UI-потоке).
fn pick_folder_native(title: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        pick_folder_windows(title)
    }
    #[cfg(not(windows))]
    {
        rfd::FileDialog::new().set_title(title).pick_folder()
    }
}

// ---------------------------------------------------------------------------
// Windows: ярлыки, запуск, выбор папки (COM)
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

#[cfg(windows)]
const CLSID_SHELL_LINK: windows::core::GUID =
    windows::core::GUID::from_u128(0x00021401_0000_0000_C000_000000000046);
#[cfg(windows)]
const CLSID_FILE_OPEN_DIALOG: windows::core::GUID =
    windows::core::GUID::from_u128(0xDC1C5A9C_E88A_4dde_A5A1_60F82A20AEF7);

#[cfg(windows)]
fn create_shortcut_windows(
    dir: &str,
    name: &str,
    target: &str,
    args: &str,
    icon: &str,
) -> Result<(), String> {
    use windows::core::{Interface, PCWSTR};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::IShellLinkW;
    unsafe {
        // COM должен быть инициализирован в текущем потоке перед CoCreateInstance.
        // В нетихом режиме GPUI делает это как побочный эффект; в тихом (/S) GPUI
        // не стартует, поэтому инициализируем явно здесь (аналогично pick_folder_windows).
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&CLSID_SHELL_LINK, None, CLSCTX_ALL)
            .map_err(|e| format!("IShellLinkW: {e}"))?;
        link.SetPath(PCWSTR::from_raw(wide(target).as_ptr()))
            .map_err(|e| format!("SetPath: {e}"))?;
        if !args.is_empty() {
            let _ = link.SetArguments(PCWSTR::from_raw(wide(args).as_ptr()));
        }
        if !icon.is_empty() {
            let (ipath, idx) = match icon.rsplit_once(',') {
                Some((p, sfx)) if !p.is_empty() && sfx.trim().parse::<i32>().is_ok() => {
                    (p.to_string(), sfx.trim().parse::<i32>().unwrap_or(0))
                }
                _ => (icon.to_string(), 0),
            };
            let _ = link.SetIconLocation(PCWSTR::from_raw(wide(&ipath).as_ptr()), idx);
        }
        if let Some(tdir) = std::path::Path::new(target).parent() {
            let _ =
                link.SetWorkingDirectory(PCWSTR::from_raw(wide(&tdir.to_string_lossy()).as_ptr()));
        }
        std::fs::create_dir_all(dir).map_err(|e| format!("{dir}: {e}"))?;
        let file: windows::Win32::System::Com::IPersistFile =
            link.cast().map_err(|e| format!("IPersistFile: {e}"))?;
        let path = std::path::PathBuf::from(dir).join(format!("{name}.lnk"));
        file.Save(
            PCWSTR::from_raw(wide(&path.to_string_lossy()).as_ptr()),
            true,
        )
        .map_err(|e| format!("Сохранение ярлыка: {e}"))?;
        Ok(())
    }
}

#[cfg(windows)]
fn run_program_windows(
    dir: &str,
    program: &str,
    wait: bool,
    verb: Option<&str>,
) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    unsafe {
        let (prog, args) = split_cmdline(program);
        let prog = expand_env(&prog);
        let args = expand_env(&args);
        // Буферы wide() держим живыми до вызова ShellExecuteExW.
        let prog_w = wide(&prog);
        let args_w = wide(&args);
        let dir_w = wide(dir);
        let verb_w = verb.map(wide);
        let mut sei = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: if wait {
                SEE_MASK_NOCLOSEPROCESS
            } else {
                windows::Win32::UI::Shell::SEE_MASK_DEFAULT
            },
            lpVerb: match &verb_w {
                Some(v) => PCWSTR::from_raw(v.as_ptr()),
                None => PCWSTR::null(),
            },
            lpFile: PCWSTR::from_raw(prog_w.as_ptr()),
            lpParameters: PCWSTR::from_raw(args_w.as_ptr()),
            lpDirectory: PCWSTR::from_raw(dir_w.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        ShellExecuteExW(&mut sei).map_err(|e| format!("Не удалось запустить «{prog}»: {e}"))?;
        if wait && !sei.hProcess.is_invalid() {
            let _ = WaitForSingleObject(sei.hProcess, INFINITE);
            let _ = CloseHandle(sei.hProcess);
        }
        Ok(())
    }
}

/// Выбор каталога на Windows: современный IFileOpenDialog, запасные пути —
/// дозапись кокласса в HKCU и классический SHBrowseForFolderW.
#[cfg(windows)]
fn pick_folder_windows(title: &str) -> Option<PathBuf> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    use windows::Win32::UI::Shell::{
        IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };
    unsafe {
        // Поток логики инициализирует COM в своём потоке; UI-потоку нужен
        // свой вызов (ошибка «другой режим» игнорируется — диалог при этом
        // обычно работает и из MTA GPUI).
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
        let dialog: IFileOpenDialog =
            match CoCreateInstance(&CLSID_FILE_OPEN_DIALOG, None, CLSCTX_ALL) {
                Ok(d) => d,
                Err(e) => {
                    if e.code().0 == 0x8004_0154u32 as i32 && register_dialog_class_in_hkcu() {
                        match CoCreateInstance(&CLSID_FILE_OPEN_DIALOG, None, CLSCTX_ALL) {
                            Ok(d) => d,
                            Err(_) => return classic_pick_folder(title),
                        }
                    } else {
                        return classic_pick_folder(title);
                    }
                }
            };
        let mut opts = dialog.GetOptions().ok()?;
        opts |= FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM;
        dialog.SetOptions(opts).ok()?;
        let t = wide(title);
        dialog.SetTitle(PCWSTR::from_raw(t.as_ptr())).ok()?;
        dialog
            .Show(windows::Win32::Foundation::HWND::default())
            .ok()?;
        let item = dialog.GetResult().ok()?;
        let name: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let ptr = name.as_ptr();
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let s = String::from_utf16_lossy(slice);
        windows::Win32::System::Com::CoTaskMemFree(Some(ptr as *const core::ffi::c_void));
        Some(PathBuf::from(s))
    }
}

#[cfg(windows)]
unsafe fn classic_pick_folder(title: &str) -> Option<PathBuf> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        SHBrowseForFolderW, SHGetPathFromIDListW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
        BROWSEINFOW,
    };

    let title_w = wide(title);
    let mut display = [0u16; 260];
    let mut bi = BROWSEINFOW::default();
    bi.hwndOwner = windows::Win32::Foundation::HWND::default();
    bi.lpszTitle = PCWSTR::from_raw(title_w.as_ptr());
    bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
    bi.pszDisplayName = PWSTR::from_raw(display.as_mut_ptr());

    let pidl = SHBrowseForFolderW(&bi);
    if pidl.is_null() {
        return None;
    }
    let mut path = [0u16; 260];
    let ok = SHGetPathFromIDListW(pidl, &mut path).as_bool();
    CoTaskMemFree(Some(pidl as *const core::ffi::c_void));
    if ok {
        let len = path.iter().position(|&c| c == 0).unwrap_or(0);
        Some(PathBuf::from(String::from_utf16_lossy(&path[..len])))
    } else {
        None
    }
}

#[cfg(windows)]
fn register_dialog_class_in_hkcu() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, REG_SZ,
    };

    const CLSID_STR: &str = "{DC1C5A9C-E88A-4DDE-A5A1-60F82A20AEF7}";
    unsafe {
        let mut sysdir = [0u16; 260];
        let n = windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut sysdir));
        let n = (n as usize).min(260);
        let comdlg = format!("{}\\shell32.dll", String::from_utf16_lossy(&sysdir[..n]));

        let clsid_key = wide(&format!("Software\\Classes\\CLSID\\{CLSID_STR}"));
        let mut hk = HKEY::default();
        if RegCreateKeyW(
            HKEY_CURRENT_USER,
            PCWSTR::from_raw(clsid_key.as_ptr()),
            &mut hk,
        )
        .is_err()
        {
            return false;
        }
        let friendly = wide("File Open Dialog");
        let _ = RegSetValueExW(
            hk,
            PCWSTR::null(),
            0,
            REG_SZ,
            Some(std::slice::from_raw_parts(
                friendly.as_ptr() as *const u8,
                friendly.len() * 2,
            )),
        );

        let inproc_key = wide(&format!(
            "Software\\Classes\\CLSID\\{CLSID_STR}\\InprocServer32"
        ));
        let mut hk2 = HKEY::default();
        if RegCreateKeyW(
            HKEY_CURRENT_USER,
            PCWSTR::from_raw(inproc_key.as_ptr()),
            &mut hk2,
        )
        .is_err()
        {
            let _ = RegCloseKey(hk);
            return false;
        }
        let comdlg_w = wide(&comdlg);
        let _ = RegSetValueExW(
            hk2,
            PCWSTR::null(),
            0,
            REG_SZ,
            Some(std::slice::from_raw_parts(
                comdlg_w.as_ptr() as *const u8,
                comdlg_w.len() * 2,
            )),
        );
        let threading = wide("Apartment");
        let threading_name = wide("ThreadingModel");
        let _ = RegSetValueExW(
            hk2,
            PCWSTR::from_raw(threading_name.as_ptr()),
            0,
            REG_SZ,
            Some(std::slice::from_raw_parts(
                threading.as_ptr() as *const u8,
                threading.len() * 2,
            )),
        );
        let _ = RegCloseKey(hk2);
        let _ = RegCloseKey(hk);
    }
    true
}

/// Раунд 66 (10.6): записать ключ Uninstall в реестре Windows
/// (HKLM, с фолбэком на HKCU). Позволяет найти программу в
/// «Параметры → Приложения → Установленные приложения».
#[cfg(windows)]
pub fn write_uninstall_registry(
    install_dir: &std::path::Path,
    uninstall_name: &str,
    title: &str,
) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        HKEY_LOCAL_MACHINE, REG_SZ,
    };

    const UNINSTALL_SUBKEY: &str =
        "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\AuraArc";

    unsafe {
        let mut hk = HKEY::default();
        let mut opened = false;

        // Пробуем HKLM, при отказе — HKCU
        for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
            let status = RegCreateKeyW(
                root,
                PCWSTR::from_raw(wide(UNINSTALL_SUBKEY).as_ptr()),
                &mut hk,
            );
            if status.is_ok() {
                opened = true;
                break;
            }
        }
        if !opened {
            return Err("Не удалось создать/открыть ключ реестра Uninstall".into());
        }

        let uninstall_path = install_dir.join(uninstall_name);
        // Раунд 66 (10.6): UninstallString должен содержать /UNINSTALL,
        // иначе стаб запустит обычную установку вместо деинсталляции.
        let uninstall_cmd = format!("\"{}\" /UNINSTALL", uninstall_path.to_string_lossy());
        let uninstall_s = uninstall_path.to_string_lossy().to_string();

        macro_rules! set_sz {
            ($name:expr, $val:expr) => {{
                let v = wide($val);
                let _ = RegSetValueExW(
                    hk,
                    PCWSTR::from_raw(wide($name).as_ptr()),
                    0,
                    REG_SZ,
                    Some(std::slice::from_raw_parts(
                        v.as_ptr() as *const u8,
                        v.len() * 2,
                    )),
                );
            }};
        }

        set_sz!("DisplayName", title);
        set_sz!("UninstallString", &uninstall_cmd);
        set_sz!("DisplayIcon", &uninstall_s);
        set_sz!("Publisher", "AuraArc");

        let _ = RegCloseKey(hk);
        Ok(())
    }
}

/// Раунд 66 (10.6): удалить ключ Uninstall из реестра Windows.
#[cfg(windows)]
pub fn remove_uninstall_registry() -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegDeleteKeyExW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
        KEY_WOW64_64KEY,
    };

    const UNINSTALL_SUBKEY: &str =
        "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\AuraArc";

    unsafe {
        for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
            let flags = if root == HKEY_LOCAL_MACHINE {
                KEY_WOW64_64KEY.0
            } else {
                0
            };
            let status = RegDeleteKeyExW(
                root,
                PCWSTR::from_raw(wide(UNINSTALL_SUBKEY).as_ptr()),
                flags,
                0,
            );
            if status.is_ok() {
                return Ok(());
            }
        }
        Err("Не удалось удалить ключ реестра Uninstall".into())
    }
}

#[cfg(not(windows))]
pub fn write_uninstall_registry(
    _install_dir: &std::path::Path,
    _uninstall_name: &str,
    _title: &str,
) -> Result<(), String> {
    Ok(())
}

#[cfg(not(windows))]
pub fn remove_uninstall_registry() -> Result<(), String> {
    Ok(())
}

/// Раунд 67 (10.7): применить записи реестра (Windows).
/// Возвращает список ошибок (пустой — всё успешно).
#[cfg(windows)]
pub fn apply_registry_entries(entries: &[auraarc_core::sfx::RegistrySpec]) -> Vec<String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        HKEY_LOCAL_MACHINE, HKEY_CLASSES_ROOT, HKEY_USERS, REG_SZ, REG_DWORD,
        REG_EXPAND_SZ, REG_MULTI_SZ,
    };
    let mut errors = Vec::new();
    for entry in entries {
        let root = match entry.hive.as_str() {
            "HKLM" => HKEY_LOCAL_MACHINE,
            "HKCU" => HKEY_CURRENT_USER,
            "HKCR" => HKEY_CLASSES_ROOT,
            "HKU" => HKEY_USERS,
            _ => {
                errors.push(format!("Неизвестная ветка реестра: {}", entry.hive));
                continue;
            }
        };
        unsafe {
            let mut hk = HKEY::default();
            let status = RegCreateKeyW(
                root,
                PCWSTR::from_raw(wide(&entry.key).as_ptr()),
                &mut hk,
            );
            if status.is_err() {
                errors.push(format!("Не удалось открыть ключ {}: {:?}", entry.key, status));
                continue;
            }

            let name_pcw = if entry.name.is_empty() {
                PCWSTR::null()
            } else {
                PCWSTR::from_raw(wide(&entry.name).as_ptr())
            };

            let result = match entry.value_type.as_str() {
                "REG_SZ" => {
                    let v = wide(&entry.value);
                    RegSetValueExW(
                        hk,
                        name_pcw,
                        0,
                        REG_SZ,
                        Some(std::slice::from_raw_parts(
                            v.as_ptr() as *const u8,
                            v.len() * 2,
                        )),
                    )
                }
                "REG_EXPAND_SZ" => {
                    let v = wide(&entry.value);
                    RegSetValueExW(
                        hk,
                        name_pcw,
                        0,
                        REG_EXPAND_SZ,
                        Some(std::slice::from_raw_parts(
                            v.as_ptr() as *const u8,
                            v.len() * 2,
                        )),
                    )
                }
                "REG_DWORD" => {
                    let val: u32 = entry.value.parse().unwrap_or(0);
                    RegSetValueExW(
                        hk,
                        name_pcw,
                        0,
                        REG_DWORD,
                        Some(std::slice::from_raw_parts(
                            &val as *const u32 as *const u8,
                            std::mem::size_of::<u32>(),
                        )),
                    )
                }
                "REG_MULTI_SZ" => {
                    // Разделитель — \0, завершающий \0\0
                    let mut bytes: Vec<u16> = Vec::new();
                    for part in entry.value.split(';') {
                        bytes.extend(wide(part));
                        bytes.push(0);
                    }
                    bytes.push(0);
                    RegSetValueExW(
                        hk,
                        name_pcw,
                        0,
                        REG_MULTI_SZ,
                        Some(std::slice::from_raw_parts(
                            bytes.as_ptr() as *const u8,
                            bytes.len() * 2,
                        )),
                    )
                }
                _ => {
                    errors.push(format!("Неизвестный тип реестра: {}", entry.value_type));
                    let _ = RegCloseKey(hk);
                    continue;
                }
            };
            if result.is_err() {
                errors.push(format!(
                    "Не удалось записать значение {} в {}: {:?}",
                    entry.name, entry.key, result
                ));
            }
            let _ = RegCloseKey(hk);
        }
    }
    errors
}

/// Раунд 67 (10.7): применить записи реестра (не-Windows — заглушка).
#[cfg(not(windows))]
pub fn apply_registry_entries(_entries: &[auraarc_core::sfx::RegistrySpec]) -> Vec<String> {
    Vec::new()
}

/// Раунд 67 (10.7): добавить каталог в PATH пользователя (Windows).
/// Использует RegWriteEnvironment + WM_SETTINGCHANGE.
#[cfg(windows)]
pub fn add_to_path(dir: &str) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };

    const ENV_KEY: &str = "Environment";
    const PATH_NAME: &str = "Path";

    unsafe {
        let mut hk = HKEY::default();
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR::from_raw(wide(ENV_KEY).as_ptr()),
            0,
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            &mut hk,
        );
        if status.is_err() {
            return Err(format!("Не удалось открыть ключ Environment: {:?}", status));
        }

        // Читаем текущий PATH
        let mut buf = vec![0u16; 32768];
        let mut size = (buf.len() * 2) as u32;
        let mut typ = REG_SZ;
        let q = RegQueryValueExW(
            hk,
            PCWSTR::from_raw(wide(PATH_NAME).as_ptr()),
            Some(std::ptr::null()),
            Some(&mut typ),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut size),
        );
        let current = if q.is_ok() {
            let len = (size as usize / 2).saturating_sub(1);
            String::from_utf16_lossy(&buf[..len])
        } else {
            String::new()
        };

        // Проверяем, не добавлен ли уже
        if current.split(';').any(|p| p.trim() == dir) {
            let _ = RegCloseKey(hk);
            return Ok(());
        }

        // Добавляем
        let new_path = if current.is_empty() {
            dir.to_string()
        } else {
            format!("{current};{dir}")
        };
        let new_w = wide(&new_path);
        let result = RegSetValueExW(
            hk,
            PCWSTR::from_raw(wide(PATH_NAME).as_ptr()),
            0,
            REG_EXPAND_SZ,
            Some(std::slice::from_raw_parts(
                new_w.as_ptr() as *const u8,
                new_w.len() * 2,
            )),
        );
        let _ = RegCloseKey(hk);

        if result.is_err() {
            return Err(format!("Не удалось записать PATH: {:?}", result));
        }

        // Уведомляем систему об изменении переменных среды
        let env_w = wide("Environment");
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(env_w.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            5000,
            Some(std::ptr::null_mut()),
        );

        Ok(())
    }
}

#[cfg(not(windows))]
pub fn add_to_path(_dir: &str) -> Result<(), String> {
    Ok(())
}

/// Раунд 67 (10.7): изменить INI-файл (Windows — WritePrivateProfileString).
#[cfg(windows)]
pub fn write_ini_value(
    file: &str,
    section: &str,
    key: &str,
    value: &str,
) -> Result<(), String> {
    // Чистая Rust-реализация (windows crate в этой версии не экспортирует
    // WritePrivateProfileStringW). Читаем INI, обновляем/добавляем ключ.
    use std::collections::BTreeMap;
    use std::fs;

    let content = fs::read_to_string(file).unwrap_or_default();
    let mut sections: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut current = String::new();

    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            current = line[1..line.len() - 1].to_string();
            sections.entry(current.clone()).or_default();
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            sections
                .entry(current.clone())
                .or_default()
                .insert(k.trim().to_string(), v.trim().to_string());
        }
    }

    // Убеждаемся, что секция существует
    sections.entry(section.to_string()).or_default();
    // Обновляем/добавляем значение
    sections
        .get_mut(section)
        .unwrap()
        .insert(key.to_string(), value.to_string());

    // Записываем обратно
    let mut out = String::new();
    for (sec, kv) in &sections {
        out.push_str(&format!("[{sec}]\r\n"));
        for (k, v) in kv {
            out.push_str(&format!("{k}={v}\r\n"));
        }
        out.push_str("\r\n");
    }
    fs::write(file, out).map_err(|e| format!("Не удалось записать INI {file}: {e}"))
}

#[cfg(not(windows))]
pub fn write_ini_value(_file: &str, _section: &str, _key: &str, _value: &str) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{ask_dir_reply, expand_env, split_cmdline};

    #[test]
    fn expand_env_replaces_known_and_keeps_unknown() {
        std::env::set_var("AURAARC_SFX_TEST_VAR", "value");
        assert_eq!(expand_env("x %AURAARC_SFX_TEST_VAR% y"), "x value y");
        assert_eq!(
            expand_env("%AURAARC_SFX_NO_SUCH_VAR_42%"),
            "%AURAARC_SFX_NO_SUCH_VAR_42%"
        );
        assert_eq!(expand_env("без переменных"), "без переменных");
        assert_eq!(expand_env("100%"), "100%");
        assert_eq!(expand_env("%%"), "%%");
        std::env::remove_var("AURAARC_SFX_TEST_VAR");
    }

    /// Регрессия жалобы «нажал отмена — он распаковался»: ответ `Some(None)`
    /// (кнопка «Отмена» / Esc / крестик карточки каталога) обязан быть
    /// отказом, а не подстановкой исходного пути.
    #[test]
    fn ask_dir_reply_cancel_is_refusal_not_initial_path() {
        assert_eq!(ask_dir_reply(Some(None), "C:\\init"), None);
        assert_eq!(ask_dir_reply(None, "C:\\init"), None);
        // подтверждение с путём — путь как есть
        assert_eq!(
            ask_dir_reply(Some(Some("C:\\chosen".into())), "C:\\init"),
            Some("C:\\chosen".to_string())
        );
        // подтверждение с пустым полем — прежнее поведение: исходный путь
        assert_eq!(
            ask_dir_reply(Some(Some(String::new())), "C:\\init"),
            Some("C:\\init".to_string())
        );
        assert_eq!(
            ask_dir_reply(Some(Some("   ".into())), "C:\\init"),
            Some("C:\\init".to_string())
        );
    }

    #[test]
    fn split_cmdline_splits_program_and_args() {
        assert_eq!(split_cmdline("app.exe -x"), ("app.exe".into(), "-x".into()));
        assert_eq!(
            split_cmdline("\"C:\\my app.exe\" -x"),
            ("C:\\my app.exe".into(), "-x".into())
        );
        assert_eq!(split_cmdline("app.exe"), ("app.exe".into(), String::new()));
    }

    #[cfg(unix)]
    #[test]
    fn split_args_respects_quotes() {
        use super::split_args;
        assert_eq!(split_args("-a \"b c\" 'd e'"), vec!["-a", "b c", "d e"]);
        assert!(split_args("").is_empty());
    }
}
