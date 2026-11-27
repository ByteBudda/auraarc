//! Диалог выбора формата и уровня сжатия для команды «Сжать в архив»
//! из контекстного меню Проводника: окно в стиле AuraArc (тёмное/светлое),
//! формат-чипы, уровень (ползунок), тома .aura до 8 ГиБ (ползунок) и пароль,
//! кнопки «Сжать» / «Отмена».
//! Работа с окном — только в момент выбора; само сжатие выполняет
//! обычный путь cli::run_compress с окном прогресса.

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Mutex;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect,
    SelectObject, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE, DT_VCENTER, HGDIOBJ,
    PAINTSTRUCT,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowTextLengthW, GetWindowTextW,
    GetMessageW, KillTimer, LoadCursorW, PostQuitMessage, RegisterClassW,
    SendMessageW, SetTimer, ShowWindow,
    HCURSOR, HICON, HMENU, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLOREDIT, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT,
    WM_SETFONT, WM_TIMER, WNDCLASSW, WS_CAPTION, WS_CHILD, WS_SYSMENU,
    WS_TABSTOP, WS_VISIBLE, WS_EX_CLIENTEDGE,
};

use auraarc_core::archives::Format;
use auraarc_ui::fmt::{max_level_for, supports_password, FORMAT_LIST};

use crate::cliwin::{
    col, pw, rr, text, c_bg, c_border, c_cyan, c_dim, c_faint, c_field, c_hover, c_panel, c_text,
    c_track,
};

const ID_OK: i32 = 201;
const ID_CANCEL: i32 = 202;
const ID_CHIP_BASE: i32 = 210; // форматы: base + индекс
const ID_SLIDER: i32 = 260; // ползунок уровня
const ID_VOL_SLIDER: i32 = 261; // ползунок размера тома (только .aura)
const ID_PW_EDIT: i32 = 262; // поле пароля (EDIT, ES_PASSWORD)

/// Максимальный размер тома: 8 ГиБ (в МиБ).
const VOL_MAX_MIB: u64 = 8 * 1024;
/// Шаг ползунка томов: 32 МиБ.
const VOL_STEP_MIB: u64 = 32;

static SEL_FMT: Mutex<usize> = Mutex::new(1); // 7z по умолчанию
static SEL_LVL: Mutex<u32> = Mutex::new(5);
/// Размер тома в МиБ (0 — однотомный).
static SEL_VOL: Mutex<u64> = Mutex::new(0);
/// Какой ползунок тащат (0 — никакой; ID_SLIDER / ID_VOL_SLIDER).
static DRAG: AtomicI32 = AtomicI32::new(0);
static HOVER: AtomicI32 = AtomicI32::new(0);
/// (формат, уровень, том МиБ, пароль) — пароль None, если поле пусто.
static RESULT: Mutex<Option<(Format, u32, u64, Option<String>)>> = Mutex::new(None);
static DONE: AtomicI32 = AtomicI32::new(0);
static LAST_WH: Mutex<(i32, i32)> = Mutex::new((0, 0));
/// HWND поля пароля (создаётся один раз на окно).
static PW_EDIT: Mutex<Option<isize>> = Mutex::new(None);

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);
            let k = GetDpiForSystem() as f32 / 96.0;
            let mem = windows::Win32::Graphics::Gdi::CreateCompatibleDC(hdc);
            let bmp =
                windows::Win32::Graphics::Gdi::CreateCompatibleBitmap(hdc, rc.right, rc.bottom);
            let old_bmp: HGDIOBJ = SelectObject(mem, HGDIOBJ(bmp.0));
            paint(&rc, mem, k);
            let _ = windows::Win32::Graphics::Gdi::BitBlt(
                hdc, 0, 0, rc.right, rc.bottom, mem, 0, 0,
                windows::Win32::Graphics::Gdi::SRCCOPY,
            );
            SelectObject(mem, old_bmp);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = windows::Win32::Graphics::Gdi::DeleteDC(mem);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        },
        WM_TIMER => {
            if wp.0 == 7 {
                let _ = InvalidateRect(hwnd, None, false);
                if DONE.load(Ordering::SeqCst) != 0 {
                    // выбор сделан: окно уничтожаем
                    let _ = KillTimer(hwnd, 7);
                    let _ = DestroyWindow(hwnd);
                    PostQuitMessage(0);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lp.0 & 0xFFFF) as u16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as u32 as i32;
            let h = unsafe { hit(x, y) };
            if h == ID_SLIDER || h == ID_VOL_SLIDER {
                DRAG.store(h, Ordering::SeqCst);
                unsafe { apply_slider(h, x) };
                let _ = unsafe { SetCapture(hwnd) };
                let _ = unsafe { InvalidateRect(hwnd, None, false) };
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lp.0 & 0xFFFF) as u16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as u32 as i32;
            let d = DRAG.load(Ordering::SeqCst);
            if d == ID_SLIDER || d == ID_VOL_SLIDER {
                unsafe { apply_slider(d, x) };
                let _ = unsafe { InvalidateRect(hwnd, None, false) };
                LRESULT(0)
            } else {
                let old = hover_id();
                let h = unsafe { hit(x, y) };
                if old != h {
                    hover_id_set(h);
                    let _ = unsafe { InvalidateRect(hwnd, None, false) };
                }
                LRESULT(0)
            }
        }
        WM_LBUTTONUP => {
            if DRAG.load(Ordering::SeqCst) != 0 {
                DRAG.store(0, Ordering::SeqCst);
                let _ = unsafe { ReleaseCapture() };
            }
            let x = (lp.0 & 0xFFFF) as u16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as u32 as i32;
            match unsafe { hit(x, y) } {
                h if h >= ID_CHIP_BASE && h < ID_CHIP_BASE + 8 => {
                    *SEL_FMT.lock().unwrap() = (h - ID_CHIP_BASE) as usize;
                    // смена формата: зажимаем уровень под шкалу нового формата
                    let sel = *SEL_FMT.lock().unwrap();
                    let fmt = FORMAT_LIST[sel].2;
                    let max = max_level_for(fmt);
                    {
                        let mut g = SEL_LVL.lock().unwrap();
                        if *g > max {
                            *g = max;
                        }
                    }
                    // тома — только .aura; пароль — только поддерживающим
                    if let Some(we) = PW_EDIT.lock().unwrap().as_ref() {
                        let _ = EnableWindow(HWND(*we as *mut _), supports_password(fmt));
                    }
                    let _ = unsafe { InvalidateRect(hwnd, None, false) };
                }
                ID_OK => {
                    *RESULT.lock().unwrap() = Some(unsafe { collect_result() });
                    DONE.store(1, Ordering::SeqCst);
                }
                ID_CANCEL => {
                    DONE.store(1, Ordering::SeqCst);
                }
                _ => {}
            }
            LRESULT(0)
        }
        // Enter в поле пароля = «Сжать»
        WM_COMMAND => {
            let id = (wp.0 & 0xFFFF) as i32;
            let code = (wp.0 >> 16) as i32; // EN_RETURN = 0x0800
            if id == ID_PW_EDIT && code == 0x0800 {
                *RESULT.lock().unwrap() = Some(unsafe { collect_result() });
                DONE.store(1, Ordering::SeqCst);
            }
            LRESULT(0)
        }
        // тематизация поля пароля
        WM_CTLCOLOREDIT => unsafe {
            use windows::Win32::Graphics::Gdi::SetBkColor;
            use windows::Win32::Graphics::Gdi::SetTextColor;
            let hdc = windows::Win32::Graphics::Gdi::HDC(wp.0 as *mut core::ffi::c_void);
            SetTextColor(hdc, col(c_text()));
            SetBkColor(hdc, col(c_field()));
            let brush = CreateSolidBrush(col(c_field()));
            // кисть отдаём системе: она удалит её после отрисовки
            LRESULT(brush.0 as isize)
        },
        WM_CLOSE => {
            // крестик = отмена: завершаем цикл, окно не разрушаем
            DONE.store(1, Ordering::SeqCst);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// Значение по x-координате для ползунка `id` (клиентские пиксели).
unsafe fn apply_slider(id: i32, x: i32) {
    let (wh, _hh) = *LAST_WH.lock().unwrap();
    if wh <= 48 {
        return;
    }
    let t = ((x - 24) as f32 / (wh - 48) as f32).clamp(0.0, 1.0);
    match id {
        ID_SLIDER => {
            let max = max_level_for(FORMAT_LIST[*SEL_FMT.lock().unwrap()].2);
            if max == 0 {
                return;
            }
            *SEL_LVL.lock().unwrap() = (t * max as f32).round() as u32;
        }
        ID_VOL_SLIDER => {
            let raw = t * VOL_MAX_MIB as f32;
            let v = if raw < 16.0 {
                0
            } else {
                ((raw / VOL_STEP_MIB as f32).round() as u64).max(1) * VOL_STEP_MIB
            };
            *SEL_VOL.lock().unwrap() = v.min(VOL_MAX_MIB);
        }
        _ => {}
    }
}

/// Собрать (формат, уровень, том МиБ, пароль) при «Сжать».
unsafe fn collect_result() -> (Format, u32, u64, Option<String>) {
    let sel = *SEL_FMT.lock().unwrap();
    let fmt = FORMAT_LIST[sel].2;
    let max = max_level_for(fmt);
    let lvl = (*SEL_LVL.lock().unwrap()).min(max);
    // тома имеют смысл только для .aura
    let vol = if fmt == Format::Aura {
        *SEL_VOL.lock().unwrap()
    } else {
        0
    };
    // пароль — только поддерживающим форматам, пустое поле = без пароля
    let password = if supports_password(fmt) {
        let we = *PW_EDIT.lock().unwrap();
        if let Some(we) = we {
            let h = HWND(we as *mut _);
            let len = unsafe { GetWindowTextLengthW(h) };
            if len > 0 {
                let mut buf = vec![0u16; len as usize + 1];
                unsafe { GetWindowTextW(h, &mut buf) };
                let s = String::from_utf16_lossy(&buf[..len as usize]);
                if !s.is_empty() {
                    Some(s)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    (fmt, lvl, vol, password)
}

/// Прямоугольник трека ползунка (клиентские, при k=1). y — верх трека.
fn track_rect(wh: i32, y: i32) -> RECT {
    RECT {
        left: 24,
        top: y,
        right: wh - 24,
        bottom: y + 28,
    }
}

fn hover_id() -> i32 {
    HOVER.load(Ordering::SeqCst)
}
fn hover_id_set(v: i32) {
    HOVER.store(v, Ordering::SeqCst);
}

/// Прямоугольники интерактивных элементов (клиентские, при k=1).
fn rects(_w: i32, k: f32) -> Vec<(i32, RECT)> {
    let bs = |x: f32, y: f32, bw: f32, bh: f32| RECT {
        left: (x * k) as i32,
        top: (y * k) as i32,
        right: ((x + bw) * k) as i32,
        bottom: ((y + bh) * k) as i32,
    };
    let mut v = Vec::new();
    // 8 формат-чипов: 4 в ряд, 100×34, шаг 108, x от 24
    for i in 0..8 {
        let c = i % 4;
        let row = i / 4;
        v.push((
            ID_CHIP_BASE + i,
            bs(24.0 + c as f32 * 108.0, 96.0 + row as f32 * 44.0, 100.0, 34.0),
        ));
    }
    let (wh, _hh) = *LAST_WH.lock().unwrap();
    let track_w = (wh as f32 - 48.0).max(0.0);
    v.push((ID_SLIDER, bs(24.0, 214.0, track_w, 28.0)));
    v.push((ID_VOL_SLIDER, bs(24.0, 318.0, track_w, 28.0)));
    // кнопки внизу
    let (wh, hh) = *LAST_WH.lock().unwrap();
    let y = hh as f32 - 46.0;
    v.push((ID_CANCEL, bs(24.0, y, 120.0, 38.0)));
    v.push((ID_OK, bs(wh as f32 - 24.0 - 140.0, y, 140.0, 38.0)));
    v
}

unsafe fn hit(x: i32, y: i32) -> i32 {
    let (w, h) = *LAST_WH.lock().unwrap();
    if w == 0 || h == 0 {
        return 0;
    }
    let k = GetDpiForSystem() as f32 / 96.0;
    for (id, r) in rects(w, k) {
        if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
            return id;
        }
    }
    0
}

/// Нарисовать трек ползунка: y — верх области 214/318.
unsafe fn draw_slider(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    y: i32,
    t: f32,
    hov: bool,
    dragging: bool,
    disabled: bool,
    _k: f32,
) {
    let (wh, _) = *LAST_WH.lock().unwrap();
    let tr = track_rect(wh, y);
    let track_w = (tr.right - tr.left).max(1);
    let kx = tr.left + (t.clamp(0.0, 1.0) * track_w as f32) as i32;
    let (fill, restc) = if disabled {
        (c_faint(), c_track())
    } else {
        (c_cyan(), c_border())
    };
    let mut filled = tr;
    filled.top = y + 11;
    filled.bottom = y + 17;
    filled.right = kx.max(filled.left + 1);
    rr(hdc, &filled, 3, fill, None);
    let mut rest = tr;
    rest.top = y + 11;
    rest.bottom = y + 17;
    rest.left = kx;
    rr(hdc, &rest, 3, restc, None);
    let mut knob = tr;
    knob.left = (kx - 11).max(tr.left);
    knob.right = (kx + 11).min(tr.right);
    knob.top = y;
    knob.bottom = y + 28;
    let kfill = if disabled {
        c_track()
    } else if hov || dragging {
        c_cyan()
    } else {
        c_field()
    };
    rr(hdc, &knob, 11, kfill, Some(c_border()));
}

fn paint(rc: &RECT, hdc: windows::Win32::Graphics::Gdi::HDC, k: f32) {
    unsafe {
        let w = rc.right as f32;
        *LAST_WH.lock().unwrap() = (rc.right, rc.bottom);

        let bg = CreateSolidBrush(col(c_bg()));
        FillRect(hdc, rc, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));

        // заголовок + подзаголовок
        let _ = text(hdc, "Сжать в архив", 24.0 * k, 14.0 * k, w - 48.0 * k, 34.0 * k, c_text(), 17.0, true, DT_LEFT);
        let _ = text(hdc, "Выберите формат и уровень сжатия", 24.0 * k, 46.0 * k, w - 48.0 * k, 20.0 * k, c_faint(), 11.0, false, DT_LEFT);

        // подписи секций
        let _ = text(hdc, "Формат", 24.0 * k, 72.0 * k, 200.0 * k, 18.0 * k, c_dim(), 11.0, false, DT_LEFT);
        let _ = text(hdc, "Сжатие", 24.0 * k, 190.0 * k, 200.0 * k, 18.0 * k, c_dim(), 11.0, false, DT_LEFT);
        let _ = text(hdc, "Тома (.aura)", 24.0 * k, 294.0 * k, 200.0 * k, 18.0 * k, c_dim(), 11.0, false, DT_LEFT);
        let _ = text(hdc, "Пароль", 24.0 * k, 380.0 * k, 200.0 * k, 18.0 * k, c_dim(), 11.0, false, DT_LEFT);

        let sel_fmt = *SEL_FMT.lock().unwrap();
        let sel_lvl = *SEL_LVL.lock().unwrap();
        let sel_vol = *SEL_VOL.lock().unwrap();
        let hover = hover_id();
        let dragging = DRAG.load(Ordering::SeqCst);

        for (id, r) in rects(rc.right, k) {
            let hov = hover == id;
            match id {
                i if i >= ID_CHIP_BASE && i < ID_CHIP_BASE + 8 => {
                    let idx = (i - ID_CHIP_BASE) as usize;
                    let sel = idx == sel_fmt;
                    let label = FORMAT_LIST[idx].0;
                    let fill = if sel {
                        c_cyan()
                    } else if hov {
                        c_hover()
                    } else {
                        c_field()
                    };
                    rr(hdc, &r, 8, fill, Some(c_border()));
                    // раунд 54: на светлом циане тёмный — текст светлый
                    let sel_text = if crate::cliwin::ui_is_light() { 0xFFFFFF } else { 0x062A44 };
                    let tcol = if sel { sel_text } else { c_text() };
                    let _ = text(
                        hdc,
                        label,
                        r.left as f32,
                        r.top as f32,
                        (r.right - r.left) as f32,
                        (r.bottom - r.top) as f32,
                        tcol,
                        12.0,
                        sel,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                }
                ID_SLIDER => {
                    let max = max_level_for(FORMAT_LIST[sel_fmt].2);
                    let t = if max > 0 { sel_lvl as f32 / max as f32 } else { 0.0 };
                    draw_slider(hdc, 214, t, hov, dragging == id, false, k);
                    let (wh, _) = *LAST_WH.lock().unwrap();
                    let tr = track_rect(wh, 214);
                    let _ = text(
                        hdc,
                        "0",
                        tr.left as f32,
                        (tr.bottom + 4) as f32,
                        40.0 * k,
                        16.0 * k,
                        c_faint(),
                        10.0,
                        false,
                        DT_LEFT | DT_SINGLELINE,
                    );
                    let _ = text(
                        hdc,
                        &format!("{max}"),
                        (tr.right - 40) as f32,
                        (tr.bottom + 4) as f32,
                        40.0 * k,
                        16.0 * k,
                        c_faint(),
                        10.0,
                        false,
                        windows::Win32::Graphics::Gdi::DT_RIGHT | DT_SINGLELINE,
                    );
                }
                ID_VOL_SLIDER => {
                    let aura = FORMAT_LIST[sel_fmt].2 == Format::Aura;
                    let t = if aura {
                        sel_vol as f32 / VOL_MAX_MIB as f32
                    } else {
                        0.0
                    };
                    draw_slider(hdc, 318, t, hov, dragging == id, !aura, k);
                    let (wh, _) = *LAST_WH.lock().unwrap();
                    let tr = track_rect(wh, 318);
                    // значение: «Нет — один файл» / «640 МиБ» / «2,5 ГиБ»
                    let vol_text = if !aura {
                        "только .aura".to_string()
                    } else if sel_vol == 0 {
                        "Нет — один файл".to_string()
                    } else if sel_vol < 1024 {
                        format!("{} МиБ", sel_vol)
                    } else {
                        format!("{:.2} ГиБ", sel_vol as f64 / 1024.0).replace('.', ",")
                    };
                    let _ = text(
                        hdc,
                        &vol_text,
                        tr.left as f32,
                        (tr.bottom + 4) as f32,
                        (tr.right - tr.left) as f32,
                        18.0 * k,
                        if !aura { c_faint() } else { c_cyan() },
                        11.0,
                        aura,
                        DT_LEFT | DT_END_ELLIPSIS,
                    );
                }
                ID_CANCEL => {
                    let fill = if hov { c_hover() } else { c_panel() };
                    rr(hdc, &r, 8, fill, Some(c_border()));
                    let _ = text(hdc, "Отмена", r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32, c_text(), 12.0, false, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                }
                ID_OK => {
                    let fill = if hov { c_hover() } else { c_cyan() };
                    rr(hdc, &r, 8, fill, None);
                    let sel_text = if crate::cliwin::ui_is_light() { 0xFFFFFF } else { 0x062A44 };
                    let tcol = if hov { c_text() } else { sel_text };
                    let _ = text(hdc, "Сжать", r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32, tcol, 12.5, true, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                }
                _ => {}
            }
        }

        // имя уровня под ползунком
        let max = max_level_for(FORMAT_LIST[sel_fmt].2);
        let _ = text(
            hdc,
            &format!("{} — {}", sel_lvl, auraarc_ui::fmt::level_name(sel_lvl)),
            24.0 * k,
            246.0 * k,
            w - 48.0 * k,
            20.0 * k,
            if sel_lvl >= max { c_cyan() } else { c_dim() },
            11.5,
            sel_lvl >= max,
            DT_LEFT | DT_END_ELLIPSIS,
        );
    }
}

/// Высота клиента при k=1: контент до 432 + кнопки.
const CLIENT_H: f32 = 496.0;

/// Открыть диалог выбора формата. Блокирует до выбора; возвращает
/// (формат, уровень, том МиБ, пароль) или None (отмена).
/// Дефолты — из настроек; том 0 — однотомный, пароль None — без шифрования.
pub fn choose(default_fmt: Format, default_lvl: u32) -> Option<(Format, u32, u64, Option<String>)> {
    // раунд 54: диалог следует светлой/тёмной теме настроек
    crate::cliwin::set_ui_light(!crate::settings::Settings::load().dark_theme);
    *SEL_FMT.lock().unwrap() = FORMAT_LIST
        .iter()
        .position(|(_, _, f)| *f == default_fmt)
        .unwrap_or(1);
    // шкала выбранного формата: .aura — 0..=22, остальные — 0..=9
    *SEL_LVL.lock().unwrap() = default_lvl.min(max_level_for(default_fmt));
    *SEL_VOL.lock().unwrap() = 0;
    *RESULT.lock().unwrap() = None;
    DONE.store(0, Ordering::SeqCst);
    *LAST_WH.lock().unwrap() = (0, 0);
    *PW_EDIT.lock().unwrap() = None;

    let module = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let class_name = pw("AuraArcFmtChooser");
    let cursor: HCURSOR =
        unsafe { LoadCursorW(None, windows::Win32::UI::WindowsAndMessaging::IDC_ARROW) }
            .unwrap_or_default();
    let wc = WNDCLASSW {
        style: windows::Win32::UI::WindowsAndMessaging::WNDCLASS_STYLES(0),
        lpfnWndProc: Some(proc),
        hInstance: module.into(),
        hIcon: HICON::default(),
        hCursor: cursor,
        hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(std::ptr::null_mut()),
        lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
        cbClsExtra: 0,
        cbWndExtra: 0,
        lpszMenuName: PCWSTR::null(),
    };
    let _ = unsafe { RegisterClassW(&wc) }; // повторная регистрация не мешает

    let k = unsafe { GetDpiForSystem() } as f32 / 96.0;
    let style: WINDOW_STYLE = WS_CAPTION | WS_SYSMENU;
    let ex = WINDOW_EX_STYLE(0);
    let mut wr = RECT {
        left: 0,
        top: 0,
        right: (460.0 * k) as i32,
        bottom: (CLIENT_H * k) as i32,
    };
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::AdjustWindowRectEx(&mut wr, style, false, ex);
    }
    let cw = wr.right - wr.left;
    let ch = wr.bottom - wr.top;
    let title_w = pw("AuraArc — Формат архива");
    let hwnd = unsafe {
        CreateWindowExW(
            ex,
            PCWSTR::from_raw(class_name.as_ptr()),
            PCWSTR::from_raw(title_w.as_ptr()),
            style,
            windows::Win32::UI::WindowsAndMessaging::CW_USEDEFAULT,
            windows::Win32::UI::WindowsAndMessaging::CW_USEDEFAULT,
            cw,
            ch,
            None,
            HMENU::default(),
            HINSTANCE(module.0),
            None,
        )
        .unwrap_or_default()
    };
    if hwnd.is_invalid() {
        return None;
    }
    unsafe {
        // поле пароля (EDIT): тема — по палитре; дизейбл для tar-семейства
        let pw_hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(WS_EX_CLIENTEDGE.0),
            PCWSTR::from_raw(pw("EDIT\0").as_ptr()),
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP
                | WINDOW_STYLE(windows::Win32::UI::WindowsAndMessaging::ES_PASSWORD as u32)
                | WINDOW_STYLE(windows::Win32::UI::WindowsAndMessaging::ES_AUTOHSCROLL as u32),
            (24.0 * k) as i32,
            (402.0 * k) as i32,
            ((460.0 - 48.0) * k) as i32,
            (30.0 * k) as i32,
            hwnd,
            HMENU(ID_PW_EDIT as *mut core::ffi::c_void),
            HINSTANCE(module.0),
            None,
        )
        .unwrap_or_default();
        // системный шрифт интерфейса
        let stock = windows::Win32::Graphics::Gdi::GetStockObject(
            windows::Win32::Graphics::Gdi::DEFAULT_GUI_FONT,
        );
        let _ = SendMessageW(pw_hwnd, WM_SETFONT, WPARAM(stock.0 as usize), LPARAM(0));
        *PW_EDIT.lock().unwrap() = Some(pw_hwnd.0 as isize);
        let _ = EnableWindow(pw_hwnd, supports_password(default_fmt));

        let dark: u32 = !crate::cliwin::ui_is_light() as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const u32 as *const core::ffi::c_void,
            4,
        );
        let pref: u32 = 2; // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const u32 as *const core::ffi::c_void,
            4,
        );
        SetTimer(hwnd, 7, 100, None);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd);
        loop {
            let mut msg = std::mem::zeroed();
            if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                break;
            }
            let _ = windows::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
            let _ = windows::Win32::UI::WindowsAndMessaging::DispatchMessageW(&msg);
        }
    }
    RESULT.lock().unwrap().take()
}
