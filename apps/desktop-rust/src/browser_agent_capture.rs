//! Render a hidden Agent controller outside its owner's client area during capture.
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller;
use windows::Win32::Foundation::BOOL;
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        GetParent, GetWindowLongPtrW, SetWindowPos, GWL_STYLE, SWP_HIDEWINDOW, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, WS_VISIBLE,
    },
};
use wry::{
    dpi::{Position, Size},
    WebView, WebViewExtWindows,
};

fn placement(width: i32, height: i32) -> Result<i32, String> {
    if width <= 0 || height <= 0 {
        return Err("Browser capture bounds are invalid".into());
    }
    width
        .checked_add(1)
        .and_then(i32::checked_neg)
        .ok_or("Browser capture bounds overflow".into())
}

struct HiddenCapture<'a> {
    view: &'a WebView,
    controller: ICoreWebView2Controller,
    child: HWND,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    child_visible: bool,
    restored: bool,
}

impl HiddenCapture<'_> {
    fn restore(&mut self) -> Result<(), String> {
        if self.restored {
            return Ok(());
        }
        let controller_hidden =
            unsafe { self.controller.SetIsVisible(false) }.map_err(|error| error.to_string());
        // Hide synchronously before restoring coordinates, including revoked captures.
        let child_hidden = unsafe {
            SetWindowPos(
                self.child,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE | SWP_NOSIZE | SWP_HIDEWINDOW,
            )
        };
        controller_hidden?;
        if child_hidden == 0
            || unsafe { GetWindowLongPtrW(self.child, GWL_STYLE) } & WS_VISIBLE as isize != 0
        {
            return Err("Could not hide the Browser capture surface".into());
        }
        let visibility = if self.child_visible {
            SWP_SHOWWINDOW
        } else {
            SWP_HIDEWINDOW
        };
        if unsafe {
            SetWindowPos(
                self.child,
                std::ptr::null_mut(),
                self.x,
                self.y,
                self.width,
                self.height,
                SWP_NOACTIVATE | SWP_NOZORDER | visibility,
            )
        } == 0
        {
            return Err("Could not restore Browser capture bounds".into());
        }
        let bounds = self.view.bounds().map_err(|error| error.to_string())?;
        if bounds.position != Position::Physical(wry::dpi::PhysicalPosition::new(self.x, self.y))
            || bounds.size
                != Size::Physical(wry::dpi::PhysicalSize::new(
                    self.width as u32,
                    self.height as u32,
                ))
            || (unsafe { GetWindowLongPtrW(self.child, GWL_STYLE) } & WS_VISIBLE as isize != 0)
                != self.child_visible
        {
            return Err("Browser capture bounds or visibility were not restored".into());
        }
        self.restored = true;
        Ok(())
    }
}

impl Drop for HiddenCapture<'_> {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            eprintln!("hydra desktop: Browser capture cleanup failed: {error}");
        }
    }
}

pub(super) fn with_rendering<T>(
    view: &WebView,
    owner: HWND,
    capture: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let controller = view.controller();
    let mut visible = BOOL::default();
    unsafe { controller.IsVisible(&mut visible) }.map_err(|error| error.to_string())?;
    if visible.as_bool() {
        return capture();
    }
    let child = view.hwnd().0;
    if unsafe { GetParent(child) } != owner {
        return Err("Browser capture window does not belong to this Desktop".into());
    }
    let bounds = view.bounds().map_err(|error| error.to_string())?;
    let (Position::Physical(position), Size::Physical(size)) = (bounds.position, bounds.size)
    else {
        return Err("Browser capture requires physical child bounds".into());
    };
    let width = i32::try_from(size.width).map_err(|_| "Browser capture width overflow")?;
    let height = i32::try_from(size.height).map_err(|_| "Browser capture height overflow")?;
    // The negative edge stays outside the client even if its owner is resized.
    let x = placement(width, height)?;
    let mut guard = HiddenCapture {
        view,
        controller,
        child,
        x: position.x,
        y: position.y,
        width,
        height,
        child_visible: unsafe { GetWindowLongPtrW(child, GWL_STYLE) } & WS_VISIBLE as isize != 0,
        restored: false,
    };
    // Wry's bounds setter queues an asynchronous move; capture requires ordered placement.
    if unsafe {
        SetWindowPos(
            child,
            std::ptr::null_mut(),
            x,
            0,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOZORDER,
        )
    } == 0
    {
        return Err("Could not position the Browser capture surface".into());
    }
    let moved = view.bounds().map_err(|error| error.to_string())?;
    if moved.position != Position::Physical(wry::dpi::PhysicalPosition::new(x, 0))
        || moved.size != bounds.size
    {
        return Err("Browser capture surface did not retain its offscreen bounds".into());
    }
    if unsafe {
        SetWindowPos(
            child,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        )
    } == 0
    {
        return Err("Could not show the Browser capture surface".into());
    }
    unsafe { guard.controller.SetIsVisible(true) }.map_err(|error| error.to_string())?;
    let result = capture();
    guard.restore()?;
    result
}

#[cfg(test)]
mod tests {
    use super::placement;

    #[test]
    fn places_the_whole_surface_beyond_the_owner_without_resizing() {
        assert_eq!(placement(800, 600).unwrap(), -801);
        assert_eq!(placement(1, 1).unwrap(), -2);
        assert!(placement(0, 600).is_err());
        assert!(placement(800, -1).is_err());
        assert!(placement(i32::MAX, 600).is_err());
        assert_eq!(placement(i32::MAX - 1, 1).unwrap(), -i32::MAX);
    }
}
