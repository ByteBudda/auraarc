//! Drag and drop из окна обзора архива в Проводник: выделенные записи
//! извлекаются во временный каталог и передаются в системный drag
//! (CF_HDROP через DoDragDrop). Минимальный IDataObject (только CF_HDROP),
//! IEnumFORMATETC — стандартный SHCreateStdEnumFmtEtc.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use windows::core::{implement, HRESULT};
use windows::Win32::System::Com::{IDataObject_Impl, STGMEDIUM};
use windows::Win32::System::Ole::{DoDragDrop, IDropSource_Impl, OleInitialize};

/// Идёт ли сейчас OLE-драг (модальный цикл DoDragDrop). Сторожевой таск
/// и другие асинхронные обновления gpui обязаны молчать в это время:
/// их update из-под вложенной прокачки сообщений роняет приложение
/// (RefCell already borrowed / Root while it is already being updated).
pub static DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Отложенный запрос на drag (передаётся в скрытое окно-посредник).
struct DragReq {
    paths: Vec<String>,
    indices: Vec<u32>,
    archive: PathBuf,
    password: Option<String>,
    /// Раунд 58 (49): аудит K5 — ML-KEM-ключ для KEM-архивов.
    kem_sk: Option<auraarc_core::kem::MlKemSecretKey>,
}

static DRAG_QUEUE: Mutex<Option<DragReq>> = Mutex::new(None);

/// Запустить drag выделенных записей архива: извлечь во временный каталог
/// и отдать OLE.
///
/// DoDragDrop должен выполняться НА ВЕТКЕ ОКНА gpui (иначе виснет без
/// цикла сообщений), но НЕ внутри диспетчера событий gpui: модальный
/// цикл драга прокачивает сообщения, вложенные вызовы gpui-обработчиков
/// (paint/hover/async) падают с паникой заимствования. Поэтому здесь
/// мы только кладём запрос в очередь и публикуем сообщение скрытому
/// окну-посреднику — драг начнётся, когда текущая диспетчеризация
/// gpui завершится, и сам будет выполняться вне её контекста.
pub fn run_drag_out(
    paths: Vec<String>,
    indices: Vec<u32>,
    archive: PathBuf,
    password: Option<String>,
    kem_sk: Option<auraarc_core::kem::MlKemSecretKey>,
) -> bool {
    if let Err(e) = DRAG_QUEUE.lock().map(|mut q| {
        *q = Some(DragReq {
            paths,
            indices,
            archive,
            password,
            kem_sk,
        });
    }) {
        startup::log(&format!("drag: очередь занята: {e}"));
        return false;
    }
    match ensure_helper_window() {
        Ok(hwnd) => {
            const WM_APP_DRAG: u32 = 0x8000u32 + 77; // WM_APP + 77
            let ok = unsafe {
                windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    hwnd,
                    WM_APP_DRAG,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                )
                .is_ok()
            };
            if !ok {
                startup::log("drag: PostMessageW не удался — драг отменён");
                // синхронный фолбэк УБРАН: запуск DoDragDrop внутри
                // диспетчера событий gpui — это класс паник «RefCell/Root
                // already borrowed» (раунд 17.9). Драг просто отменяется.
                DRAG_QUEUE.lock().ok().and_then(|mut q| q.take());
            }
            ok
        }
        Err(e) => {
            startup::log(&format!("drag: окно-посредник не создано: {e}"));
            DRAG_QUEUE.lock().ok().and_then(|mut q| q.take());
            false
        }
    }
}

const DRAG_HELPER_CLASS: windows::core::PCWSTR = windows::core::w!("AuraArcDragHelper");

fn ensure_helper_window() -> Result<windows::Win32::Foundation::HWND, String> {
    use windows::Win32::UI::WindowsAndMessaging::*;
    static CREATE: Mutex<Option<usize>> = Mutex::new(None);
    let mut guard = CREATE.lock().map_err(|e| format!("лок: {e}"))?;
    if let Some(h) = *guard {
        return Ok(windows::Win32::Foundation::HWND(
            h as *mut core::ffi::c_void,
        ));
    }
    unsafe {
        use windows::core::PCWSTR;
        let module = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)
            .map_err(|e| format!("GetModuleHandleW: {e}"))?;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(drag_helper_wndproc),
            lpszClassName: DRAG_HELPER_CLASS,
            hInstance: module.into(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        // message-only окно: не видно, но получает PostMessage
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            DRAG_HELPER_CLASS,
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            HMENU::default(),
            module,
            None,
        )
        .map_err(|e| format!("CreateWindowExW: {e}"))?;
        *guard = Some(hwnd.0 as usize);
        Ok(hwnd)
    }
}

unsafe extern "system" fn drag_helper_wndproc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    const WM_APP_DRAG: u32 = 0x8000u32 + 77; // WM_APP + 77
    if msg == WM_APP_DRAG {
        let req = DRAG_QUEUE.lock().ok().and_then(|mut q| q.take());
        if let Some(req) = req {
            DRAG_ACTIVE.store(true, Ordering::SeqCst);
            run_drag_out_impl(
                req.paths,
                req.indices,
                req.archive,
                req.password,
                req.kem_sk,
            );
            DRAG_ACTIVE.store(false, Ordering::SeqCst);
        }
        return windows::Win32::Foundation::LRESULT(0);
    }
    windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Реальный драг: извлечение + DoDragDrop (может выполняться только вне
/// диспетчера событий gpui).
fn run_drag_out_impl(
    paths: Vec<String>,
    indices: Vec<u32>,
    archive: PathBuf,
    password: Option<String>,
    kem_sk: Option<auraarc_core::kem::MlKemSecretKey>,
) -> bool {
    cleanup_old_drag_dirs();
    let temp = std::env::temp_dir().join(format!(
        "AuraArcDrag-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ));
    if let Err(e) = std::fs::create_dir_all(&temp) {
        startup::log(&format!("drag: не удалось создать {}: {e}", temp.display()));
        return false;
    }
    startup::log(&format!(
        "drag: начинаю извлечение {} записей из {}",
        indices.len(),
        archive.display()
    ));
    // плоское извлечение: перетаскиваются сами файлы без структуры;
    // зашифрованные архивы — с паролем текущего сеанса
    let res = match kem_sk {
        Some(sk) => auraarc_core::archives::extract_selected_flat_with_secret(
            &archive, &temp, &indices, &sk, false,
        ),
        None => auraarc_core::archives::extract_selected_flat(
            &archive,
            &temp,
            &indices,
            password.as_deref(),
        ),
    };
    if let Err(e) = res {
        startup::log(&format!("drag: извлечение не удалось: {e}"));
        let _ = std::fs::remove_dir_all(&temp);
        return false;
    }
    let files: Vec<PathBuf> = paths
        .iter()
        .map(|p| {
            let name = p.trim_end_matches('/').rsplit('/').next().unwrap_or(p);
            temp.join(name)
        })
        .filter(|p| p.exists())
        .collect();
    if files.is_empty() {
        startup::log("drag: извлечённые файлы не найдены");
        let _ = std::fs::remove_dir_all(&temp);
        return false;
    }
    let dropped = run_drag(files);
    startup::log(&format!("drag: DoDragDrop завершён (dropped={dropped})"));
    // НЕ удаляем временный каталог сразу: приёмник (Проводник или наше же
    // окно при дропе «в себя») копирует асинхронно ПОСЛЕ возврата
    // DoDragDrop. Каталог уберут cleanup_old_drag_dirs при следующем
    // запуске (старше 15 минут).
    dropped
}

/// Удалить забытые каталоги прошлых драгов (старше 15 минут) — например,
/// когда приложение закрыли во время копирования приёмником.
fn cleanup_old_drag_dirs() {
    if let Ok(rd) = std::fs::read_dir(std::env::temp_dir()) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.starts_with("AuraArcDrag-") {
                continue;
            }
            let stale = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .map(|age| age.as_secs() > 15 * 60)
                .unwrap_or(false);
            if stale {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
}
use windows::Win32::Foundation::{BOOL, HGLOBAL};
use windows::Win32::System::Com::{
    IDataObject, IEnumFORMATETC, DATADIR_GET, DVASPECT_CONTENT, FORMATETC, STGMEDIUM_0,
    TYMED_HGLOBAL, TYMED_ISTREAM,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows::Win32::System::Ole::{IDropSource, DROPEFFECT, DROPEFFECT_COPY};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::SHCreateStdEnumFmtEtc;

use crate::startup;

const CF_HDROP: u16 = 15;
const DRAGDROP_S_DROP: HRESULT = HRESULT(0x0004_0100_u32 as i32);
const DRAGDROP_S_CANCEL: HRESULT = HRESULT(0x0004_0102_u32 as i32);

// ---------------------------------------------------------------------------
// IDataObject с CF_HDROP
// ---------------------------------------------------------------------------

#[implement(IDataObject)]
struct FileDataObject {
    files: Vec<PathBuf>,
    /// Дополнительные форматы, записанные через SetData (менеджер drag-image
    /// так передаёт DragImageBits/DropDescription — без их поддержки призрак
    /// перетаскивания не рисуется).
    extra: std::cell::RefCell<Vec<(u16, FORMATETC, HGLOBAL)>>,
    /// Форматы с IStream (DragImageBits приходит именно как поток).
    streams: std::cell::RefCell<Vec<(u16, FORMATETC, windows::Win32::System::Com::IStream)>>,
}

impl FileDataObject {
    /// Построить HGLOBAL с DROPFILES + список wide-путей.
    fn make_hdrop(&self) -> windows::core::Result<HGLOBAL> {
        // размер: заголовок 20 байт + строки + двойной ноль
        let mut bytes: usize = 20;
        let mut list: Vec<Vec<u16>> = Vec::new();
        for f in &self.files {
            let mut w: Vec<u16> = f.as_os_str().to_string_lossy().encode_utf16().collect();
            w.push(0);
            bytes += w.len() * 2;
            list.push(w);
        }
        bytes += 2; // финальный \0
        unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes)?;
            let p = GlobalLock(h);
            if p.is_null() {
                return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                    0x8007_0008_u32 as i32,
                )));
            }
            let base = p as *mut u8;
            // DROPFILES { pFiles=20, pt=0, fNC=0, fWide=1 }
            *(base as *mut u32) = 20;
            let pt = base.add(4) as *mut i32;
            *pt = 0;
            *pt.add(1) = 0;
            *(base.add(12) as *mut i32) = 0; // fNC
            *(base.add(16) as *mut i32) = 1; // fWide (unicode)
            let mut off = 20usize;
            for w in &list {
                let dst = base.add(off) as *mut u16;
                std::ptr::copy_nonoverlapping(w.as_ptr(), dst, w.len());
                off += w.len() * 2;
            }
            let _ = GlobalUnlock(h);
            Ok(h)
        }
    }

    /// Сохранить/заменить потоковый формат (владение IStream — наше).
    fn store_stream(&self, cf: u16, fmt: FORMATETC, st: windows::Win32::System::Com::IStream) {
        let mut streams = self.streams.borrow_mut();
        if let Some(slot) = streams.iter_mut().find(|(c, _, _)| *c == cf) {
            slot.1 = fmt;
            slot.2 = st;
        } else {
            streams.push((cf, fmt, st));
        }
    }

    /// Сохранить/заменить сторонний формат (владение HGLOBAL — наше).
    fn store_format(&self, cf: u16, fmt: FORMATETC, h: HGLOBAL) {
        let mut extra = self.extra.borrow_mut();
        if let Some(slot) = extra.iter_mut().find(|(c, _, _)| *c == cf) {
            // заменяем: старый блок освобождаем
            unsafe {
                let _ = windows::Win32::Foundation::GlobalFree(slot.2);
            }
            slot.1 = fmt;
            slot.2 = h;
        } else {
            extra.push((cf, fmt, h));
        }
    }
}

impl IDataObject_Impl for FileDataObject_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        let fmt = unsafe { pformatetcin.as_ref() }.ok_or_else(|| {
            windows::core::Error::from_hresult(windows::core::HRESULT(0x8004_0064_u32 as i32))
        })?; // DV_E_FORMATETC
        if fmt.cfFormat == CF_HDROP && fmt.tymed == TYMED_HGLOBAL.0 as u32 {
            let h = self.make_hdrop()?;
            return Ok(STGMEDIUM {
                u: STGMEDIUM_0 { hGlobal: h },
                tymed: TYMED_HGLOBAL.0 as u32,
                pUnkForRelease: core::mem::ManuallyDrop::new(None),
            });
        }
        // сохранённые сторонние форматы (DragImageBits и др.): отдаём КОПИЮ,
        // чтобы владение HGLOBAL не расходилось по нескольким владельцам
        if fmt.tymed == TYMED_HGLOBAL.0 as u32 {
            for (cf, _, h) in self.extra.borrow().iter() {
                if *cf == fmt.cfFormat {
                    let size = unsafe { GlobalSize(*h) };
                    if size > 0 {
                        let copy = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size) }?;
                        unsafe {
                            let src = GlobalLock(*h);
                            let dst = GlobalLock(copy);
                            if src.is_null() || dst.is_null() {
                                // блокировка не удалась — не отдаём мусор
                                let _ = GlobalUnlock(copy);
                                let _ = GlobalUnlock(*h);
                            } else {
                                std::ptr::copy_nonoverlapping(
                                    src as *const u8,
                                    dst as *mut u8,
                                    size,
                                );
                                let _ = GlobalUnlock(*h);
                                let _ = GlobalUnlock(copy);
                            }
                            if src.is_null() || dst.is_null() {
                                let _ = windows::Win32::Foundation::GlobalFree(copy);
                                return Err(windows::core::Error::from_hresult(
                                    windows::core::HRESULT(0x8004_0064_u32 as i32),
                                ));
                            }
                        }
                        return Ok(STGMEDIUM {
                            u: STGMEDIUM_0 { hGlobal: copy },
                            tymed: TYMED_HGLOBAL.0 as u32,
                            pUnkForRelease: core::mem::ManuallyDrop::new(None),
                        });
                    }
                }
            }
        }
        // сохранённые потоки (DragImageBits приходит как IStream)
        if fmt.tymed == TYMED_ISTREAM.0 as u32 {
            for (cf, _, st) in self.streams.borrow().iter() {
                if *cf == fmt.cfFormat {
                    return Ok(STGMEDIUM {
                        u: STGMEDIUM_0 {
                            pstm: core::mem::ManuallyDrop::new(Some(st.clone())),
                        },
                        tymed: TYMED_ISTREAM.0 as u32,
                        pUnkForRelease: core::mem::ManuallyDrop::new(None),
                    });
                }
            }
        }
        Err(windows::core::Error::from_hresult(windows::core::HRESULT(
            0x8004_0064_u32 as i32,
        )))
    }

    fn GetDataHere(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *mut STGMEDIUM,
    ) -> windows::core::Result<()> {
        Err(windows::core::Error::from_hresult(windows::core::HRESULT(
            0x8004_0066_u32 as i32,
        ))) // DV_E_TYMED
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> windows::core::HRESULT {
        let Some(fmt) = (unsafe { pformatetc.as_ref() }) else {
            return windows::core::HRESULT(0x8004_0064_u32 as i32);
        };
        if fmt.cfFormat == CF_HDROP && fmt.tymed == TYMED_HGLOBAL.0 as u32 {
            return windows::core::HRESULT(0);
        }
        if fmt.tymed == TYMED_HGLOBAL.0 as u32
            && self
                .extra
                .borrow()
                .iter()
                .any(|(cf, _, _)| *cf == fmt.cfFormat)
        {
            return windows::core::HRESULT(0);
        }
        if fmt.tymed == TYMED_ISTREAM.0 as u32
            && self
                .streams
                .borrow()
                .iter()
                .any(|(cf, _, _)| *cf == fmt.cfFormat)
        {
            return windows::core::HRESULT(0);
        }
        windows::core::HRESULT(0x8004_0064_u32 as i32)
    }

    fn GetCanonicalFormatEtc(
        &self,
        pformatectin: *const FORMATETC,
        pformatetcout: *mut FORMATETC,
    ) -> windows::core::HRESULT {
        unsafe {
            if !pformatetcout.is_null() {
                if let Some(src) = pformatectin.as_ref() {
                    pformatetcout.write(*src);
                    (*pformatetcout).ptd = std::ptr::null_mut();
                }
            }
        }
        windows::core::HRESULT(0)
    }

    fn SetData(
        &self,
        pformatetc: *const FORMATETC,
        pmedium: *const STGMEDIUM,
        frelease: BOOL,
    ) -> windows::core::Result<()> {
        let Some(fmt) = (unsafe { pformatetc.as_ref() }) else {
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                0x8004_0064_u32 as i32,
            )));
        };
        let Some(med) = (unsafe { pmedium.as_ref() }) else {
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                0x8000_4005_u32 as i32,
            )));
        };
        if fmt.tymed == TYMED_ISTREAM.0 as u32 && med.tymed == TYMED_ISTREAM.0 as u32 {
            let st_opt: Option<windows::Win32::System::Com::IStream> =
                unsafe { core::mem::ManuallyDrop::into_inner(core::ptr::read(&med.u.pstm)) };
            if let Some(st) = st_opt {
                // frelease=TRUE: поток уже наш; frelease=FALSE — просто клонируем
                self.store_stream(fmt.cfFormat, *fmt, st);
                return Ok(());
            }
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                0x8000_4005_u32 as i32,
            )));
        }
        if fmt.tymed != TYMED_HGLOBAL.0 as u32 || med.tymed != TYMED_HGLOBAL.0 as u32 {
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                0x8004_0066_u32 as i32,
            ))); // DV_E_TYMED
        }
        if !frelease.as_bool() {
            // без передачи владения — скопируем сами
            let size = unsafe { GlobalSize(med.u.hGlobal) };
            if size == 0 {
                return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                    0x8000_4005_u32 as i32,
                )));
            }
            let copy = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size) }?;
            unsafe {
                let src = GlobalLock(med.u.hGlobal);
                let dst = GlobalLock(copy);
                if src.is_null() || dst.is_null() {
                    let _ = GlobalUnlock(copy);
                    let _ = GlobalUnlock(med.u.hGlobal);
                } else {
                    std::ptr::copy_nonoverlapping(src as *const u8, dst as *mut u8, size);
                    let _ = GlobalUnlock(med.u.hGlobal);
                    let _ = GlobalUnlock(copy);
                }
                if src.is_null() || dst.is_null() {
                    let _ = windows::Win32::Foundation::GlobalFree(copy);
                    return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                        0x8000_4005_u32 as i32,
                    )));
                }
            }
            self.store_format(fmt.cfFormat, *fmt, copy);
        } else {
            // frelease=TRUE: HGLOBAL переходит к нам (medium не освобождаем);
            // если у medium есть pUnkForRelease — COM-ссылка остаётся нашей
            // ответственностью (иначе утечка)
            let unk = unsafe {
                core::mem::ManuallyDrop::into_inner(core::ptr::read(&med.pUnkForRelease))
            };
            let h = unsafe { med.u.hGlobal };
            // med — ссылка; исходная mem::forget(&STGMEDIUM) была no-op,
            // hGlobal и так передаётся владелецу через self.store_format
            let _ = med;
            core::mem::drop(unk); // Release()
            self.store_format(fmt.cfFormat, *fmt, h);
        }
        Ok(())
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> windows::core::Result<IEnumFORMATETC> {
        if dwdirection != DATADIR_GET.0 as u32 {
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                0x8000_4005_u32 as i32,
            )));
        }
        let mut fmts = vec![FORMATETC {
            cfFormat: CF_HDROP,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0 as u32,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        }];
        for (_, f, _) in self.extra.borrow().iter() {
            fmts.push(*f);
        }
        for (_, f, _) in self.streams.borrow().iter() {
            fmts.push(*f);
        }
        unsafe { SHCreateStdEnumFmtEtc(&fmts) }
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: Option<&windows::Win32::System::Com::IAdviseSink>,
    ) -> windows::core::Result<u32> {
        Err(windows::core::Error::from_hresult(windows::core::HRESULT(
            0x8004_0069_u32 as i32,
        ))) // OLE_E_ADVISENOTSUPPORTED
    }

    fn DUnadvise(&self, _dwconnection: u32) -> windows::core::Result<()> {
        Err(windows::core::Error::from_hresult(windows::core::HRESULT(
            0x8004_0069_u32 as i32,
        )))
    }

    fn EnumDAdvise(&self) -> windows::core::Result<windows::Win32::System::Com::IEnumSTATDATA> {
        Err(windows::core::Error::from_hresult(windows::core::HRESULT(
            0x8004_0069_u32 as i32,
        )))
    }
}

// ---------------------------------------------------------------------------
// IDropSource
// ---------------------------------------------------------------------------

#[implement(IDropSource)]
struct SimpleDropSource;

impl IDropSource_Impl for SimpleDropSource_Impl {
    fn QueryContinueDrag(
        &self,
        fescapepressed: BOOL,
        grfkeystate: MODIFIERKEYS_FLAGS,
    ) -> windows::core::HRESULT {
        if fescapepressed.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        // кнопка отпущена — дроп
        if (grfkeystate & (MODIFIERKEYS_FLAGS(1) | MODIFIERKEYS_FLAGS(2))).0 == 0 {
            return DRAGDROP_S_DROP;
        }
        windows::core::HRESULT(0)
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> windows::core::HRESULT {
        windows::core::HRESULT(0)
    }
}

// ---------------------------------------------------------------------------
// Публичная функция: запустить системный drag со списком файлов
// ---------------------------------------------------------------------------

/// Запустить drag из потока (блокирующий DoDragDrop). Возвращает true, если
/// пользователь совершил дроп (файлы «взяты» приёмником).
pub fn run_drag(files: Vec<PathBuf>) -> bool {
    if files.is_empty() {
        return false;
    }
    unsafe {
        // DoDragDrop требует инициализацию OLE-слоя (OleInitialize), а не
        // только COM: без неё он мгновенно возвращает CO_E_NOTINITIALIZED
        let ci = OleInitialize(None);
        // S_OK/S_FALSE — мы владеем OLE-инициализацией (при S_FALSE снимаем
        // свою же ссылку); прочие ошибки (RPC_E_CHANGED_MODE и т.п.) —
        // не трогаем чужую балансировку и выходим
        let ole_ok = ci.is_ok();
        startup::log(&format!(
            "drag: OleInitialize = {:#x}",
            ci.map(|_| 0u32).unwrap_or_else(|e| e.code().0 as u32)
        ));
        if !ole_ok {
            return false;
        }
        let data_files = files.clone();
        let data: IDataObject = FileDataObject {
            files,
            extra: Default::default(),
            streams: Default::default(),
        }
        .into();
        // Менеджер drag-image: рисует призрак перетаскивания как в Проводнике.
        // Он пишет картинку в data object через SetData (DragImageBits) —
        // поэтому SetData у нас сохраняет форматы.
        use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
        if let Ok(helper) = CoCreateInstance::<
            Option<&windows::core::IUnknown>,
            windows::Win32::UI::Shell::IDragSourceHelper2,
        >(
            &windows::Win32::UI::Shell::CLSID_DragDropHelper,
            None,
            CLSCTX_INPROC_SERVER,
        ) {
            let _ =
                helper.SetFlags(windows::Win32::UI::Shell::DSH_ALLOWDROPDESCRIPTIONTEXT.0 as u32);
            let hwnd = windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
            // InitializeFromWindow на gpui-окне ломает копирование приёмника
            // (drop=COPY, но файлы не копируются) — вместо него рисуем
            // собственный образ перетаскивания через InitializeFromBitmap
            if let Err(e) =
                crate::dragimg::init_drag_image(&helper, hwnd, data_files.as_slice(), &data)
            {
                startup::log(&format!("drag: drag-image не задан: {e}"));
            }
        }
        let source: IDropSource = SimpleDropSource.into();
        // обычный DoDragDrop: образ перетаскивания уже записан в data object
        // через InitializeFromBitmap — оболочка сама его отрисует
        let mut effect = DROPEFFECT(0);
        let hr = DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect);
        startup::log(&format!(
            "drag: DoDragDrop hr={:#x} effect={:#x}",
            hr.0 as u32, effect.0
        ));
        let ok = hr.is_ok() && effect.0 & DROPEFFECT_COPY.0 != 0;
        // снимаем СВОЮ ссылку OLE (мы владеем ею — проверено выше)
        windows::Win32::System::Ole::OleUninitialize();
        ok
    }
}
