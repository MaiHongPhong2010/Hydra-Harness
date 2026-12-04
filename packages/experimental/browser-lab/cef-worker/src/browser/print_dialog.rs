//! Cancels Hydra's Windows printer selector before the CEF UI thread shuts down.

use std::{
    ptr,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, WPARAM},
        Storage::Packaging::Appx::GetApplicationUserModelId,
        System::Threading::{GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        UI::WindowsAndMessaging::{
            EnumWindows, FindWindowExW, GA_ROOT, GW_OWNER, GetAncestor, GetClassNameW,
            GetShellWindow, GetWindow, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
            SC_CLOSE, WM_CLOSE, WM_SYSCOMMAND,
        },
    },
    w,
};

const PRINT_APP: &str = "Windows.PrintDialog_cw5n1h2txyewy!Microsoft.Windows.PrintDialog";
const DISMISS_GRACE: Duration = Duration::from_millis(750);

#[derive(Clone, Copy, PartialEq, Eq)]
struct WindowId {
    handle: usize,
    pid: u32,
    thread: u32,
}

impl WindowId {
    fn read(window: HWND) -> Option<Self> {
        let mut pid = 0;
        let thread = unsafe { GetWindowThreadProcessId(window, &mut pid) };
        (thread != 0).then_some(Self {
            handle: window as usize,
            pid,
            thread,
        })
    }

    fn hwnd(self) -> HWND {
        self.handle as HWND
    }

    fn visible(self) -> bool {
        Self::read(self.hwnd()) == Some(self) && unsafe { IsWindowVisible(self.hwnd()) != 0 }
    }
}

#[derive(Default)]
struct ShellWindows {
    proxies: Vec<WindowId>,
    frames: Vec<WindowId>,
}

impl ShellWindows {
    fn visible() -> Self {
        unsafe extern "system" fn collect(window: HWND, data: LPARAM) -> i32 {
            if unsafe { IsWindowVisible(window) } == 0 {
                return 1;
            }
            let mut name = [0; 32];
            let length = unsafe { GetClassNameW(window, name.as_mut_ptr(), name.len() as i32) };
            if length <= 0 {
                return 1;
            }
            let name = &name[..length as usize];
            let windows = unsafe { &mut *(data as *mut ShellWindows) };
            let group = if name.iter().copied().eq("ProxyModalWindow".encode_utf16()) {
                &mut windows.proxies
            } else if name
                .iter()
                .copied()
                .eq("ApplicationFrameWindow".encode_utf16())
            {
                &mut windows.frames
            } else {
                return 1;
            };
            if let Some(id) = WindowId::read(window) {
                group.push(id);
            }
            1
        }
        let mut windows = Self::default();
        unsafe { EnumWindows(Some(collect), (&mut windows as *mut Self) as LPARAM) };
        windows
    }
}

struct PrintRequest {
    surface: WindowId,
    owner: WindowId,
    before: ShellWindows,
}

static REQUEST: Mutex<Option<PrintRequest>> = Mutex::new(None);

pub(super) fn observe_owner(surface: HWND) {
    remember_owner(surface, false);
}

pub(super) fn begin(surface: HWND) {
    remember_owner(surface, true);
}

fn remember_owner(surface: HWND, refresh: bool) {
    let Some(surface) = WindowId::read(surface) else {
        return;
    };
    let Some(owner) = WindowId::read(unsafe { GetAncestor(surface.hwnd(), GA_ROOT) }) else {
        return;
    };
    if !refresh && surface == owner {
        return;
    }
    let mut request = REQUEST.lock().expect("Print request");
    // A presentation update can arrive while a webpage's print dialog is opening.
    if refresh
        || request
            .as_ref()
            .is_none_or(|prior| prior.owner != owner || prior.surface != surface)
    {
        *request = Some(PrintRequest {
            surface,
            owner,
            before: ShellWindows::visible(),
        });
    }
}

fn only_new(windows: impl IntoIterator<Item = WindowId>, before: &[WindowId]) -> Option<WindowId> {
    let mut new = windows.into_iter().filter(|id| !before.contains(id));
    let first = new.next()?;
    new.next().is_none().then_some(first)
}

fn system_printer_frame(frame: WindowId) -> bool {
    let control = unsafe {
        FindWindowExW(
            frame.hwnd(),
            ptr::null_mut(),
            w!("Windows.UI.Core.CoreWindow"),
            ptr::null(),
        )
    };
    let Some(control) = WindowId::read(control) else {
        return false;
    };
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, control.pid) };
    if process.is_null() {
        return false;
    }
    let mut app = [0; 128];
    let mut length = app.len() as u32;
    let result = unsafe { GetApplicationUserModelId(process, &mut length, app.as_mut_ptr()) };
    unsafe { CloseHandle(process) };
    result == 0
        && app
            .iter()
            .copied()
            .take_while(|unit| *unit != 0)
            .eq(PRINT_APP.encode_utf16())
}

fn owned_selector(request: PrintRequest) -> Option<(WindowId, WindowId)> {
    if !request.owner.visible()
        || WindowId::read(request.surface.hwnd()) != Some(request.surface)
        || unsafe { GetAncestor(request.surface.hwnd(), GA_ROOT) } != request.owner.hwnd()
    {
        return None;
    }
    let shell = WindowId::read(unsafe { GetShellWindow() })?;
    let windows = ShellWindows::visible();
    // The shell gives the request an owned proxy and hosts the selector in a separate frame.
    // Competing new proxies or printer frames make this request ambiguous.
    let proxy = only_new(windows.proxies, &request.before.proxies)?;
    if proxy.pid != shell.pid
        || unsafe { GetWindow(proxy.hwnd(), GW_OWNER) } != request.owner.hwnd()
    {
        return None;
    }
    let frame = only_new(
        windows
            .frames
            .into_iter()
            .filter(|frame| frame.pid == proxy.pid && system_printer_frame(*frame)),
        &request.before.frames,
    )?;
    (frame.visible()
        && proxy.visible()
        && unsafe { GetWindow(proxy.hwnd(), GW_OWNER) } == request.owner.hwnd())
    .then_some((proxy, frame))
}

pub(super) fn cancel() {
    cancel_worker_dialogs();
    let request = REQUEST.lock().expect("Print request").take();
    let Some((proxy, frame)) = request.and_then(owned_selector) else {
        return;
    };
    if unsafe { PostMessageW(frame.hwnd(), WM_SYSCOMMAND, SC_CLOSE as WPARAM, 0) } == 0 {
        return;
    }
    let deadline = Instant::now() + DISMISS_GRACE;
    while proxy.visible() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
}

fn cancel_worker_dialogs() {
    unsafe extern "system" fn collect(window: HWND, data: LPARAM) -> i32 {
        let Some(id) = WindowId::read(window) else {
            return 1;
        };
        if id.pid != unsafe { GetCurrentProcessId() }
            || unsafe { GetWindow(window, GW_OWNER) }.is_null()
            || !id.visible()
        {
            return 1;
        }
        let mut class = [0; 8];
        let length = unsafe { GetClassNameW(window, class.as_mut_ptr(), class.len() as i32) };
        if length == 6
            && class[..6].iter().copied().eq("#32770".encode_utf16())
            && unsafe { PostMessageW(window, WM_CLOSE, 0, 0) } != 0
        {
            unsafe { &mut *(data as *mut Vec<WindowId>) }.push(id);
        }
        1
    }
    let mut dialogs = Vec::<WindowId>::new();
    unsafe {
        EnumWindows(
            Some(collect),
            (&mut dialogs as *mut Vec<WindowId>) as LPARAM,
        )
    };
    let deadline = Instant::now() + DISMISS_GRACE;
    while dialogs.iter().any(|id| id.visible()) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::{WindowId, only_new};

    #[test]
    fn excludes_existing_windows_and_rejects_competing_windows() {
        let first = WindowId {
            handle: 1,
            pid: 2,
            thread: 3,
        };
        let second = WindowId { handle: 4, ..first };
        let third = WindowId { handle: 5, ..first };
        assert!(only_new([first, second], &[first]) == Some(second));
        assert!(only_new([first, second, third], &[first]).is_none());
        assert!(only_new([first], &[first]).is_none());
    }
}
