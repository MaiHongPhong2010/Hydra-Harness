use std::ffi::OsStr;
use std::mem::ManuallyDrop;
use std::os::windows::ffi::OsStrExt;
use tao::platform::windows::WindowExtWindows;
use tao::window::Window;
use windows::Win32::Foundation::{HWND, PROPERTYKEY};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0, PropVariantClear,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{SHStrDupW, SetCurrentProcessExplicitAppUserModelID};
use windows::core::PCWSTR;

pub(crate) const APP_ID: &str = "org.hydraharness.cef.fixture";

pub(crate) struct Identity;

impl Identity {
    pub(crate) fn identify_process() -> windows::core::Result<()> {
        let id = wide(APP_ID);
        unsafe { SetCurrentProcessExplicitAppUserModelID(PCWSTR(id.as_ptr())) }
    }

    pub(crate) fn identify_window(window: &Window) -> windows::core::Result<()> {
        let _apartment = ComApartment::enter()?;
        let properties: IPropertyStore =
            unsafe { SHGetPropertyStoreForWindow(HWND(window.hwnd() as _))? };
        set_text(&properties, &PKEY_AppUserModel_ID, APP_ID)
    }
}

/// The private CEF fixture does not register a Windows notification shortcut.
pub(crate) fn toast_shortcut_exists() -> bool {
    false
}

struct ComApartment;

impl ComApartment {
    fn enter() -> windows::core::Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        Ok(Self)
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}

fn set_text(
    store: &IPropertyStore,
    key: &PROPERTYKEY,
    text: impl AsRef<OsStr>,
) -> windows::core::Result<()> {
    let text = wide(text);
    let owned = unsafe { SHStrDupW(PCWSTR(text.as_ptr()))? };
    let mut variant = PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_LPWSTR,
                Anonymous: PROPVARIANT_0_0_0 { pwszVal: owned },
                ..Default::default()
            }),
        },
    };
    let result = unsafe { store.SetValue(key, &variant) };
    let cleared = unsafe { PropVariantClear(&mut variant) };
    result.and(cleared)
}
