//! The native resize handlers run on the UI thread. The supervisor owns the file.
use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::{CStr, c_char},
};

type Sizes = BTreeMap<String, [i32; 2]>;

thread_local! {
    static SIZES: RefCell<Sizes> = const { RefCell::new(BTreeMap::new()) };
    static DOCK: RefCell<Option<(String, i32)>> = const { RefCell::new(None) };
}

pub(super) fn restore_dock(value: serde_json::Value) {
    if let Ok((display, offset)) = serde_json::from_value::<(String, i32)>(value)
        && (0..=10_000).contains(&offset)
    {
        DOCK.set(Some((display, offset)));
    }
}

#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn gent_tray_dock_read(
    display: *const c_char,
    offset: *mut i32,
) -> bool {
    // As for saved sizes, native supplies the live output identity and a writable integer.
    let Ok(display) = unsafe { CStr::from_ptr(display) }.to_str() else {
        return false;
    };
    DOCK.with_borrow(|dock| match dock {
        Some((saved, x)) if saved == display => {
            unsafe { *offset = *x };
            true
        }
        _ => false,
    })
}

#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn gent_tray_dock_save(display: *const c_char, offset: i32) {
    let Ok(display) = unsafe { CStr::from_ptr(display) }.to_str() else {
        return;
    };
    if !(0..=10_000).contains(&offset)
        || display.is_empty()
        || display.len() > 512
        || display.chars().any(char::is_control)
    {
        return;
    }
    let next = (display.to_owned(), offset);
    if DOCK.with_borrow(|saved| saved.as_ref() != Some(&next))
        && crate::protocol::write(
            &serde_json::json!({"op":"save_tray_dock","display":display,"offset":offset}),
        )
        .is_ok()
    {
        DOCK.set(Some(next));
    }
}

pub(super) fn restore(value: serde_json::Value) {
    if let Ok(sizes) = serde_json::from_value::<Sizes>(value) {
        SIZES.set(sizes);
    }
}

#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn gent_tray_size_read(
    display: *const c_char,
    width: *mut i32,
    height: *mut i32,
) -> bool {
    // The native caller supplies a live, NUL-terminated monitor key and writable outputs.
    let Ok(display) = unsafe { CStr::from_ptr(display) }.to_str() else {
        return false;
    };
    let Some([w, h]) = SIZES.with_borrow(|sizes| sizes.get(display).copied()) else {
        return false;
    };
    if w <= 0 || h <= 0 {
        return false;
    }
    unsafe {
        *width = w;
        *height = h;
    }
    true
}

#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn gent_tray_size_save(
    display: *const c_char,
    width: i32,
    height: i32,
) {
    // The monitor key belongs to AppKit or GTK for the duration of this call.
    let Ok(display) = unsafe { CStr::from_ptr(display) }.to_str() else {
        return;
    };
    let size = [width, height];
    if width <= 0 || height <= 0 || SIZES.with_borrow(|sizes| sizes.get(display) == Some(&size)) {
        return;
    }
    if crate::protocol::write(&serde_json::json!({
        "op":"save_tray_size", "display":display, "width":width, "height":height
    }))
    .is_ok()
    {
        SIZES.with_borrow_mut(|sizes| sizes.insert(display.to_owned(), size));
    }
}
