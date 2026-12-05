//! Owns the non-interactive native bitmap above one CEF tab surface.

use super::pointer_scope::Scope;
use std::{ptr, sync::OnceLock};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
    Graphics::Gdi::{
        ClientToScreen, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
        AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
        DIB_RGB_COLORS,
    },
    System::{
        LibraryLoader::GetModuleHandleW,
        Threading::{GetCurrentProcessId, GetCurrentThreadId},
    },
    UI::{
        HiDpi::GetDpiForWindow,
        WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetParent,
            GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsWindow, RegisterClassW,
            SetWindowPos, ShowWindow, UpdateLayeredWindow, GWL_EXSTYLE, GWL_STYLE, HTTRANSPARENT,
            MA_NOACTIVATE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, ULW_ALPHA, WM_MOUSEACTIVATE,
            WM_NCHITTEST, WNDCLASSW, WS_CHILD, WS_DISABLED, WS_EX_LAYERED, WS_EX_NOACTIVATE,
            WS_EX_NOPARENTNOTIFY, WS_EX_TRANSPARENT,
        },
    },
};

const CLASS: &[u16] = &[
    72, 121, 100, 114, 97, 65, 103, 101, 110, 116, 80, 111, 105, 110, 116, 101, 114, 0,
];
const EX_STYLE: u32 = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_NOPARENTNOTIFY;
static REGISTERED: OnceLock<bool> = OnceLock::new();

pub(super) struct Window {
    handle: HWND,
    parent: HWND,
    dpi: u32,
}

impl Window {
    pub(super) fn new(scope: Scope) -> Result<Self, String> {
        unsafe {
            let parent = scope.parent as HWND;
            let mut pid = 0;
            if GetWindowThreadProcessId(parent, &mut pid) != GetCurrentThreadId()
                || pid != GetCurrentProcessId()
            {
                return Err("The pointer parent is not owned by the CEF UI thread".into());
            }
            let instance = GetModuleHandleW(ptr::null());
            if !*REGISTERED.get_or_init(|| {
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(procedure),
                    hInstance: instance,
                    lpszClassName: CLASS.as_ptr(),
                    ..Default::default()
                }) != 0
            }) {
                return Err("The pointer window class could not be registered".into());
            }
            let size = i32::try_from((24 * scope.dpi).div_ceil(96))
                .ok()
                .filter(|size| (1..=256).contains(size))
                .ok_or("The pointer DPI is outside the supported bitmap size")?;
            let handle = CreateWindowExW(
                EX_STYLE,
                CLASS.as_ptr(),
                ptr::null(),
                WS_CHILD | WS_DISABLED,
                0,
                0,
                size,
                size,
                parent,
                ptr::null_mut(),
                instance,
                ptr::null(),
            );
            if handle.is_null() {
                return Err("The pointer child window could not be created".into());
            }
            let window = Self {
                handle,
                parent,
                dpi: scope.dpi,
            };
            window.verify(scope)?;
            let dc = CreateCompatibleDC(ptr::null_mut());
            if dc.is_null() {
                return Err("The pointer bitmap device could not be created".into());
            }
            let mut bits = ptr::null_mut();
            let bitmap = CreateDIBSection(
                dc,
                &BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: size,
                        biHeight: -size,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                DIB_RGB_COLORS,
                &mut bits,
                ptr::null_mut(),
                0,
            );
            if bitmap.is_null() || bits.is_null() {
                if !bitmap.is_null() {
                    DeleteObject(bitmap);
                }
                DeleteDC(dc);
                return Err("The pointer bitmap could not be allocated".into());
            }
            let previous = SelectObject(dc, bitmap);
            if previous.is_null() || previous as isize == -1 {
                DeleteObject(bitmap);
                DeleteDC(dc);
                return Err("The pointer bitmap could not be selected".into());
            }
            let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), (size * size) as usize);
            for y in 0..size {
                for x in 0..size {
                    let (u, v) = (x * 24 / size, y * 24 / size);
                    pixels[(y * size + x) as usize] =
                        if (1..=21).contains(&v) && (1..=(v * 3 / 5 + 1).min(12)).contains(&u) {
                            if u == 1 || v == 21 || u == (v * 3 / 5 + 1).min(12) {
                                0xff101010
                            } else {
                                0xffffffff
                            }
                        } else {
                            0
                        };
                }
            }
            let updated = UpdateLayeredWindow(
                handle,
                ptr::null_mut(),
                ptr::null(),
                &SIZE { cx: size, cy: size },
                dc,
                &POINT { x: 0, y: 0 },
                0,
                &BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                },
                ULW_ALPHA,
            );
            SelectObject(dc, previous);
            let bitmap_deleted = DeleteObject(bitmap);
            let device_deleted = DeleteDC(dc);
            if updated == 0 || bitmap_deleted == 0 || device_deleted == 0 {
                return Err("The pointer bitmap could not be presented or released".into());
            }
            Ok(window)
        }
    }

    fn verify(&self, scope: Scope) -> Result<(), String> {
        unsafe {
            let mut rect = RECT::default();
            if self.parent as usize != scope.parent
                || self.dpi != scope.dpi
                || GetParent(self.handle) != self.parent
                || GetWindowLongPtrW(self.handle, GWL_EXSTYLE) as u32 & EX_STYLE != EX_STYLE
                || GetWindowLongPtrW(self.handle, GWL_STYLE) as u32 & (WS_CHILD | WS_DISABLED)
                    != WS_CHILD | WS_DISABLED
                || GetDpiForWindow(self.parent) != scope.dpi
                || GetClientRect(self.parent, &mut rect) == 0
                || rect.right != scope.width
                || rect.bottom != scope.height
            {
                return Err("The pointer parent, styles or viewport changed".into());
            }
        }
        Ok(())
    }

    pub(super) fn show(&self, scope: Scope, (x, y): (i32, i32)) -> Result<(), String> {
        self.verify(scope)?;
        if unsafe {
            SetWindowPos(
                self.handle,
                ptr::null_mut(),
                x,
                y,
                0,
                0,
                SWP_NOACTIVATE
                    | SWP_SHOWWINDOW
                    | windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOSIZE,
            )
        } == 0
        {
            return Err("The pointer child could not be positioned".into());
        }
        unsafe {
            let mut origin = POINT { x, y };
            let mut rect = RECT::default();
            if ClientToScreen(self.parent, &mut origin) == 0
                || GetWindowRect(self.handle, &mut rect) == 0
                || rect.left != origin.x
                || rect.top != origin.y
            {
                return Err("The pointer child does not match its native viewport position".into());
            }
        }
        Ok(())
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.handle) == 0 {
                return;
            }
            let mut pid = 0;
            if GetWindowThreadProcessId(self.handle, &mut pid) != GetCurrentThreadId()
                || pid != GetCurrentProcessId()
            {
                eprintln!("CEF agent pointer indicator: the native window is no longer owned by its UI thread");
                return;
            }
            ShowWindow(self.handle, SW_HIDE);
            if DestroyWindow(self.handle) == 0 {
                eprintln!(
                    "CEF agent pointer indicator: the hidden native window could not be destroyed"
                );
            }
        }
    }
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    first: WPARAM,
    second: LPARAM,
) -> LRESULT {
    match message {
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        _ => unsafe { DefWindowProcW(window, message, first, second) },
    }
}
