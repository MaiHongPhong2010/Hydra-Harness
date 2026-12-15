//! Embed a contained CEF worker window in a Tauri Browser pane on the UI thread.

use serde_json::{json, Value};
use std::{io, marker::PhantomData, rc::Rc};
use tauri::WebviewWindow;
use windows::Win32::{
    Foundation::{GetLastError, SetLastError, ERROR_SUCCESS, HWND},
    UI::WindowsAndMessaging::{
        GetParent, GetWindowThreadProcessId, IsWindow, SetParent, SetWindowPos, GWL_STYLE,
        HWND_TOP, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        SWP_SHOWWINDOW,
    },
};

/// UI-thread owner of the Browser clipping window and its authenticated CEF child.
#[derive(Default)]
pub(crate) struct Surface {
    attachment: Option<Attachment>,
    bounds: Option<[i32; 4]>,
    present: bool,
    window_key: u64,
    owner: Option<String>,
    ui_thread: PhantomData<Rc<()>>,
}

impl Surface {
    /// Attach only a window owned by the independently contained worker process.
    pub(crate) fn attach(
        &mut self,
        window: &WebviewWindow,
        worker_pid: u32,
        handle: &str,
    ) -> io::Result<Value> {
        if self.attachment.is_some() {
            return Err(io::Error::other(
                "The CEF Browser already has an attached surface",
            ));
        }
        let parent = parent_handle(window)?;
        let child = parse_handle(handle)?;
        self.attachment = Some(Attachment::attach(parent, child, worker_pid)?);
        self.owner = Some(window.label().into());
        self.update(window)
    }

    /// Set the physical panel rectangle after the caller resolves logical bounds.
    pub(crate) fn set_bounds(
        &mut self,
        window: &WebviewWindow,
        bounds: Option<[i32; 4]>,
        present: bool,
        window_key: u64,
    ) -> io::Result<Value> {
        if bounds.is_some_and(|rect| rect[2] < 0 || rect[3] < 0) {
            return Err(io::Error::other("Invalid CEF Browser panel dimensions"));
        }
        self.move_to(window)?;
        self.bounds = bounds;
        self.present = present;
        self.window_key = window_key;
        self.update(window)
    }

    /// Move the hidden clipping window to another trusted conversation window.
    pub(crate) fn move_to(&mut self, window: &WebviewWindow) -> io::Result<()> {
        if self.owner.as_deref() == Some(window.label()) {
            return Ok(());
        }
        if let Some(attachment) = &self.attachment {
            attachment.hide()?;
            let parent = parent_handle(window)?;
            unsafe { SetParent(attachment.clip.0, Some(parent)) }.map_err(io::Error::other)?;
            if unsafe { GetParent(attachment.clip.0) } != Ok(parent) {
                return Err(io::Error::other(
                    "Windows did not transfer the CEF Browser pane",
                ));
            }
        }
        self.bounds = None;
        self.owner = Some(window.label().into());
        Ok(())
    }

    /// Clip the physical pane to the owner and publish the worker's presentation.
    pub(crate) fn update(&self, window: &WebviewWindow) -> io::Result<Value> {
        if self.owner.as_deref() != Some(window.label()) {
            return Err(io::Error::other(
                "The CEF Browser pane belongs to another window",
            ));
        }
        let size = window.inner_size().map_err(io::Error::other)?;
        let rect = clipped(
            self.bounds,
            [
                size.width.min(i32::MAX as u32) as i32,
                size.height.min(i32::MAX as u32) as i32,
            ],
        );
        let visible = self.present
            && rect.is_some()
            && window.is_visible().map_err(io::Error::other)?
            && !window.is_minimized().map_err(io::Error::other)?;
        if let Some(attachment) = &self.attachment {
            attachment.check_owner()?;
            if visible {
                attachment.position(rect.expect("visible requires a nonempty rectangle"))?;
            } else {
                attachment.hide()?;
            }
        }
        Ok(self.presentation(visible && self.attachment.is_some(), rect))
    }

    /// Hide immediately when the Browser pane or its owning session is withdrawn.
    pub(crate) fn hide(&mut self) -> io::Result<Value> {
        self.bounds = None;
        self.present = false;
        if let Some(attachment) = &self.attachment {
            attachment.hide()?;
        }
        Ok(self.presentation(false, None))
    }

    /// Release only the surface belonging to the worker that exited.
    pub(crate) fn detached(&mut self, worker_pid: u32) {
        if self
            .attachment
            .as_ref()
            .is_some_and(|attached| attached.pid == worker_pid)
        {
            self.attachment = None;
        }
    }

    /// Route keyboard focus only to the visible attached Browser window.
    pub(crate) fn focus(&self) -> io::Result<()> {
        use windows::Win32::UI::{
            Input::KeyboardAndMouse::{GetFocus, SetFocus},
            WindowsAndMessaging::{IsChild, IsWindowVisible},
        };
        let attached = self
            .attachment
            .as_ref()
            .ok_or_else(|| io::Error::other("The CEF Browser has no attached surface"))?;
        attached.check_owner()?;
        if !unsafe { IsWindowVisible(attached.clip.0) }.as_bool() {
            return Err(io::Error::other(
                "Show the CEF Browser pane before focusing it",
            ));
        }
        // SetFocus can return NULL when no window previously held keyboard focus.
        let result = unsafe { SetFocus(Some(attached.child)) };
        let focused = unsafe { GetFocus() };
        if focused == attached.child || unsafe { IsChild(attached.child, focused) }.as_bool() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "Windows did not focus the CEF Browser pane: {result:?}"
            )))
        }
    }

    fn presentation(&self, visible: bool, rect: Option<[i32; 4]>) -> Value {
        let [_, _, width, height] = rect.unwrap_or_default();
        json!({"visible":visible,"present":self.present,"width":width,"height":height,
            "windowKey":self.window_key})
    }
}

fn parent_handle(window: &WebviewWindow) -> io::Result<HWND> {
    window
        .hwnd()
        .map(|handle| HWND(handle.0))
        .map_err(io::Error::other)
}

fn parse_handle(handle: &str) -> io::Result<HWND> {
    if handle.is_empty()
        || handle.len() > std::mem::size_of::<usize>() * 2
        || !handle.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(io::Error::other("Invalid CEF Browser window handle"));
    }
    usize::from_str_radix(handle, 16)
        .ok()
        .filter(|value| *value != 0)
        .map(|value| HWND(value as _))
        .ok_or_else(|| io::Error::other("Invalid CEF Browser window handle"))
}

fn clipped(bounds: Option<[i32; 4]>, client: [i32; 2]) -> Option<[i32; 4]> {
    let [x, y, width, height] = bounds?;
    let left = x.clamp(0, client[0]);
    let top = y.clamp(0, client[1]);
    let right = x.saturating_add(width).clamp(left, client[0]);
    let bottom = y.saturating_add(height).clamp(top, client[1]);
    (right > left && bottom > top).then_some([left, top, right - left, bottom - top])
}

struct Attachment {
    child: HWND,
    clip: Clip,
    pid: u32,
    original_parent: Option<HWND>,
    original_style: isize,
}

impl Attachment {
    fn attach(parent: HWND, child: HWND, pid: u32) -> io::Result<Self> {
        use windows::Win32::UI::{
            HiDpi::{
                AreDpiAwarenessContextsEqual, GetWindowDpiAwarenessContext,
                GetWindowDpiHostingBehavior, DPI_HOSTING_BEHAVIOR_MIXED,
            },
            WindowsAndMessaging::{
                GetWindowLongPtrW, SetWindowLongPtrW, SWP_FRAMECHANGED, WS_CAPTION, WS_CHILD,
                WS_POPUP, WS_THICKFRAME,
            },
        };
        if child == parent || pid == 0 || pid == std::process::id() {
            return Err(io::Error::other("Invalid CEF Browser process identity"));
        }
        check_owner(child, pid)?;
        let clip = Clip::new(parent)?;
        unsafe {
            if !AreDpiAwarenessContextsEqual(
                GetWindowDpiAwarenessContext(child),
                GetWindowDpiAwarenessContext(clip.0),
            )
            .as_bool()
                && GetWindowDpiHostingBehavior(clip.0) != DPI_HOSTING_BEHAVIOR_MIXED
            {
                return Err(io::Error::other(
                    "CEF and Desktop have incompatible DPI awareness",
                ));
            }
            let original_style = GetWindowLongPtrW(child, GWL_STYLE);
            let original_parent = GetParent(child).ok();
            let attached = Self {
                child,
                clip,
                pid,
                original_parent,
                original_style,
            };
            SetLastError(ERROR_SUCCESS);
            if SetWindowLongPtrW(
                child,
                GWL_STYLE,
                (original_style & !((WS_POPUP | WS_CAPTION | WS_THICKFRAME).0 as isize))
                    | WS_CHILD.0 as isize,
            ) == 0
                && GetLastError() != ERROR_SUCCESS
            {
                return Err(io::Error::last_os_error());
            }
            // SetParent may return NULL after successfully parenting a top-level window.
            let result = SetParent(child, Some(attached.clip.0));
            if GetParent(child) != Ok(attached.clip.0) {
                return Err(io::Error::other(format!(
                    "Windows did not attach CEF: {result:?}"
                )));
            }
            SetWindowPos(
                child,
                None,
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
            )
            .map_err(io::Error::other)?;
            Ok(attached)
        }
    }

    fn check_owner(&self) -> io::Result<()> {
        check_owner(self.child, self.pid)
    }

    fn hide(&self) -> io::Result<()> {
        unsafe {
            SetWindowPos(
                self.clip.0,
                None,
                0,
                0,
                0,
                0,
                SWP_HIDEWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
            )
        }
        .map_err(io::Error::other)
    }

    fn position(&self, [x, y, width, height]: [i32; 4]) -> io::Result<()> {
        let [left, top, right, bottom] = client_insets(self.child)?;
        unsafe {
            SetWindowPos(
                self.child,
                Some(HWND_TOP),
                -left,
                -top,
                width.saturating_add(left + right),
                height.saturating_add(top + bottom),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
            .map_err(io::Error::other)?;
            SetWindowPos(
                self.clip.0,
                Some(HWND_TOP),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
            .map_err(io::Error::other)
        }
    }
}

impl Drop for Attachment {
    fn drop(&mut self) {
        use windows::Win32::UI::WindowsAndMessaging::{SetWindowLongPtrW, ShowWindow, SW_HIDE};
        if self.check_owner().is_ok() {
            let parent = self
                .original_parent
                .filter(|parent| unsafe { IsWindow(Some(*parent)) }.as_bool());
            unsafe {
                let _ = ShowWindow(self.child, SW_HIDE);
                let _ = SetParent(self.child, parent);
                SetWindowLongPtrW(self.child, GWL_STYLE, self.original_style);
            }
        }
    }
}

fn check_owner(child: HWND, pid: u32) -> io::Result<()> {
    let mut actual_pid = 0;
    if !unsafe { IsWindow(Some(child)) }.as_bool()
        || unsafe { GetWindowThreadProcessId(child, Some(&mut actual_pid)) } == 0
        || actual_pid != pid
    {
        return Err(io::Error::other(
            "CEF surface is not owned by the contained worker",
        ));
    }
    Ok(())
}

struct Clip(HWND);

impl Clip {
    fn new(parent: HWND) -> io::Result<Self> {
        use windows::{
            core::w,
            Win32::UI::{
                Shell::SetWindowSubclass,
                WindowsAndMessaging::{
                    CreateWindowExW, WINDOW_EX_STYLE, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
                },
            },
        };
        let _dpi = MixedDpiHosting::enter()?;
        let clip = Self(
            unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("Static"),
                    w!(""),
                    WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                    0,
                    0,
                    0,
                    0,
                    Some(parent),
                    None,
                    None,
                    None,
                )
            }
            .map_err(io::Error::other)?,
        );
        if !unsafe { SetWindowSubclass(clip.0, Some(focus_browser_on_click), 0, 0) }.as_bool() {
            return Err(io::Error::last_os_error());
        }
        Ok(clip)
    }
}

impl Drop for Clip {
    fn drop(&mut self) {
        // The worker may have exited and Windows may already have removed the pane.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.0) };
    }
}

unsafe extern "system" fn focus_browser_on_click(
    clip: HWND,
    message: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
    _: usize,
    _: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::{
        Input::KeyboardAndMouse::{GetFocus, SetFocus},
        Shell::{DefSubclassProc, RemoveWindowSubclass},
        WindowsAndMessaging::{
            GetWindow, IsChild, GW_CHILD, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_NCDESTROY,
            WM_PARENTNOTIFY, WM_POINTERDOWN, WM_RBUTTONDOWN, WM_XBUTTONDOWN,
        },
    };
    if message == WM_NCDESTROY {
        let _ = unsafe { RemoveWindowSubclass(clip, Some(focus_browser_on_click), 0) };
    } else if message == WM_PARENTNOTIFY
        && matches!(
            wparam.0 as u32 & 0xffff,
            WM_LBUTTONDOWN | WM_MBUTTONDOWN | WM_RBUTTONDOWN | WM_XBUTTONDOWN | WM_POINTERDOWN
        )
    {
        if let Ok(child) = unsafe { GetWindow(clip, GW_CHILD) } {
            let focused = unsafe { GetFocus() };
            if focused != child && !unsafe { IsChild(child, focused) }.as_bool() {
                let _ = unsafe { SetFocus(Some(child)) };
            }
        }
    }
    unsafe { DefSubclassProc(clip, message, wparam, lparam) }
}

fn client_insets(window: HWND) -> io::Result<[i32; 4]> {
    use windows::Win32::{
        Foundation::{POINT, RECT},
        Graphics::Gdi::ClientToScreen,
        UI::WindowsAndMessaging::{GetClientRect, GetWindowRect},
    };
    let (mut outer, mut client, mut origin) = (RECT::default(), RECT::default(), POINT::default());
    unsafe {
        GetWindowRect(window, &mut outer).map_err(io::Error::other)?;
        GetClientRect(window, &mut client).map_err(io::Error::other)?;
        if !ClientToScreen(window, &mut origin).as_bool() {
            return Err(io::Error::last_os_error());
        }
    }
    Ok([
        origin.x - outer.left,
        origin.y - outer.top,
        outer.right - origin.x - client.right,
        outer.bottom - origin.y - client.bottom,
    ]
    .map(|inset| inset.clamp(0, 128)))
}

struct MixedDpiHosting(windows::Win32::UI::HiDpi::DPI_HOSTING_BEHAVIOR);

impl MixedDpiHosting {
    fn enter() -> io::Result<Self> {
        use windows::Win32::UI::HiDpi::{
            SetThreadDpiHostingBehavior, DPI_HOSTING_BEHAVIOR_INVALID, DPI_HOSTING_BEHAVIOR_MIXED,
        };
        let previous = unsafe { SetThreadDpiHostingBehavior(DPI_HOSTING_BEHAVIOR_MIXED) };
        if previous == DPI_HOSTING_BEHAVIOR_INVALID {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(previous))
    }
}

impl Drop for MixedDpiHosting {
    fn drop(&mut self) {
        unsafe { windows::Win32::UI::HiDpi::SetThreadDpiHostingBehavior(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_or_outside_panes_do_not_leave_visible_pixel_regions() {
        assert_eq!(clipped(None, [800, 600]), None);
        assert_eq!(clipped(Some([800, 0, 100, 100]), [800, 600]), None);
        assert_eq!(clipped(Some([-100, -200, 90, 190]), [800, 600]), None);
        assert_eq!(clipped(Some([100, 100, 0, 20]), [800, 600]), None);
        assert_eq!(clipped(Some([100, 100, 200, 200]), [0, 0]), None);
    }

    #[test]
    fn crops_panel_edges_and_large_coordinates_to_the_parent_client() {
        assert_eq!(
            clipped(Some([-20, -30, 300, 300]), [800, 600]),
            Some([0, 0, 280, 270])
        );
        assert_eq!(
            clipped(Some([700, 500, 300, 300]), [800, 600]),
            Some([700, 500, 100, 100])
        );
        assert_eq!(
            clipped(Some([1, 1, i32::MAX, i32::MAX]), [800, 600]),
            Some([1, 1, 799, 599])
        );
    }

    #[test]
    fn malformed_or_zero_worker_window_handles_are_rejected() {
        for handle in [
            "",
            "0",
            "-1",
            "+1",
            "0x123",
            " 123",
            "123 ",
            "12g",
            "12345678901234567",
        ] {
            assert!(parse_handle(handle).is_err(), "{handle}");
        }
        assert_eq!(parse_handle("1aF").unwrap().0 as usize, 0x1af);
        assert!(check_owner(HWND(std::ptr::null_mut()), 1).is_err());
    }
}
