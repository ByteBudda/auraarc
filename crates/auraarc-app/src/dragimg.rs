//! Построение визуального образа перетаскивания (как в Проводнике):
//! иконка первого файла в 32-битном ARGB-битмапе + InitializeFromBitmap.

use std::path::Path;

use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, POINT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetDIBits, GetObjectW,
    ReleaseDC, SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::System::Com::IDataObject;
use windows::Win32::UI::Shell::{
    SHDRAGIMAGE, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetIconInfo, GetSystemMetrics, HICON, ICONINFO, IMAGE_ICON, LR_SHARED, LoadImageW,
    SM_CXICON, SM_CYICON, IDI_APPLICATION,
};
use windows::core::PCWSTR;

/// Ошибка «не получилось» (E_FAIL).
fn fail() -> windows::core::Error {
    windows::core::Error::from_hresult(windows::core::HRESULT(0x8000_4005_u32 as i32))
}

/// Собрать образ перетаскивания из иконки первого файла и передать
/// менеджеру drag-image (InitializeFromBitmap).
pub unsafe fn build_drag_image(
    files: &[std::path::PathBuf],
    data: &IDataObject,
    helper: &windows::Win32::UI::Shell::IDragSourceHelper2,
) -> windows::core::Result<()> {
    // иконка первого файла
    let hicon: HICON = match files.first() {
        Some(first) => icon_for_file(first)?,
        None => return Err(fail()),
    };

    // размер иконки (зависит от DPI)
    let iw = GetSystemMetrics(SM_CXICON).max(16);
    let ih = GetSystemMetrics(SM_CYICON).max(16);

    // прозрачный отступ вокруг иконки
    let pad = 4;
    let w = iw + pad * 2;
    let h = ih + pad * 2;

    // 32bpp ARGB DIB (top-down)
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let hdc_screen = GetDC(None);
    let mut bits: *mut core::ffi::c_void = core::ptr::null_mut();
    let hbm = match CreateDIBSection(hdc_screen, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
        Ok(h) => h,
        Err(e) => {
            let _ = ReleaseDC(None, hdc_screen);
            return Err(e);
        }
    };
    let memdc = CreateCompatibleDC(hdc_screen);
    let old = SelectObject(memdc, hbm);

    // пиксели иконки: GetDIBits из hbmColor (32bpp ARGB)
    let mut ii = ICONINFO::default();
    let mut icon_ok = false;
    if GetIconInfo(hicon, &mut ii).is_ok() && !ii.hbmColor.is_invalid() {
        let mut bmp = BITMAP::default();
        if GetObjectW(
            ii.hbmColor,
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bmp as *mut _ as *mut core::ffi::c_void),
        ) != 0
            && bmp.bmBitsPixel == 32
        {
            let bw = bmp.bmWidth;
            let bh = bmp.bmHeight.abs();
            let src_bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: bw,
                    biHeight: -bh,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut src = vec![0u8; (bw * bh * 4) as usize];
            if GetDIBits(
                memdc,
                ii.hbmColor,
                0,
                bh as u32,
                Some(src.as_mut_ptr() as *mut core::ffi::c_void),
                &src_bmi as *const BITMAPINFO as *mut BITMAPINFO,
                DIB_RGB_COLORS,
            ) != 0
            {
                // иконка уже premultiplied ARGB — копируем в центр полотна
                let ox = (w - bw) / 2;
                let oy = (h - bh) / 2;
                let dst = bits as *mut u8;
                for row in 0..bh {
                    let dy = row + oy;
                    if dy < 0 || dy >= h {
                        continue;
                    }
                    for col in 0..bw {
                        let dx = col + ox;
                        if dx < 0 || dx >= w {
                            continue;
                        }
                        let s = ((row as usize) * bw as usize + col as usize) * 4;
                        let d = ((dy as usize) * w as usize + dx as usize) * 4;
                        *dst.add(d) = src[s];
                        *dst.add(d + 1) = src[s + 1];
                        *dst.add(d + 2) = src[s + 2];
                        *dst.add(d + 3) = src[s + 3];
                    }
                }
                icon_ok = true;
            }
        }
        let _ = DeleteObject(ii.hbmColor);
    }
    if !ii.hbmMask.is_invalid() {
        let _ = DeleteObject(ii.hbmMask);
    }
    let _ = SelectObject(memdc, old);
    let _ = DeleteDC(memdc);
    let _ = ReleaseDC(None, hdc_screen);
    let _ = DestroyIcon(hicon);

    if !icon_ok {
        let _ = DeleteObject(hbm);
        return Err(fail());
    }

    let shdi = SHDRAGIMAGE {
        sizeDragImage: SIZE { cx: w, cy: h },
        // курсор оказывается в центре иконки
        ptOffset: POINT { x: w / 2, y: h / 2 },
        hbmpDragImage: hbm,
        crColorKey: COLORREF(0),
    };
    let res = helper.InitializeFromBitmap(&shdi, data);
    let _ = DeleteObject(hbm);
    res
}

/// Иконка файла/папки (32×32 при 100% DPI, крупнее при высоком DPI).
unsafe fn icon_for_file(p: &Path) -> windows::core::Result<HICON> {
    let wide: Vec<u16> = p.as_os_str().to_string_lossy().encode_utf16().collect();
    let mut sfi = SHFILEINFOW::default();
    let res = SHGetFileInfoW(
        PCWSTR::from_raw(wide.as_ptr()),
        FILE_FLAGS_AND_ATTRIBUTES(0),
        Some(&mut sfi),
        std::mem::size_of::<SHFILEINFOW>() as u32,
        SHGFI_ICON | SHGFI_LARGEICON,
    );
    if res != 0 && !sfi.hIcon.is_invalid() {
        return Ok(HICON(sfi.hIcon.0));
    }
    // запасной вариант — системная иконка документа
    let h = LoadImageW(None, IDI_APPLICATION, IMAGE_ICON, 0, 0, LR_SHARED)?;
    Ok(HICON(HANDLE(h.0).0))
}

/// Обёртка для вызова из run_drag.
pub unsafe fn init_drag_image(
    helper: &windows::Win32::UI::Shell::IDragSourceHelper2,
    _hwnd: HWND,
    files: &[std::path::PathBuf],
    data: &IDataObject,
) -> windows::core::Result<()> {
    build_drag_image(files, data, helper)
}
