//! Quitting on a Mac. The menu, the Dock and the system can end an app without closing its window,
//! and then nobody would be asked about unsaved work.

#![allow(unsafe_code)]

use eframe::egui::{Context, ViewportCommand};
use objc2::{
    MainThreadMarker, ffi,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Imp, Sel},
    sel,
};
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply};
use std::{
    mem,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

struct Window {
    context: Context,
    asks: Arc<AtomicBool>,
}

static WINDOW: OnceLock<Window> = OnceLock::new();

type ShouldTerminate =
    unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> NSApplicationTerminateReply;

/// The system asks this before it ends the app.
unsafe extern "C-unwind" fn should_terminate(
    _: *mut AnyObject,
    _: Sel,
    _: *mut AnyObject,
) -> NSApplicationTerminateReply {
    match WINDOW.get() {
        Some(window) if window.asks.load(Ordering::Acquire) => {
            window.context.send_viewport_cmd(ViewportCommand::Close);
            window.context.request_repaint();
            NSApplicationTerminateReply::TerminateCancel
        }
        _ => NSApplicationTerminateReply::TerminateNow,
    }
}

/// From now on, quitting closes the window like any other way, as long as `asks` says that this
/// would ask something. Call it once the app runs.
pub fn ask_before_quitting(context: &Context, asks: Arc<AtomicBool>) {
    let window = Window {
        context: context.clone(),
        asks,
    };
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(main);
    let (Some(delegate), Ok(())) = (app.delegate(), WINDOW.set(window)) else {
        return;
    };
    let object: *const AnyObject = Retained::as_ptr(&delegate).cast();
    // SAFETY: the object is alive as long as `delegate`. The new method has the form that the text
    // says: it gets an object, a selector and an object, and gives back a whole number. A class that
    // has it already stays as it is.
    unsafe {
        let class: *const AnyClass = (*object).class();
        let method = mem::transmute::<ShouldTerminate, Imp>(should_terminate);
        ffi::class_addMethod(
            class.cast_mut(),
            sel!(applicationShouldTerminate:),
            method,
            c"Q@:@".as_ptr(),
        );
    }
    // An app looks at what its delegate can do when it gets it.
    app.setDelegate(None);
    app.setDelegate(Some(&delegate));
}

/// What "Quit" in the menu does.
pub fn quit() {
    if let Some(main) = MainThreadMarker::new() {
        NSApplication::sharedApplication(main).terminate(None);
    }
}
