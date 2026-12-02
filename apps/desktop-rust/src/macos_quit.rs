//! Route native AppKit quit requests through Hydra's per-window close policy.

use dispatch2::DispatchQueue;
use objc2::{
    ffi,
    runtime::{AnyObject, Imp, Sel},
    sel, MainThreadMarker, ProtocolType,
};
use objc2_app_kit::{NSApplication, NSApplicationDelegate, NSApplicationTerminateReply};
use std::cell::RefCell;
use tauri::{AppHandle, Wry};

thread_local! {
    static APP: RefCell<Option<(AppHandle<Wry>, bool)>> = const { RefCell::new(None) };
}

pub fn install(app: &AppHandle<Wry>, smoke: bool) -> Result<(), &'static str> {
    let main =
        MainThreadMarker::new().ok_or("AppKit quit registration requires the main thread")?;
    let application = NSApplication::sharedApplication(main);
    let delegate = application
        .delegate()
        .ok_or("Tao did not install an AppKit delegate")?;
    let object: &AnyObject = delegate.as_ref();
    let class = object.class();
    let selector = sel!(applicationShouldTerminate:);
    if class.responds_to(selector) {
        return Err("the AppKit delegate already has quit handling");
    }
    let protocol = <dyn NSApplicationDelegate>::protocol()
        .ok_or("AppKit did not report the application delegate protocol")?;
    // The optional protocol method supplies the ABI encoding on both macOS architectures.
    let description = unsafe {
        ffi::protocol_getMethodDescription(protocol, selector, false.into(), true.into())
    };
    if description.types.is_null() {
        return Err("AppKit did not report the quit callback signature");
    }
    let callback: extern "C-unwind" fn(
        &AnyObject,
        Sel,
        &NSApplication,
    ) -> NSApplicationTerminateReply = should_terminate;
    // Extend Tao's process-local delegate class without replacing any of its methods.
    let added = unsafe {
        let implementation: Imp = std::mem::transmute(callback);
        ffi::class_addMethod(
            std::ptr::from_ref(class).cast_mut(),
            selector,
            implementation,
            description.types,
        )
    };
    if !added.as_bool() {
        return Err("could not install the AppKit quit callback");
    }
    APP.with_borrow_mut(|state| *state = Some((app.clone(), smoke)));
    // AppKit can cache the selectors supported by its delegate.
    application.setDelegate(None);
    application.setDelegate(Some(&delegate));
    Ok(())
}

extern "C-unwind" fn should_terminate(
    _delegate: &AnyObject,
    _selector: Sel,
    _application: &NSApplication,
) -> NSApplicationTerminateReply {
    let Some((app, smoke)) = APP.with_borrow(Clone::clone) else {
        return NSApplicationTerminateReply::TerminateNow;
    };
    if smoke {
        println!("hydra desktop rust: AppKit quit reached the window close policy");
    }
    DispatchQueue::main().exec_async(move || crate::chrome::request_quit(&app, false));
    NSApplicationTerminateReply::TerminateCancel
}

pub fn smoke_quit(app: &AppHandle<Wry>) {
    let app = app.clone();
    DispatchQueue::main().exec_async(move || {
        if let Some(main) = MainThreadMarker::new() {
            NSApplication::sharedApplication(main).terminate(None);
        } else {
            app.exit(1);
        }
    });
}

pub fn clear() {
    APP.with_borrow_mut(|state| *state = None);
}
