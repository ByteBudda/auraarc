//! Диалог выбора формата и уровня сжатия для команды «Сжать в архив»
//! из контекстного меню Проводника: тёмное окно в стиле AuraArc,
//! формат-чипы + уровень 0..9, кнопки «Сжать» / «Отмена».
//! Работа с окном — только в момент выбора; само сжатие выполняет
//! обычный путь cli::run_compress с окном прогресса.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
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
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetMessageW, KillTimer, LoadCursorW,
    PostQuitMessage, RegisterClassW, SetTimer, ShowWindow,
    HCURSOR, HICON, HMENU, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_ERASEBKGND,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_TIMER, WNDCLASSW, WS_CAPTION,
    WS_SYSMENU,
};

use auraarc_core::archives::Format;
use auraarc_ui::fmt::{max_level_for, FORMAT_LIST};

use crate::cliwin::{col, pw, rr, text, c_bg, c_border, c_cyan, c_dim, c_faint, c_field, c_hover, c_panel, c_text};

const ID_OK: i32 = 201;
const ID_CANCEL: i32 = 202;
const ID_CHIP_BASE: i32 = 210; // форматы: base + индекс
const ID_SLIDER: i32 = 260; // ползунок уровня

static SEL_FMT: Mutex<usize> = Mutex::new(1); // 7z по умолчанию
static SEL_LVL: Mutex<u32> = Mutex::new(5);
static DRAG: AtomicBool = AtomicBool::new(false);
static HOVER: AtomicI32 = AtomicI32::new(0);
static RESULT: Mutex<Option<(Format, u32)>> = Mutex::new(None);
static DONE: AtomicBool = AtomicBool::new(false);
static LAST_WH: Mutex<(i32, i32)> = Mutex::new((0, 0));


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
            let bmp = windows::Win32::Graphics::Gdi::CreateCompatibleBitmap(hdc, rc.right, rc.bottom);
            let old_bmp: HGDIOBJ = SelectObject(mem, HGDIOBJ(bmp.0));
            paint(&rc, mem, k);
            let _ = windows::Win32::Graphics::Gdi::BitBlt(
                hdc,
                0,
                0,
                rc.right,
                rc.bottom,
                mem,
                0,
                0,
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
                if DONE.load(Ordering::SeqCst) {
                    // выбор сделан: окно уничтожаем (раньше оно оставалось
                    // на экране до конца сжатия — PostQuitMessage не
                    // разрушает HWND)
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
            if unsafe { hit(x, y) } == ID_SLIDER {
                DRAG.store(true, Ordering::SeqCst);
                unsafe { slider_set_level(x) };
                let _ = unsafe { SetCapture(hwnd) };
                let _ = unsafe { InvalidateRect(hwnd, None, false) };
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lp.0 & 0xFFFF) as u16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as u32 as i32;
            if DRAG.load(Ordering::SeqCst) {
                unsafe { slider_set_level(x) };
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
            if DRAG.load(Ordering::SeqCst) {
                DRAG.store(false, Ordering::SeqCst);
                let _ = unsafe { ReleaseCapture() };
                LRESULT(0);
            }
            let x = (lp.0 & 0xFFFF) as u16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as u32 as i32;
            match unsafe { hit(x, y) } {
                h if h >= ID_CHIP_BASE && h < ID_CHIP_BASE + 8 => {
                    *SEL_FMT.lock().unwrap() = (h - ID_CHIP_BASE) as usize;
                    // смена формата: зажимаем уровень под шкалу нового формата
                    // (.aura — 0..=22, остальные — 0..=9)
                    let sel = *SEL_FMT.lock().unwrap();
                    let max = max_level_for(FORMAT_LIST[sel].2);
                    {
                        let mut g = SEL_LVL.lock().unwrap();
                        if *g > max {
                            *g = max;
                        }
                    }

                    let _ = unsafe { InvalidateRect(hwnd, None, false) };
                }
                ID_OK => {
                    let sel = *SEL_FMT.lock().unwrap();
                    let fmt = FORMAT_LIST[sel].2;
                    let max = max_level_for(fmt);
                    let lvl = {
                        let mut g = SEL_LVL.lock().unwrap();
                        if *g > max {
                            *g = max;
                        }
                        *g
                    };
                    *RESULT.lock().unwrap() = Some((fmt, lvl));
                    DONE.store(true, Ordering::SeqCst);
                }
                ID_CANCEL => {
                    DONE.store(true, Ordering::SeqCst);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // крестик = отмена: завершаем цикл, окно не разрушаем
            DONE.store(true, Ordering::SeqCst);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// Уровень по x-координате внутри ползунка (клиентские, в пикселях).
unsafe fn slider_set_level(x: i32) {
    let (wh, _hh) = *LAST_WH.lock().unwrap();
    let max = max_level_for(FORMAT_LIST[*SEL_FMT.lock().unwrap()].2);
    if wh <= 48 || max == 0 {
        return;
    }
    let t = ((x - 24) as f32 / (wh - 48) as f32).clamp(0.0, 1.0);
    *SEL_LVL.lock().unwrap() = (t * max as f32).round() as u32;
}

/// Прямоугольник трека ползунка (клиентские, при k=1).
fn slider_rect(wh: i32) -> RECT {
    RECT {
        left: 24,
        top: 218,
        right: wh - 24,
        bottom: 246,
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
        let col = i % 4;
        let row = i / 4;
        v.push((
            ID_CHIP_BASE + i,
            bs(24.0 + col as f32 * 108.0, 96.0 + row as f32 * 44.0, 100.0, 34.0),
        ));
    }
    // ползунок уровня по шкале выбранного формата (0..=9 или 0..=22 у .aura)
    let (wh, _hh) = *LAST_WH.lock().unwrap();
    let track_w = (wh as f32 - 48.0).max(0.0);
    v.push((ID_SLIDER, bs(24.0, 218.0, track_w, 28.0)));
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

fn paint(rc: &RECT, hdc: windows::Win32::Graphics::Gdi::HDC, k: f32) {
    unsafe {
        let w = rc.right as f32;
        let _h = rc.bottom as f32;
        *LAST_WH.lock().unwrap() = (rc.right, rc.bottom);

        let bg = CreateSolidBrush(col(c_bg()));
        FillRect(hdc, rc, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));

        // заголовок + подзаголовок
        let _ = text(hdc, "Сжать в архив", 24.0 * k, 14.0 * k, w - 48.0 * k, 34.0 * k, c_text(), 17.0, true, DT_LEFT);
        let _ = text(hdc, "Выберите формат и уровень сжатия", 24.0 * k, 46.0 * k, w - 48.0 * k, 20.0 * k, c_faint(), 11.0, false, DT_LEFT);

        // подписи секций
        let _ = text(hdc, "Формат", 24.0 * k, 72.0 * k, 200.0 * k, 18.0 * k, c_dim(), 11.0, false, DT_LEFT);
        let _ = text(hdc, "Сжатие", 24.0 * k, 194.0 * k, 200.0 * k, 18.0 * k, c_dim(), 11.0, false, DT_LEFT);

        let sel_fmt = *SEL_FMT.lock().unwrap();
        let sel_lvl = *SEL_LVL.lock().unwrap();
        let hover = hover_id();

        for (id, r) in rects(rc.right, k) {
            let hov = hover == id;
            match id {
                i if i >= ID_CHIP_BASE && i < ID_CHIP_BASE + 8 => {
                    let idx = (i - ID_CHIP_BASE) as usize;
                    let sel = idx == sel_fmt;
                    let (label, fill) = if sel {
                        (FORMAT_LIST[idx].0, c_cyan())
                    } else if hov {
                        (FORMAT_LIST[idx].0, c_hover())
                    } else {
                        (FORMAT_LIST[idx].0, c_field())
                    };
                    rr(hdc, &r, 8, fill, Some(c_border()));
                    // раунд 54: на светлом циан тёмный — текст светлый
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
                    let (wh, _) = *LAST_WH.lock().unwrap();
                    let tr = slider_rect(wh);
                    let track_w = (tr.right - tr.left).max(1);
                    let t = if max > 0 { sel_lvl as f32 / max as f32 } else { 0.0 };
                    let kx = tr.left + (t * track_w as f32) as i32;
                    // трек: заполненная часть + остаток
                    let mut filled = tr;
                    filled.top = 229;
                    filled.bottom = 235;
                    filled.right = kx.max(filled.left + 1);
                    rr(hdc, &filled, 3, c_cyan(), None);
                    let mut rest = tr;
                    rest.top = 229;
                    rest.bottom = 235;
                    rest.left = kx;
                    rr(hdc, &rest, 3, c_border(), None);
                    // ручка
                    let mut knob = tr;
                    knob.left = (kx - 11).max(tr.left);
                    knob.right = (kx + 11).min(tr.right);
                    knob.top = 218;
                    knob.bottom = 246;
                    let kfill = if hov || DRAG.load(Ordering::SeqCst) { c_cyan() } else { c_field() };
                    rr(hdc, &knob, 11, kfill, Some(c_border()));
                    // минимальный/максимальный уровень на концах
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
            268.0 * k,
            w - 48.0 * k,
            20.0 * k,
            if sel_lvl >= max { c_cyan() } else { c_dim() },
            11.5,
            sel_lvl >= max,
            DT_LEFT | DT_END_ELLIPSIS,
        );
    }
}

/// Открыть диалог выбора формата. Блокирует до выбора; возвращает
/// (формат, уровень) или None (отмена). Дефолты — из настроек.
pub fn choose(default_fmt: Format, default_lvl: u32) -> Option<(Format, u32)> {
    // раунд 54: диалог тоже следует светлой/тёмной теме настроек
    crate::cliwin::set_ui_light(!crate::settings::Settings::load().dark_theme);
    *SEL_FMT.lock().unwrap() = FORMAT_LIST
        .iter()
        .position(|(_, _, f)| *f == default_fmt)
        .unwrap_or(1);
    // шкала выбранного формата: .aura — 0..=22, остальные — 0..=9
    *SEL_LVL.lock().unwrap() = default_lvl.min(max_level_for(default_fmt));
    *RESULT.lock().unwrap() = None;
    DONE.store(false, Ordering::SeqCst);
    *LAST_WH.lock().unwrap() = (0, 0);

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
    let ok = unsafe { RegisterClassW(&wc) != 0 };
    if !ok {
        // класс уже зарегистрирован (повторный вызов) — это нормально
        // (регистрация в том же процессе возвращает ошибку, окно создаётся)
    }

    let k = unsafe { GetDpiForSystem() } as f32 / 96.0;
    let style: WINDOW_STYLE = WS_CAPTION | WS_SYSMENU;
    let ex = WINDOW_EX_STYLE(0);
    let mut wr = RECT {
        left: 0,
        top: 0,
        right: (460.0 * k) as i32,
        // высота с запасом на 3 ряда чипов уровня (0..=22 у .aura);
        // при шкале 0..=9 лишнее место остаётся пустым
        bottom: (420.0 * k) as i32,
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
        let dark: u32 = 1;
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
    *RESULT.lock().unwrap()
}
