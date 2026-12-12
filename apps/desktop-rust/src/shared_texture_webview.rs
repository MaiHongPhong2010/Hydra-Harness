//! Apartment-bound wrappers for the WebView2 texture-stream experimental ABI.

use std::{
    cell::Cell,
    ffi::c_void,
    panic::{catch_unwind, AssertUnwindSafe},
    ptr,
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering},
};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment;
use windows::{
    core::{Error, IUnknown, IUnknown_Vtbl, Interface, Result, GUID, HRESULT, HSTRING, PCWSTR},
    Win32::Graphics::Direct3D11::ID3D11Device,
    Win32::Graphics::Direct3D11::ID3D11Texture2D,
};

const NO_MORE_ITEMS: HRESULT = HRESULT(0x80070103_u32 as i32);
const CLOSED: HRESULT = HRESULT(0x80000013_u32 as i32);
const START: GUID = GUID::from_u128(0x62d09330_00a9_41bf_a9ae_55aaef8b3c44);
const STOPPED: GUID = GUID::from_u128(0x4111102a_d19f_4438_af46_efc563b2b9cf);
const ERROR: GUID = GUID::from_u128(0x52cb8898_c711_401a_8f97_3646831ba72d);
const ADAPTER_CHANGED: GUID = GUID::from_u128(0x431721e0_0f18_4d7b_bd4d_e5b1522bb110);

// Vtable order and interface IIDs follow Microsoft.Web.WebView2 1.0.4438-prerelease
// WebView2Experimental.h. Every interface below inherits directly from IUnknown.
macro_rules! interface {
    ($name:ident, $vtable:ident, $iid:expr) => {
        #[repr(transparent)]
        #[derive(Clone)]
        struct $name(IUnknown);
        unsafe impl Interface for $name {
            type Vtable = $vtable;
            const IID: GUID = GUID::from_u128($iid);
        }
    };
}

interface!(
    Environment,
    EnvironmentVtbl,
    0x96c27a45_f142_4873_80ad_9d0cd899b2b9
);
interface!(
    NativeStream,
    StreamVtbl,
    0xafca8431_633f_4528_abfe_7fc3bedd8962
);
interface!(
    NativeTexture,
    TextureVtbl,
    0x0836f09c_34bd_47bf_914a_99fb56ae2d07
);

type AddHandler = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> HRESULT;
type RemoveHandler = unsafe extern "system" fn(*mut c_void, i64) -> HRESULT;

#[repr(C)]
struct EnvironmentVtbl {
    base: IUnknown_Vtbl,
    create_stream:
        unsafe extern "system" fn(*mut c_void, PCWSTR, *mut c_void, *mut *mut c_void) -> HRESULT,
    render_adapter: unsafe extern "system" fn(*mut c_void, *mut u64) -> HRESULT,
    add_adapter_changed: AddHandler,
    remove_adapter_changed: RemoveHandler,
}

#[repr(C)]
struct StreamVtbl {
    base: IUnknown_Vtbl,
    id: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> HRESULT,
    add_origin: unsafe extern "system" fn(*mut c_void, PCWSTR, i32) -> HRESULT,
    remove_origin: unsafe extern "system" fn(*mut c_void, PCWSTR) -> HRESULT,
    add_start: AddHandler,
    remove_start: RemoveHandler,
    add_stopped: AddHandler,
    remove_stopped: RemoveHandler,
    create: unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> HRESULT,
    available: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    close: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
    present: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
    stop: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    add_error: AddHandler,
    remove_error: RemoveHandler,
    set_device: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
    add_web_texture: AddHandler,
    remove_web_texture: RemoveHandler,
    add_web_stopped: AddHandler,
    remove_web_stopped: RemoveHandler,
}

#[repr(C)]
struct TextureVtbl {
    base: IUnknown_Vtbl,
    handle: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    resource: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    timestamp: unsafe extern "system" fn(*mut c_void, *mut u64) -> HRESULT,
    set_timestamp: unsafe extern "system" fn(*mut c_void, u64) -> HRESULT,
}

#[repr(C)]
struct HandlerVtbl {
    base: IUnknown_Vtbl,
    invoke: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> HRESULT,
}

#[repr(C)]
struct Handler {
    vtable: &'static HandlerVtbl,
    references: AtomicU32,
    iid: GUID,
    action: Box<dyn Fn()>,
}

impl Handler {
    fn new(iid: GUID, action: impl Fn() + 'static) -> IUnknown {
        let handler = Box::new(Self {
            vtable: &HANDLER,
            references: AtomicU32::new(1),
            iid,
            action: Box::new(action),
        });
        // The allocation starts with one COM reference, transferred to IUnknown.
        unsafe { IUnknown::from_raw(Box::into_raw(handler).cast()) }
    }
}

unsafe extern "system" fn query(
    this: *mut c_void,
    iid: *const GUID,
    output: *mut *mut c_void,
) -> HRESULT {
    if iid.is_null() || output.is_null() {
        return HRESULT(0x80004003_u32 as i32);
    }
    // COM supplies this live allocation and writable output for QueryInterface.
    unsafe {
        *output = ptr::null_mut();
        let handler = &*this.cast::<Handler>();
        if *iid != IUnknown::IID && *iid != handler.iid {
            return HRESULT(0x80004002_u32 as i32);
        }
        add_ref(this);
        *output = this;
    }
    HRESULT(0)
}

unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    // A COM reference keeps the allocation alive throughout AddRef.
    unsafe {
        (*this.cast::<Handler>())
            .references
            .fetch_add(1, Ordering::Relaxed)
            + 1
    }
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    // The last reference exclusively owns deallocation. This non-agile handler is
    // registered and invoked in the WebView2 apartment that owns its callbacks.
    let remaining = unsafe {
        (*this.cast::<Handler>())
            .references
            .fetch_sub(1, Ordering::Release)
            - 1
    };
    if remaining == 0 {
        std::sync::atomic::fence(Ordering::Acquire);
        unsafe { drop(Box::from_raw(this.cast::<Handler>())) };
    }
    remaining
}

unsafe extern "system" fn invoke(this: *mut c_void, _: *mut c_void, _: *mut c_void) -> HRESULT {
    // WebView2 retains the handler while invoking it on its owning UI thread.
    let result = catch_unwind(AssertUnwindSafe(|| unsafe {
        ((*this.cast::<Handler>()).action)()
    }));
    if result.is_ok() {
        HRESULT(0)
    } else {
        HRESULT(0x80004005_u32 as i32)
    }
}

static HANDLER: HandlerVtbl = HandlerVtbl {
    base: IUnknown_Vtbl {
        QueryInterface: query,
        AddRef: add_ref,
        Release: release,
    },
    invoke,
};

/// Read the running compositor's adapter once it has created a GPU surface.
pub(crate) fn render_adapter_luid(environment: &ICoreWebView2Environment) -> Option<String> {
    let native = environment.cast::<Environment>().ok()?;
    let mut value = 0;
    // The queried experimental interface owns this exact documented ABI.
    unsafe {
        (native.vtable().render_adapter)(native.as_raw(), &mut value)
            .ok()
            .ok()?
    };
    (value != 0).then(|| format!("{:x}:{:x}", value >> 32, value as u32))
}

/// A WebView2-owned destination texture, valid until explicitly closed or stream loss.
pub(crate) struct Texture {
    native: NativeTexture,
    identity: IUnknown,
}

impl Texture {
    fn from_native(native: NativeTexture) -> Result<Self> {
        let identity = native.cast::<IUnknown>()?;
        Ok(Self { native, identity })
    }

    /// Obtain the D3D11 destination to fill before presenting this texture.
    pub fn resource(&self) -> Result<ID3D11Texture2D> {
        let mut result = ptr::null_mut();
        // A successful getter transfers one IUnknown reference to the caller.
        unsafe {
            (self.native.vtable().resource)(self.native.as_raw(), &mut result).ok()?;
            IUnknown::from_raw(result).cast()
        }
    }

    /// COM identity used to recognize a texture returned for reuse.
    pub fn identity(&self) -> usize {
        self.identity.as_raw() as usize
    }

    /// Attach a timestamp in the stream's native units before presentation.
    pub fn set_timestamp(&self, value: u64) -> Result<()> {
        unsafe { (self.native.vtable().set_timestamp)(self.native.as_raw(), value).ok() }
    }
}

/// One receive-only texture stream confined to the creating WebView2 UI apartment.
pub(crate) struct Stream {
    environment: Environment,
    native: NativeStream,
    origin: HSTRING,
    callbacks: Vec<IUnknown>,
    start: Option<i64>,
    stopped: Option<i64>,
    error: Option<i64>,
    adapter: Option<i64>,
    active: Rc<Cell<bool>>,
    lost: Rc<Cell<bool>>,
}

impl Stream {
    /// Register one literal origin. Callbacks must schedule work without retaining this Stream.
    pub fn new(
        environment: &ICoreWebView2Environment,
        device: &ID3D11Device,
        origin: &str,
        stream_id: &str,
        on_start: impl Fn() + 'static,
        on_loss: impl Fn() + 'static,
    ) -> Result<Self> {
        let environment = environment.cast::<Environment>()?;
        let mut output = ptr::null_mut();
        let id = HSTRING::from(stream_id);
        // All calls stay on the UI apartment that supplied the environment.
        unsafe {
            (environment.vtable().create_stream)(
                environment.as_raw(),
                PCWSTR(id.as_ptr()),
                device.as_raw(),
                &mut output,
            )
            .ok()?;
        }
        let native = unsafe { NativeStream::from_raw(output) };
        let origin = HSTRING::from(origin);
        let mut stream = Self {
            environment,
            native,
            origin,
            callbacks: Vec::new(),
            start: None,
            stopped: None,
            error: None,
            adapter: None,
            active: Rc::new(Cell::new(true)),
            lost: Rc::new(Cell::new(false)),
        };
        unsafe {
            (stream.native.vtable().add_origin)(
                stream.native.as_raw(),
                PCWSTR(stream.origin.as_ptr()),
                0,
            )
            .ok()?;
        }
        let active = Rc::clone(&stream.active);
        let lost = Rc::clone(&stream.lost);
        let start = Handler::new(START, move || {
            if active.get() && !lost.get() {
                on_start();
            }
        });
        let mut token = 0;
        unsafe {
            (stream.native.vtable().add_start)(stream.native.as_raw(), start.as_raw(), &mut token)
                .ok()?;
        }
        stream.start = Some(token);
        stream.callbacks.push(start);
        let on_loss: Rc<dyn Fn()> = Rc::new(on_loss);
        for (iid, add, is_error) in [
            (STOPPED, stream.native.vtable().add_stopped, false),
            (ERROR, stream.native.vtable().add_error, true),
        ] {
            let callback = stream.loss_handler(iid, Rc::clone(&on_loss));
            let mut token = 0;
            unsafe {
                add(stream.native.as_raw(), callback.as_raw(), &mut token).ok()?;
            }
            if is_error {
                stream.error = Some(token);
            } else {
                stream.stopped = Some(token);
            }
            stream.callbacks.push(callback);
        }
        let adapter = stream.loss_handler(ADAPTER_CHANGED, on_loss);
        let mut token = 0;
        unsafe {
            (stream.environment.vtable().add_adapter_changed)(
                stream.environment.as_raw(),
                adapter.as_raw(),
                &mut token,
            )
            .ok()?;
        }
        stream.adapter = Some(token);
        stream.callbacks.push(adapter);
        Ok(stream)
    }

    fn loss_handler(&self, iid: GUID, callback: Rc<dyn Fn()>) -> IUnknown {
        let active = Rc::clone(&self.active);
        let lost = Rc::clone(&self.lost);
        Handler::new(iid, move || {
            if active.get() && !lost.replace(true) {
                callback();
            }
        })
    }

    fn ready(&self) -> Result<()> {
        if !self.active.get() || self.lost.get() {
            Err(Error::from_hresult(CLOSED))
        } else {
            Ok(())
        }
    }

    /// Allocate a destination after JavaScript requests the stream.
    pub fn create(&self, width: u32, height: u32) -> Result<Texture> {
        self.ready()?;
        let mut output = ptr::null_mut();
        unsafe {
            (self.native.vtable().create)(self.native.as_raw(), width, height, &mut output).ok()?;
            Texture::from_native(NativeTexture::from_raw(output))
        }
    }

    /// Submit one completed destination. The caller owns admission and lease tracking.
    pub fn present(&self, texture: &Texture) -> Result<()> {
        self.ready()?;
        unsafe {
            (self.native.vtable().present)(self.native.as_raw(), texture.native.as_raw()).ok()?;
        }
        Ok(())
    }

    /// Return a reusable destination after Chromium has finished reading it.
    pub fn available(&self) -> Result<Option<Texture>> {
        let mut output = ptr::null_mut();
        let status = unsafe { (self.native.vtable().available)(self.native.as_raw(), &mut output) };
        if status == NO_MORE_ITEMS {
            return Ok(None);
        }
        status.ok()?;
        let texture = unsafe { Texture::from_native(NativeTexture::from_raw(output))? };
        Ok(Some(texture))
    }

    /// Close an idle destination after its lease was returned for reuse.
    pub fn close(&self, texture: &Texture) -> Result<()> {
        unsafe { (self.native.vtable().close)(self.native.as_raw(), texture.native.as_raw()).ok() }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.active.set(false);
        // Suppress callbacks first. Stop invalidates pending GPU reads, then remove
        // subscriptions and the origin before releasing the COM objects.
        unsafe {
            let native = self.native.as_raw();
            let table = self.native.vtable();
            let _ = (table.stop)(native);
            if let Some(token) = self.start.take() {
                let _ = (table.remove_start)(native, token);
            }
            if let Some(token) = self.stopped.take() {
                let _ = (table.remove_stopped)(native, token);
            }
            if let Some(token) = self.error.take() {
                let _ = (table.remove_error)(native, token);
            }
            if let Some(token) = self.adapter.take() {
                let _ = (self.environment.vtable().remove_adapter_changed)(
                    self.environment.as_raw(),
                    token,
                );
            }
            let _ = (table.remove_origin)(native, PCWSTR(self.origin.as_ptr()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_queries_retain_the_allocation_until_its_last_com_reference() {
        struct Released(Rc<Cell<bool>>);
        impl Drop for Released {
            fn drop(&mut self) {
                self.0.set(true);
            }
        }
        let released = Rc::new(Cell::new(false));
        let capture = Released(Rc::clone(&released));
        let count = Rc::new(Cell::new(0));
        let called = Rc::clone(&count);
        let handler = Handler::new(START, move || {
            let _ = &capture;
            called.set(called.get() + 1);
        });
        let mut owned = ptr::null_mut();
        unsafe {
            query(handler.as_raw(), &START, &mut owned).ok().unwrap();
            invoke(owned, ptr::null_mut(), ptr::null_mut())
                .ok()
                .unwrap();
        }
        assert_eq!(count.get(), 1);
        drop(handler);
        assert!(!released.get());
        unsafe {
            let unknown = IUnknown::from_raw(owned);
            let same = unknown.cast::<IUnknown>().unwrap();
            assert_eq!(same.as_raw(), unknown.as_raw());
            drop(same);
            let mut missing = owned;
            assert_eq!(
                query(owned, &STOPPED, &mut missing),
                HRESULT(0x80004002_u32 as i32)
            );
            assert!(missing.is_null());
            assert_eq!(
                query(owned, &START, ptr::null_mut()),
                HRESULT(0x80004003_u32 as i32)
            );
            drop(unknown);
        }
        assert!(released.get());
    }

    #[test]
    fn callback_panics_become_hresult_failures_without_crossing_the_abi() {
        let handler = Handler::new(ERROR, || panic!("synthetic callback failure"));
        let status = unsafe { invoke(handler.as_raw(), ptr::null_mut(), ptr::null_mut()) };
        assert_eq!(status, HRESULT(0x80004005_u32 as i32));
    }
}
