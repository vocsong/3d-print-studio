//! What the system asks of an app on a Mac. The menu, the Dock and the system can end it without
//! closing its window, and then nobody would be asked about unsaved work. And files that somebody
//! opens don't come when the program starts, but in a message of their own.

#![allow(unsafe_code)]

use block2::RcBlock;
use eframe::egui::{Context, ViewportCommand};
use objc2::{
    MainThreadMarker, ffi,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Imp, Sel},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationTerminateReply, NSApplicationWillFinishLaunchingNotification,
};
use objc2_foundation::{NSArray, NSNotification, NSNotificationCenter, NSURL};
use std::{
    ffi::CStr,
    mem,
    path::PathBuf,
    ptr::NonNull,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};
use studio_app::Inbox;

struct Window {
    context: Context,
    asks: Arc<AtomicBool>,
}

static WINDOW: OnceLock<Window> = OnceLock::new();
static INBOX: OnceLock<Inbox> = OnceLock::new();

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

type OpenUrls =
    unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *const NSArray<NSURL>);

/// The system calls this when somebody opens files with Studio.
unsafe extern "C-unwind" fn open_urls(
    _: *mut AnyObject,
    _: Sel,
    _: *mut AnyObject,
    urls: *const NSArray<NSURL>,
) {
    // SAFETY: it's a list of addresses, and stays there until this is over.
    let Some(urls) = (unsafe { urls.as_ref() }) else {
        return;
    };
    let files = urls.iter().filter(|url| url.isFileURL());
    let files = files.filter_map(|url| url.path());
    if let Some(inbox) = INBOX.get() {
        inbox.add(files.map(|path| PathBuf::from(path.to_string())));
    }
}

/// From now on, quitting closes the window like any other way, as long as `asks` says that this
/// would ask something.
pub fn ask_before_quitting(context: &Context, asks: Arc<AtomicBool>) {
    let window = Window {
        context: context.clone(),
        asks,
    };
    let _ = WINDOW.set(window);
}

/// Call this before the app runs. What's opened with Studio goes to `inbox`, also the files that it
/// was started for.
pub fn prepare(inbox: Inbox) {
    if INBOX.set(inbox).is_err() {
        return;
    }
    // By then there's a delegate, and nothing was opened yet.
    let ready = RcBlock::new(|_: NonNull<NSNotification>| extend_delegate());
    // SAFETY: the block takes what this notification brings, and can be called at any time.
    unsafe {
        let name = NSApplicationWillFinishLaunchingNotification;
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(name),
            None,
            None,
            &ready,
        );
    }
}

/// The window's own library made the delegate, and doesn't know these two questions.
fn extend_delegate() {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(main);
    let Some(delegate) = app.delegate() else {
        return;
    };
    let object: *const AnyObject = Retained::as_ptr(&delegate).cast();
    // SAFETY: the object is alive as long as `delegate`.
    let class: *const AnyClass = unsafe { (*object).class() };
    let add = |name: Sel, method: Imp, form: &CStr| {
        // SAFETY: `form` says what the method gets and gives back. A class that has it already stays
        // as it is.
        unsafe { ffi::class_addMethod(class.cast_mut(), name, method, form.as_ptr()) };
    };
    // SAFETY: every method is kept in this form, and is called in the one that `form` says: with an
    // object, a selector and one or two objects.
    let (terminate, open) = unsafe {
        (
            mem::transmute::<ShouldTerminate, Imp>(should_terminate),
            mem::transmute::<OpenUrls, Imp>(open_urls),
        )
    };
    add(sel!(applicationShouldTerminate:), terminate, c"Q@:@");
    add(sel!(application:openURLs:), open, c"v@:@@");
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
