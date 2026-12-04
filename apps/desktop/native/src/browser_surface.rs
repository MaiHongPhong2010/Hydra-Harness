use serde_json::{Value, json};
use std::io;
use tao::window::Window;

/// Tracks the panel rectangle even before the browser's child window exists.
#[derive(Default)]
pub(crate) struct BrowserSurface {
    bounds: Bounds,
    #[cfg(windows)]
    child: Option<windows::Win32::Foundation::HWND>,
    #[cfg(windows)]
    clip: Option<BrowserClip>,
    pid: Option<u32>,
}

#[derive(Default)]
struct Bounds {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    visible: bool,
    present: bool,
}

impl BrowserSurface {
    pub(crate) fn clear_bounds(&mut self) {
        self.bounds = Bounds::default();
    }

    pub(crate) fn move_to(&mut self, window: &Window) -> io::Result<()> {
        #[cfg(windows)]
        if let Some(clip) = &self.clip {
            use tao::platform::windows::WindowExtWindows;
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::{GetParent, SetParent};
            let parent = HWND(window.hwnd() as _);
            self.position_window(0, 0, 0, 0, false)?;
            unsafe { SetParent(clip.0, Some(parent)) }.map_err(io::Error::other)?;
            if unsafe { GetParent(clip.0) } != Ok(parent) {
                return Err(io::Error::other(
                    "Windows did not transfer the Browser panel",
                ));
            }
        }
        #[cfg(not(windows))]
        let _ = window;
        Ok(())
    }

    pub(crate) fn assign(&mut self, value: &Value) -> io::Result<()> {
        let scale = value["deviceScale"]
            .as_f64()
            .filter(|scale| (0.25..=8.0).contains(scale))
            .ok_or_else(|| io::Error::other("Invalid Browser panel scale"))?;
        let coordinate = |key: &str| -> i32 {
            (value[key].as_f64().unwrap_or(0.0).clamp(0.0, 65_536.0) * scale).round() as i32
        };
        self.bounds = Bounds {
            x: coordinate("x"),
            y: coordinate("y"),
            width: coordinate("width"),
            height: coordinate("height"),
            visible: value["visible"] == true,
            present: value["present"] != false,
        };
        Ok(())
    }

    pub(crate) fn attach(&mut self, parent: &Window, message: &Value) -> io::Result<()> {
        let pid = message["pid"]
            .as_u64()
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|pid| *pid != 0)
            .ok_or_else(|| io::Error::other("Invalid controlled browser PID"))?;
        self.attach_window(parent, message, pid)?;
        self.pid = Some(pid);
        Ok(())
    }

    pub(crate) fn detached(&mut self, message: &Value) {
        if self.pid.is_some() && message["pid"].as_u64() == self.pid.map(u64::from) {
            self.pid = None;
            #[cfg(windows)]
            {
                self.child = None;
                self.clip = None;
            }
        }
    }

    pub(crate) fn update(&self, parent: &Window) -> io::Result<Value> {
        let size = parent.inner_size();
        let right = i32::try_from(size.width).unwrap_or(i32::MAX);
        let bottom = i32::try_from(size.height).unwrap_or(i32::MAX);
        let x = self.bounds.x.min(right);
        let y = self.bounds.y.min(bottom);
        let width = self.bounds.width.min(right - x);
        let height = self.bounds.height.min(bottom - y);
        let visible = self.bounds.visible && width > 0 && height > 0;
        self.position_window(x, y, width, height, visible)?;
        Ok(json!({"visible":visible,"present":self.bounds.present,"width":width,"height":height}))
    }

    #[cfg(windows)]
    pub(crate) fn smoke_state(&self) -> io::Result<Value> {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsWindowVisible};
        let child = self
            .child
            .ok_or_else(|| io::Error::other("The Browser panel has no attached surface"))?;
        let mut rect = RECT::default();
        unsafe { GetClientRect(child, &mut rect) }.map_err(io::Error::other)?;
        let visible = unsafe { IsWindowVisible(child) }.as_bool();
        Ok(
            json!({"width":rect.right,"height":rect.bottom,"visible":visible,"pid":self.pid,
            "requested":{"x":self.bounds.x,"y":self.bounds.y,"width":self.bounds.width,"height":self.bounds.height,"visible":self.bounds.visible,"present":self.bounds.present}}),
        )
    }

    #[cfg(not(windows))]
    pub(crate) fn smoke_state(&self) -> io::Result<Value> {
        Err(io::Error::other("Browser surface smoke requires Windows"))
    }

    #[cfg(windows)]
    pub(crate) fn smoke_pointer(&self) -> io::Result<Value> {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::UI::WindowsAndMessaging::{
            GA_ROOT, GetAncestor, GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId,
        };
        let mut point = POINT::default();
        unsafe { GetCursorPos(&mut point) }.map_err(io::Error::other)?;
        let foreground = unsafe { GetAncestor(GetForegroundWindow(), GA_ROOT) };
        let mut foreground_pid = 0;
        unsafe { GetWindowThreadProcessId(foreground, Some(&mut foreground_pid)) };
        Ok(json!({"x":point.x,"y":point.y,"foreground":(foreground.0 as usize).to_string(),
            "foregroundPid":foreground_pid,"desktopPid":std::process::id(),"browserPid":self.pid}))
    }

    #[cfg(not(windows))]
    pub(crate) fn smoke_pointer(&self) -> io::Result<Value> {
        Err(io::Error::other("Browser pointer smoke requires Windows"))
    }

    #[cfg(windows)]
    pub(crate) fn smoke_keyboard(&self, click: bool) -> io::Result<()> {
        use std::mem::size_of;
        use windows::Win32::Foundation::{POINT, RECT};
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            GetFocus, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
            KEYEVENTF_KEYUP, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
            MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput, VK_A, VK_B, VK_BACK, VK_C,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            GA_ROOT, GetAncestor, GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowRect, SetCursorPos,
            IsChild, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
            WindowFromPoint,
        };

        let child = self
            .child
            .ok_or_else(|| io::Error::other("Browser surface is absent"))?;
        let root = unsafe { GetAncestor(child, GA_ROOT) };
        let input_size = size_of::<INPUT>() as i32;
        let sent = if click {
            let mut rect = RECT::default();
            unsafe { GetWindowRect(child, &mut rect) }.map_err(io::Error::other)?;
            // The fixture's input spans the middle of the page below the Browser toolbar.
            let point = POINT {
                x: (rect.left + rect.right) / 2,
                y: rect.top + (rect.bottom - rect.top) * 3 / 5,
            };
            let hit = unsafe { WindowFromPoint(point) };
            if hit != child && !unsafe { IsChild(child, hit) }.as_bool() {
                return Err(io::Error::other("The Browser keyboard fixture is covered"));
            }
            let mut cursor = POINT::default();
            unsafe { GetCursorPos(&mut cursor) }.map_err(io::Error::other)?;
            let mouse = |mouse: MOUSEINPUT| INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 { mi: mouse },
            };
            let left = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
            let top = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
            let width = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
            let height = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };
            if width <= 1 || height <= 1 {
                return Err(io::Error::other("The test desktop cannot receive a pointer click"));
            }
            let move_to = |point: POINT| mouse(MOUSEINPUT {
                dx: ((i64::from(point.x - left) * 65_535) / i64::from(width - 1)) as i32,
                dy: ((i64::from(point.y - top) * 65_535) / i64::from(height - 1)) as i32,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                ..Default::default()
            });
            let input = [move_to(point), mouse(MOUSEINPUT { dwFlags: MOUSEEVENTF_LEFTDOWN, ..Default::default() }),
                mouse(MOUSEINPUT { dwFlags: MOUSEEVENTF_LEFTUP, ..Default::default() })];
            let sent = (unsafe { SendInput(&input, input_size) }) == input.len() as u32;
            if sent {
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    let mut now = POINT::default();
                    if unsafe { GetCursorPos(&mut now) }.is_ok() && now.x == point.x && now.y == point.y {
                        let _ = unsafe { SetCursorPos(cursor.x, cursor.y) };
                    }
                });
            }
            sent
        } else {
            let focus = unsafe { GetFocus() };
            if unsafe { GetForegroundWindow() } != root
                || (focus != child && !unsafe { IsChild(child, focus) }.as_bool())
            {
                return Err(io::Error::other(
                    "Windows keyboard focus did not reach the Browser",
                ));
            }
            let keys = [VK_A, VK_B, VK_C, VK_BACK].map(|key| {
                [KEYBD_EVENT_FLAGS::default(), KEYEVENTF_KEYUP].map(|flags| INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: key,
                            dwFlags: flags,
                            ..Default::default()
                        },
                    },
                })
            });
            let keys = keys.as_flattened();
            (unsafe { SendInput(keys, input_size) }) == keys.len() as u32
        };
        if !sent {
            return Err(io::Error::other(
                "Windows did not send the Browser smoke input",
            ));
        }
        Ok(())
    }

    #[cfg(not(windows))]
    pub(crate) fn smoke_keyboard(&self, _click: bool) -> io::Result<()> {
        Err(io::Error::other("Browser keyboard smoke requires Windows"))
    }

    #[cfg(windows)]
    fn attach_window(&mut self, parent: &Window, message: &Value, pid: u32) -> io::Result<()> {
        use tao::platform::windows::WindowExtWindows;
        use windows::Win32::Foundation::{ERROR_SUCCESS, GetLastError, HWND, SetLastError};
        use windows::Win32::UI::HiDpi::{
            AreDpiAwarenessContextsEqual, DPI_HOSTING_BEHAVIOR_MIXED, GetWindowDpiAwarenessContext,
            GetWindowDpiHostingBehavior,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            GWL_STYLE, GetParent, GetWindowLongPtrW, GetWindowThreadProcessId, SWP_FRAMECHANGED,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetParent, SetWindowLongPtrW,
            SetWindowPos, WS_CAPTION, WS_CHILD, WS_POPUP, WS_THICKFRAME,
        };

        let handle = message["handle"]
            .as_str()
            .and_then(|handle| usize::from_str_radix(handle, 16).ok())
            .filter(|handle| *handle != 0)
            .ok_or_else(|| io::Error::other("Invalid controlled browser window handle"))?;
        let child = HWND(handle as _);
        let application = HWND(parent.hwnd() as _);
        unsafe {
            let mut actual_pid = 0;
            if GetWindowThreadProcessId(child, Some(&mut actual_pid)) == 0
                || actual_pid != pid
                || child == application
            {
                return Err(io::Error::other(
                    "Browser surface is not owned by the launched browser process",
                ));
            }
            let clip = BrowserClip::new(application)?;
            let parent = clip.0;
            if !AreDpiAwarenessContextsEqual(
                GetWindowDpiAwarenessContext(child),
                GetWindowDpiAwarenessContext(parent),
            )
            .as_bool()
                && GetWindowDpiHostingBehavior(parent) != DPI_HOSTING_BEHAVIOR_MIXED
            {
                return Err(io::Error::other(
                    "Browser and Desktop windows have different DPI awareness",
                ));
            }
            let style = GetWindowLongPtrW(child, GWL_STYLE);
            SetLastError(ERROR_SUCCESS);
            if SetWindowLongPtrW(
                child,
                GWL_STYLE,
                (style & !((WS_POPUP | WS_CAPTION | WS_THICKFRAME).0 as isize))
                    | WS_CHILD.0 as isize,
            ) == 0
                && GetLastError() != ERROR_SUCCESS
            {
                return Err(io::Error::last_os_error());
            }
            // SetParent can return NULL on success when the window was top-level.
            let result = SetParent(child, Some(parent));
            if GetParent(child) != Ok(parent) {
                let _ = SetWindowLongPtrW(child, GWL_STYLE, style);
                return Err(io::Error::other(format!(
                    "Windows did not attach the Browser panel: {result:?}"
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
            self.clip = Some(clip);
        }
        self.child = Some(child);
        Ok(())
    }

    #[cfg(windows)]
    fn position_window(
        &self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        visible: bool,
    ) -> io::Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::{
            HWND_TOP, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
            SWP_SHOWWINDOW, SetWindowPos,
        };
        if let (Some(child), Some(clip)) = (self.child, &self.clip) {
            unsafe {
                if visible {
                    let frame = client_insets(child)?;
                    SetWindowPos(
                        child,
                        Some(HWND_TOP),
                        -frame[0],
                        -frame[1],
                        width + frame[0] + frame[2],
                        height + frame[1] + frame[3],
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    )
                    .map_err(io::Error::other)?;
                    SetWindowPos(
                        clip.0,
                        Some(HWND_TOP),
                        x,
                        y,
                        width,
                        height,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    )
                } else {
                    SetWindowPos(
                        clip.0,
                        None,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOACTIVATE | SWP_HIDEWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
                    )
                }
            }
            .map_err(io::Error::other)?;
        }
        Ok(())
    }

    #[cfg(not(windows))]
    fn attach_window(&self, _parent: &Window, _message: &Value, _pid: u32) -> io::Result<()> {
        Err(io::Error::other("The Rust Browser panel requires Windows"))
    }

    #[cfg(not(windows))]
    fn position_window(&self, _: i32, _: i32, _: i32, _: i32, _: bool) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
struct BrowserClip(windows::Win32::Foundation::HWND);

#[cfg(windows)]
impl BrowserClip {
    fn new(parent: windows::Win32::Foundation::HWND) -> io::Result<Self> {
        use windows::Win32::UI::Shell::SetWindowSubclass;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, WINDOW_EX_STYLE, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
        };
        use windows::core::w;
        let _mixed = MixedDpiHosting::enter()?;
        let clip = unsafe {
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
        .map(Self)
        .map_err(io::Error::other)?;
        if !unsafe { SetWindowSubclass(clip.0, Some(focus_browser_on_click), 0, 0) }.as_bool() {
            return Err(io::Error::last_os_error());
        }
        Ok(clip)
    }
}

#[cfg(windows)]
unsafe extern "system" fn focus_browser_on_click(
    clip: windows::Win32::Foundation::HWND,
    message: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
    _: usize,
    _: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        GW_CHILD, GetWindow, IsChild, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_NCDESTROY,
        WM_PARENTNOTIFY, WM_POINTERDOWN, WM_RBUTTONDOWN, WM_XBUTTONDOWN,
    };
    if message == WM_NCDESTROY {
        let _ = unsafe { RemoveWindowSubclass(clip, Some(focus_browser_on_click), 0) };
    } else if message == WM_PARENTNOTIFY
        && matches!(
            wparam.0 as u32 & 0xffff,
            WM_LBUTTONDOWN | WM_MBUTTONDOWN | WM_RBUTTONDOWN | WM_XBUTTONDOWN | WM_POINTERDOWN
        )
        && let Ok(child) = unsafe { GetWindow(clip, GW_CHILD) }
    {
        // A click can focus an Electron field while Windows still routes keys to WebView2.
        let focus = unsafe { GetFocus() };
        if focus != child && !unsafe { IsChild(child, focus) }.as_bool() {
            let _ = unsafe { SetFocus(Some(child)) };
        }
    }
    unsafe { DefSubclassProc(clip, message, wparam, lparam) }
}

#[cfg(windows)]
impl Drop for BrowserClip {
    fn drop(&mut self) {
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.0) };
    }
}

/// Electron can reserve non-client pixels even for its child window. Fill the clipping window with the client area.
#[cfg(windows)]
fn client_insets(window: windows::Win32::Foundation::HWND) -> io::Result<[i32; 4]> {
    use windows::Win32::Foundation::{POINT, RECT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect};
    let mut outer = RECT::default();
    let mut client = RECT::default();
    let mut origin = POINT::default();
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

#[cfg(windows)]
pub(crate) struct MixedDpiHosting(windows::Win32::UI::HiDpi::DPI_HOSTING_BEHAVIOR);

#[cfg(windows)]
impl MixedDpiHosting {
    pub(crate) fn enter() -> io::Result<Self> {
        use windows::Win32::UI::HiDpi::{
            DPI_HOSTING_BEHAVIOR_INVALID, DPI_HOSTING_BEHAVIOR_MIXED, SetThreadDpiHostingBehavior,
        };
        let previous = unsafe { SetThreadDpiHostingBehavior(DPI_HOSTING_BEHAVIOR_MIXED) };
        if previous == DPI_HOSTING_BEHAVIOR_INVALID {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(previous))
    }
}

#[cfg(windows)]
impl Drop for MixedDpiHosting {
    fn drop(&mut self) {
        unsafe { windows::Win32::UI::HiDpi::SetThreadDpiHostingBehavior(self.0) };
    }
}
