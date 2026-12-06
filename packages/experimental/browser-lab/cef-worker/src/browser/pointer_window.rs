//! Presents non-interactive bitmaps above a CEF tab surface.

use super::pointer_scope::Scope;
use std::{ptr, sync::OnceLock};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
    Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
        ClientToScreen, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
        DeleteObject, SelectObject,
    },
    System::{
        LibraryLoader::GetModuleHandleW,
        Threading::{GetCurrentProcessId, GetCurrentThreadId},
    },
    UI::{
        HiDpi::GetDpiForWindow,
        WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, GWL_EXSTYLE, GWL_STYLE, GetClientRect,
            GetParent, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, HTTRANSPARENT,
            IsWindow, MA_NOACTIVATE, RegisterClassW, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW,
            SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WM_MOUSEACTIVATE,
            WM_NCHITTEST, WNDCLASSW, WS_CHILD, WS_DISABLED, WS_EX_LAYERED, WS_EX_NOACTIVATE,
            WS_EX_NOPARENTNOTIFY, WS_EX_TRANSPARENT,
        },
    },
};

const CLASS: &[u16] = &[
    72, 121, 100, 114, 97, 65, 103, 101, 110, 116, 80, 111, 105, 110, 116, 101, 114, 0,
];
const ACTIVITY_CLASS: &[u16] = &[
    72, 121, 100, 114, 97, 66, 114, 111, 119, 115, 101, 114, 65, 99, 116, 105, 118, 105, 116, 121,
    0,
];
const EX_STYLE: u32 = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_NOPARENTNOTIFY;
static REGISTERED: OnceLock<bool> = OnceLock::new();
static ACTIVITY_REGISTERED: OnceLock<bool> = OnceLock::new();

pub(super) struct Window {
    handle: HWND,
    parent: HWND,
    dpi: u32,
}

impl Window {
    pub(super) fn new(scope: Scope) -> Result<Self, String> {
        let size = i32::try_from((24 * scope.dpi).div_ceil(96))
            .ok()
            .filter(|size| (1..=256).contains(size))
            .ok_or("The pointer DPI is outside the supported bitmap size")?;
        Self::create(scope.parent as HWND, scope.dpi, size, size, false)
    }

    pub(super) fn activity(
        parent: HWND,
        dpi: u32,
        width: i32,
        height: i32,
    ) -> Result<Self, String> {
        let strip = ((12 * dpi).div_ceil(96) as i32).min(height);
        let window = Self::create(parent, dpi, width, strip, true)?;
        window.position(width, height, (0, 0))?;
        Ok(window)
    }

    fn create(
        parent: HWND,
        dpi: u32,
        width: i32,
        height: i32,
        activity: bool,
    ) -> Result<Self, String> {
        if !(1..=32768).contains(&width) || !(1..=256).contains(&height) {
            return Err("The Browser overlay bitmap dimensions are out of range".into());
        }
        let (class, registered) = if activity {
            (ACTIVITY_CLASS, &ACTIVITY_REGISTERED)
        } else {
            (CLASS, &REGISTERED)
        };
        unsafe {
            let mut pid = 0;
            if GetWindowThreadProcessId(parent, &mut pid) != GetCurrentThreadId()
                || pid != GetCurrentProcessId()
            {
                return Err("The overlay parent is not owned by the CEF UI thread".into());
            }
            let instance = GetModuleHandleW(ptr::null());
            if !*registered.get_or_init(|| {
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(procedure),
                    hInstance: instance,
                    lpszClassName: class.as_ptr(),
                    ..Default::default()
                }) != 0
            }) {
                return Err("The Browser overlay window class could not be registered".into());
            }
            let handle = CreateWindowExW(
                EX_STYLE,
                class.as_ptr(),
                ptr::null(),
                WS_CHILD | WS_DISABLED,
                0,
                0,
                width,
                height,
                parent,
                ptr::null_mut(),
                instance,
                ptr::null(),
            );
            if handle.is_null() {
                return Err("The Browser overlay child window could not be created".into());
            }
            let window = Self {
                handle,
                parent,
                dpi,
            };
            let dc = CreateCompatibleDC(ptr::null_mut());
            if dc.is_null() {
                return Err("The overlay bitmap device could not be created".into());
            }
            let mut bits = ptr::null_mut();
            let bitmap = CreateDIBSection(
                dc,
                &BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: width,
                        biHeight: -height,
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
                return Err("The overlay bitmap could not be allocated".into());
            }
            let previous = SelectObject(dc, bitmap);
            if previous.is_null() || previous as isize == -1 {
                DeleteObject(bitmap);
                DeleteDC(dc);
                return Err("The overlay bitmap could not be selected".into());
            }
            let pixels =
                std::slice::from_raw_parts_mut(bits.cast::<u32>(), (width * height) as usize);
            for y in 0..height {
                for x in 0..width {
                    pixels[(y * width + x) as usize] = if activity {
                        activity_pixel(x, y, width, height)
                    } else {
                        pointer_pixel(x * 24 / width, y * 24 / height)
                    };
                }
            }
            let updated = UpdateLayeredWindow(
                handle,
                ptr::null_mut(),
                ptr::null(),
                &SIZE {
                    cx: width,
                    cy: height,
                },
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
                return Err("The overlay bitmap could not be presented or released".into());
            }
            Ok(window)
        }
    }

    fn verify(&self, width: i32, height: i32) -> Result<(), String> {
        unsafe {
            let mut rect = RECT::default();
            if GetParent(self.handle) != self.parent
                || GetWindowLongPtrW(self.handle, GWL_EXSTYLE) as u32 & EX_STYLE != EX_STYLE
                || GetWindowLongPtrW(self.handle, GWL_STYLE) as u32 & (WS_CHILD | WS_DISABLED)
                    != WS_CHILD | WS_DISABLED
                || GetDpiForWindow(self.parent) != self.dpi
                || GetClientRect(self.parent, &mut rect) == 0
                || rect.right != width
                || rect.bottom != height
            {
                return Err("The overlay parent, styles or viewport changed".into());
            }
        }
        Ok(())
    }

    pub(super) fn show(&self, scope: Scope, position: (i32, i32)) -> Result<(), String> {
        if self.parent as usize != scope.parent || self.dpi != scope.dpi {
            return Err("The pointer viewport changed".into());
        }
        self.position(scope.width, scope.height, position)
    }

    fn position(&self, width: i32, height: i32, (x, y): (i32, i32)) -> Result<(), String> {
        self.verify(width, height)?;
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
            return Err("The Browser overlay could not be positioned".into());
        }
        unsafe {
            let mut origin = POINT { x, y };
            let mut rect = RECT::default();
            if ClientToScreen(self.parent, &mut origin) == 0
                || GetWindowRect(self.handle, &mut rect) == 0
                || rect.left != origin.x
                || rect.top != origin.y
            {
                return Err(
                    "The Browser overlay does not match its native viewport position".into(),
                );
            }
        }
        Ok(())
    }
}

fn pointer_pixel(x: i32, y: i32) -> u32 {
    let edge = (y * 3 / 5 + 1).min(12);
    if !(1..=21).contains(&y) || !(1..=edge).contains(&x) {
        0
    } else if x == 1 || x == edge || y == 21 {
        0xff101010
    } else {
        0xffffffff
    }
}

fn activity_pixel(x: i32, y: i32, width: i32, height: i32) -> u32 {
    let alpha = 232 * (height - y) * (height - y) / (height * height);
    let red = 50 + 96 * x / width;
    let green = 144 - 60 * x / width;
    let blue = 248;
    ((alpha as u32) << 24)
        | (((red * alpha / 255) as u32) << 16)
        | (((green * alpha / 255) as u32) << 8)
        | ((blue * alpha / 255) as u32)
}

#[cfg(test)]
mod tests {
    use super::activity_pixel;

    #[test]
    fn activity_color_fades_into_the_page_with_premultiplied_pixels() {
        let left = activity_pixel(0, 0, 604, 12).to_be_bytes();
        let right = activity_pixel(603, 0, 604, 12).to_be_bytes();
        let bottom = activity_pixel(0, 11, 604, 12).to_be_bytes();
        assert!(left[0] > 200 && bottom[0] < 5);
        assert!(left[1] < right[1] && left[2] > right[2]);
        for pixel in [left, right, bottom] {
            assert!(pixel[1..].iter().all(|channel| *channel <= pixel[0]));
        }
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
                eprintln!(
                    "CEF Browser overlay: the native window is no longer owned by its UI thread"
                );
                return;
            }
            ShowWindow(self.handle, SW_HIDE);
            if DestroyWindow(self.handle) == 0 {
                eprintln!("CEF Browser overlay: the hidden native window could not be destroyed");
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
