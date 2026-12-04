//! Prepares and transfers Unicode text to the clipboard for the current Windows window station.

use std::{mem::size_of_val, ptr};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HWND},
    System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        Ole::CF_UNICODETEXT,
    },
};

pub(super) fn encode(text: &str) -> Vec<u16> {
    text.encode_utf16().filter(|unit| *unit != 0).chain(Some(0)).collect()
}

pub(super) fn write_unicode(owner: HWND, wide: &[u16]) -> Result<(), String> {
    // Windows takes ownership of the movable allocation after SetClipboardData succeeds.
    unsafe {
        let allocation = GlobalAlloc(GMEM_MOVEABLE, size_of_val(wide));
        if allocation.is_null() {
            return Err("Could not allocate Browser clipboard text".into());
        }
        let data = GlobalLock(allocation).cast::<u16>();
        let mut copied = false;
        if !data.is_null() {
            ptr::copy_nonoverlapping(wide.as_ptr(), data, wide.len());
            GlobalUnlock(allocation);
            if OpenClipboard(owner) != 0 {
                copied = EmptyClipboard() != 0
                    && !SetClipboardData(u32::from(CF_UNICODETEXT), allocation).is_null();
                CloseClipboard();
            }
        }
        if !copied {
            GlobalFree(allocation);
            return Err("The Browser could not write to the Windows clipboard".into());
        }
    }
    Ok(())
}
