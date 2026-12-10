//! Seance's own macOS notifications (UNUserNotificationCenter), so the
//! permission box and the banners say "Seance" instead of "Script Editor".
//!
//! Raw Objective-C calls like `clipboard.rs` and `desktop_notify.rs`: the few
//! needed here don't justify an objc dependency. The framework refuses to
//! work outside an app bundle (it raises an exception), so everything here
//! checks [`available`] first.

use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::atomic::{AtomicI8, AtomicPtr, Ordering};
use std::sync::{mpsc, Once};
use std::time::Duration;

type Id = *mut c_void;
type Sel = *const c_void;

/// What the Mac says about Seance's notifications.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auth {
    /// Never asked: the first banner shows the permission box.
    NotDetermined,
    Denied,
    Allowed,
}

impl Auth {
    /// UNAuthorizationStatus: 0 not determined, 1 denied, 2 authorized,
    /// 3 provisional, 4 ephemeral.
    pub fn from_raw(raw: isize) -> Option<Auth> {
        match raw {
            0 => Some(Auth::NotDetermined),
            1 => Some(Auth::Denied),
            2..=4 => Some(Auth::Allowed),
            _ => None,
        }
    }
}

const UNKNOWN: i8 = -1;
static AUTH: AtomicI8 = AtomicI8::new(UNKNOWN);

/// The last status read; None before the first read or outside a bundle.
pub fn authorization() -> Option<Auth> {
    match AUTH.load(Ordering::Relaxed) {
        0 => Some(Auth::NotDetermined),
        1 => Some(Auth::Denied),
        2 => Some(Auth::Allowed),
        _ => None,
    }
}

fn remember(auth: Option<Auth>) {
    AUTH.store(
        match auth {
            Some(Auth::NotDetermined) => 0,
            Some(Auth::Denied) => 1,
            Some(Auth::Allowed) => 2,
            None => UNKNOWN,
        },
        Ordering::Relaxed,
    );
}

/// Only an app launched from its bundle can use the framework; the daemon
/// copy and `cargo run` can't.
pub fn available() -> bool {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().contains(".app/Contents/MacOS/"))
        .unwrap_or(false)
}

/// Read the status now (blocks up to 5 s; call from a worker thread) and
/// remember it. None outside a bundle or when the Mac didn't answer.
pub fn status_now() -> Option<Auth> {
    if !available() {
        return None;
    }
    let s = status();
    remember(s);
    s
}

/// Read the status in the background; [`authorization`] has it a moment
/// later. Asks nothing and shows nothing.
pub fn refresh() {
    if available() {
        std::thread::spawn(|| remember(status()));
    }
}

/// The delegate (a click selects the pane) and the first status read. Call
/// once at launch; later calls do nothing.
pub fn init() {
    static ONCE: Once = Once::new();
    if !available() {
        return;
    }
    ONCE.call_once(|| {
        unsafe { install_delegate() };
        refresh();
    });
}

/// Post a banner. False when it could not be posted (denied, or the call
/// failed), so the caller can fall back.
pub fn post(
    group: Option<&str>,
    pane: Option<&str>,
    summary: &str,
    body: &str,
    sound: Option<&str>,
) -> bool {
    if !available() {
        return false;
    }
    init();
    let status = status_now();
    if status == Some(Auth::Denied) || status.is_none() {
        return false;
    }
    let pool = unsafe { objc_autoreleasePoolPush() };
    let ok = unsafe { post_inner(status, group, pane, summary, body, sound) };
    unsafe { objc_autoreleasePoolPop(pool) };
    ok
}

/// Take `group`'s banner out of Notification Center.
pub fn remove(group: &str) {
    if !available() {
        return;
    }
    let group = group.to_string();
    std::thread::spawn(move || unsafe {
        let pool = objc_autoreleasePoolPush();
        if let (Some(center), Some(id)) = (center(), ns_string(&group)) {
            let list = send!(class("NSArray"), "arrayWithObject:", id => Id; Id);
            send!(center, "removeDeliveredNotificationsWithIdentifiers:", list => Id; ());
        }
        objc_autoreleasePoolPop(pool);
    });
}

/// The Mac's notification settings for Seance, for the "off" line's button.
/// Unwired until the "notifications are off" placement is picked (sheet
/// notify-off); the read side is `authorization()`.
#[allow(dead_code)]
pub fn open_settings() {
    crate::sysopen::open_detached(
        "x-apple.systempreferences:com.apple.Notifications-Settings.extension?id=xyz.ham.seance",
    );
}

// --- Objective-C plumbing ---------------------------------------------------

#[link(name = "UserNotifications", kind = "framework")]
extern "C" {}
#[link(name = "Foundation", kind = "framework")]
extern "C" {}

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    fn objc_allocateClassPair(superclass: Id, name: *const c_char, extra: usize) -> Id;
    fn objc_registerClassPair(cls: Id);
    fn class_addMethod(cls: Id, name: Sel, imp: *const c_void, types: *const c_char) -> bool;
}

extern "C" {
    static _NSConcreteGlobalBlock: [*const c_void; 32];
}

fn sel(name: &str) -> Sel {
    let name = CString::new(name).expect("selector has no NUL");
    unsafe { sel_registerName(name.as_ptr()) }
}

/// objc_msgSend must be called through the exact signature of each method.
macro_rules! send {
    ($obj:expr, $sel:expr $(, $arg:expr => $ty:ty)* ; $ret:ty) => {{
        let f: unsafe extern "C" fn(Id, Sel $(, $ty)*) -> $ret =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        f($obj, sel($sel) $(, $arg)*)
    }};
}
use send;

unsafe fn class(name: &str) -> Id {
    let name = CString::new(name).expect("class has no NUL");
    objc_getClass(name.as_ptr())
}

/// Autoreleased; needs a pool.
unsafe fn ns_string(s: &str) -> Option<Id> {
    let c = CString::new(s).ok()?;
    let ns = send!(class("NSString"), "stringWithUTF8String:", c.as_ptr() => *const c_char; Id);
    (!ns.is_null()).then_some(ns)
}

unsafe fn center() -> Option<Id> {
    let c = send!(class("UNUserNotificationCenter"), "currentNotificationCenter"; Id);
    (!c.is_null()).then_some(c)
}

#[repr(C)]
struct BlockDesc {
    reserved: usize,
    size: usize,
}

#[repr(C)]
struct Block {
    isa: *const c_void,
    flags: i32,
    reserved: i32,
    invoke: *const c_void,
    desc: *const BlockDesc,
    ctx: *mut c_void,
}

const BLOCK_IS_GLOBAL: i32 = 1 << 28;
const DESC: BlockDesc = BlockDesc {
    reserved: 0,
    size: std::mem::size_of::<Block>(),
};

type Done<A> = Box<dyn FnOnce(A) + Send>;

/// A completion block taking one object. A global block is never copied or
/// freed by the runtime, so it can outlive this call; its closure is freed
/// when it runs. The 48-byte block itself is left behind.
fn block_id(f: impl FnOnce(Id) + Send + 'static) -> Id {
    extern "C" fn run(b: *mut Block, a: Id) {
        let f = unsafe { Box::from_raw((*b).ctx as *mut Done<Id>) };
        f(a)
    }
    make_block(
        run as *const c_void,
        Box::into_raw(Box::new(Box::new(f) as Done<Id>)) as *mut c_void,
    )
}

/// A completion block taking a BOOL and an error.
fn block_bool_id(f: impl FnOnce((bool, Id)) + Send + 'static) -> Id {
    extern "C" fn run(b: *mut Block, granted: bool, err: Id) {
        let f = unsafe { Box::from_raw((*b).ctx as *mut Done<(bool, Id)>) };
        f((granted, err))
    }
    make_block(
        run as *const c_void,
        Box::into_raw(Box::new(Box::new(f) as Done<(bool, Id)>)) as *mut c_void,
    )
}

fn make_block(invoke: *const c_void, ctx: *mut c_void) -> Id {
    let b = Box::new(Block {
        isa: (&raw const _NSConcreteGlobalBlock).cast(),
        flags: BLOCK_IS_GLOBAL,
        reserved: 0,
        invoke,
        desc: &DESC,
        ctx,
    });
    Box::into_raw(b) as Id
}

/// Call a completion block that takes one word-sized argument.
unsafe fn call_block(block: Id, arg: usize) {
    if block.is_null() {
        return;
    }
    let invoke = (*(block as *const Block)).invoke;
    let f: extern "C" fn(Id, usize) = std::mem::transmute(invoke);
    f(block, arg);
}

/// getNotificationSettings, waited for.
fn status() -> Option<Auth> {
    let (tx, rx) = mpsc::channel();
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let Some(center) = center() else {
            objc_autoreleasePoolPop(pool);
            return None;
        };
        let block = block_id(move |settings| {
            let raw = send!(settings, "authorizationStatus"; isize);
            let _ = tx.send(raw);
        });
        send!(center, "getNotificationSettingsWithCompletionHandler:", block => Id; ());
        objc_autoreleasePoolPop(pool);
    }
    Auth::from_raw(rx.recv_timeout(Duration::from_secs(5)).ok()?)
}

unsafe fn post_inner(
    status: Option<Auth>,
    group: Option<&str>,
    pane: Option<&str>,
    summary: &str,
    body: &str,
    sound: Option<&str>,
) -> bool {
    let Some(center) = center() else {
        return false;
    };
    if status == Some(Auth::NotDetermined) {
        // The permission box. One at a time: banners behind it wait, then see
        // the answer instead of asking again.
        static ASKING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _asking = ASKING.lock().unwrap_or_else(|e| e.into_inner());
        match status_now() {
            Some(Auth::NotDetermined) => {}
            Some(Auth::Allowed) => return post_content(center, group, pane, summary, body, sound),
            _ => return false,
        }
        // Alert + sound.
        let (tx, rx) = mpsc::channel();
        let block = block_bool_id(move |(granted, _)| {
            let _ = tx.send(granted);
        });
        send!(center, "requestAuthorizationWithOptions:completionHandler:", 6usize => usize, block => Id; ());
        // No answer in 5 minutes: leave the state alone, ask again next time.
        let Ok(granted) = rx.recv_timeout(Duration::from_secs(300)) else {
            return false;
        };
        remember(status_after_request(granted));
        if !granted {
            return false;
        }
    }
    post_content(center, group, pane, summary, body, sound)
}

unsafe fn post_content(
    center: Id,
    group: Option<&str>,
    pane: Option<&str>,
    summary: &str,
    body: &str,
    sound: Option<&str>,
) -> bool {
    let (Some(title), Some(text)) = (ns_string(summary), ns_string(body)) else {
        return false;
    };
    let content = send!(class("UNMutableNotificationContent"), "new"; Id);
    send!(content, "setTitle:", title => Id; ());
    send!(content, "setBody:", text => Id; ());
    if let Some(sound) = sound {
        let s = if sound == "default" {
            send!(class("UNNotificationSound"), "defaultSound"; Id)
        } else if let Some(name) = ns_string(sound) {
            send!(class("UNNotificationSound"), "soundNamed:", name => Id; Id)
        } else {
            std::ptr::null_mut()
        };
        if !s.is_null() {
            send!(content, "setSound:", s => Id; ());
        }
    }
    let ident = match group {
        Some(g) => g.to_string(),
        None => format!("seance-{}", wall_ms()),
    };
    if let Some(g) = group {
        if let Some(t) = ns_string(g) {
            send!(content, "setThreadIdentifier:", t => Id; ());
        }
    }
    if let (Some(pane), Some(key)) = (pane.and_then(|p| ns_string(p)), ns_string("pane")) {
        let info =
            send!(class("NSDictionary"), "dictionaryWithObject:forKey:", pane => Id, key => Id; Id);
        send!(content, "setUserInfo:", info => Id; ());
    }
    let Some(ident) = ns_string(&ident) else {
        return false;
    };
    let request = send!(
        class("UNNotificationRequest"),
        "requestWithIdentifier:content:trigger:",
        ident => Id, content => Id, std::ptr::null_mut::<c_void>() => Id;
        Id
    );
    let (tx, rx) = mpsc::channel();
    let block = block_id(move |err| {
        let _ = tx.send(err.is_null());
    });
    send!(center, "addNotificationRequest:withCompletionHandler:", request => Id, block => Id; ());
    rx.recv_timeout(Duration::from_secs(10)).unwrap_or(false)
}

fn status_after_request(granted: bool) -> Option<Auth> {
    Some(if granted { Auth::Allowed } else { Auth::Denied })
}

fn wall_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

// --- The delegate: show banners while Seance is frontmost, and clicks --------

static DELEGATE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

unsafe fn install_delegate() {
    let cls = objc_allocateClassPair(class("NSObject"), c"SeanceNotifyDelegate".as_ptr(), 0);
    if cls.is_null() {
        return;
    }
    class_addMethod(
        cls,
        sel("userNotificationCenter:willPresentNotification:withCompletionHandler:"),
        will_present as *const c_void,
        c"v@:@@@?".as_ptr(),
    );
    class_addMethod(
        cls,
        sel("userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:"),
        did_receive as *const c_void,
        c"v@:@@@?".as_ptr(),
    );
    objc_registerClassPair(cls);
    let delegate = send!(send!(cls, "alloc"; Id), "init"; Id);
    DELEGATE.store(delegate, Ordering::Relaxed);
    if let Some(center) = center() {
        send!(center, "setDelegate:", delegate => Id; ());
    }
}

/// Banner (16) + list (8) + sound (2), even while Seance is in front: the
/// alert rules upstream already decided this one is worth showing.
extern "C" fn will_present(_this: Id, _sel: Sel, _center: Id, _note: Id, handler: Id) {
    unsafe { call_block(handler, 16 | 8 | 2) }
}

extern "C" fn did_receive(_this: Id, _sel: Sel, _center: Id, response: Id, handler: Id) {
    let pane = unsafe {
        let request = send!(send!(response, "notification"; Id), "request"; Id);
        let info = send!(send!(request, "content"; Id), "userInfo"; Id);
        let key = ns_string("pane");
        let v = match key {
            Some(k) if !info.is_null() => send!(info, "objectForKey:", k => Id; Id),
            _ => std::ptr::null_mut(),
        };
        if v.is_null() {
            None
        } else {
            let c = send!(v, "UTF8String"; *const c_char);
            (!c.is_null()).then(|| CStr::from_ptr(c).to_string_lossy().into_owned())
        }
    };
    unsafe { call_block(handler, 0) };
    // Bring Seance forward, then select the pane, as the terminal-notifier
    // path does.
    std::thread::spawn(move || {
        use std::process::{Command, Stdio};
        let quiet = |c: &mut Command| {
            let _ = c
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        };
        quiet(Command::new("open").args(["-b", "xyz.ham.seance"]));
        if let (Some(pane), Ok(exe)) = (pane, std::env::current_exe()) {
            quiet(Command::new(exe).args(["ctl", "--all", "select", &pane]));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_codes_map_to_the_three_states() {
        assert_eq!(Auth::from_raw(0), Some(Auth::NotDetermined));
        assert_eq!(Auth::from_raw(1), Some(Auth::Denied));
        for allowed in [2, 3, 4] {
            assert_eq!(Auth::from_raw(allowed), Some(Auth::Allowed));
        }
        assert_eq!(Auth::from_raw(9), None);
    }

    /// Run from inside a signed throwaway bundle (the test binary copied over
    /// the app's executable): the status read shows nothing on screen.
    #[test]
    #[ignore = "needs an app bundle; reads the status only"]
    fn live_status_read() {
        assert!(available());
        let s = status();
        println!("LIVE status = {s:?}");
        assert!(s.is_some());
    }

    #[test]
    fn outside_a_bundle_nothing_is_attempted() {
        assert!(!available());
        assert!(!post(None, None, "t", "b", None));
    }
}
