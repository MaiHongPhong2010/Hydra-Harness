//! Browser protocol tasks enter WebView2 without holding Tao's event handler.
use std::{
    cell::RefCell,
    collections::VecDeque,
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::{null, null_mut},
};
use tauri::AppHandle;
use windows::core::w;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, HWND_MESSAGE, PostMessageW, WM_APP, WM_NCDESTROY,
        },
    },
};

const RUN_TASK: u32 = WM_APP + 1;
const SUBCLASS: usize = 1;
type Task = Box<dyn FnOnce()>;

struct Queue {
    app: AppHandle,
    window: HWND,
    tasks: VecDeque<Task>,
}

thread_local! {
    static QUEUE: RefCell<Option<Queue>> = const { RefCell::new(None) };
}

pub(super) fn initialize(app: &AppHandle) -> io::Result<()> {
    QUEUE.with_borrow_mut(|queue| {
        if queue.is_some() {
            return Err(io::Error::other(
                "The Browser dispatcher is already running",
            ));
        }
        let window = unsafe {
            CreateWindowExW(
                0,
                w!("STATIC").as_ptr(),
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                null_mut(),
                null(),
            )
        };
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }
        if unsafe { SetWindowSubclass(window, Some(process_message), SUBCLASS, 0) } == 0 {
            unsafe { DestroyWindow(window) };
            return Err(io::Error::other("Could not attach the Browser dispatcher"));
        }
        *queue = Some(Queue {
            app: app.clone(),
            window,
            tasks: VecDeque::new(),
        });
        Ok(())
    })
}

pub(super) fn post(task: impl FnOnce() + 'static) -> io::Result<()> {
    QUEUE.with_borrow_mut(|queue| {
        let queue = queue
            .as_mut()
            .ok_or_else(|| io::Error::other("The Browser dispatcher is closed"))?;
        queue.tasks.push_back(Box::new(task));
        if unsafe { PostMessageW(queue.window, RUN_TASK, 0, 0) } == 0 {
            let error = io::Error::last_os_error();
            let _ = queue.tasks.pop_back();
            return Err(error);
        }
        Ok(())
    })
}

pub(super) fn close() {
    if let Some(queue) = QUEUE.with_borrow_mut(Option::take) {
        unsafe { DestroyWindow(queue.window) };
    }
}

unsafe extern "system" fn process_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    subclass: usize,
    _data: usize,
) -> LRESULT {
    if message == RUN_TASK {
        let task =
            QUEUE.with_borrow_mut(|queue| queue.as_mut().and_then(|queue| queue.tasks.pop_front()));
        if let Some(task) = task {
            if catch_unwind(AssertUnwindSafe(task)).is_err() {
                eprintln!("hydra desktop: a Browser dispatcher task panicked");
                let app = QUEUE.with_borrow(|queue| queue.as_ref().map(|queue| queue.app.clone()));
                if let Some(app) = app {
                    app.exit(1);
                }
            }
        }
        return 0;
    }
    if message == WM_NCDESTROY {
        unsafe { RemoveWindowSubclass(window, Some(process_message), subclass) };
    }
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
}
