//! Other apps' notifications for Notifications (`halo_core::notifications`):
//!
//! - **Microsoft Store (MSIX) copy**: listens through Windows'
//!   `UserNotificationListener` (`Windows.UI.Notifications.Management`), which
//!   gives the sender's real AppUserModelID and lets the user click Open.
//! - **GitHub installer / portable copy (`halo-island.exe`)**: Windows blocks
//!   `UserNotificationListener` without a package identity, so `ToastWatcher`
//!   watches passive toast banners in `ShellExperienceHost.exe` (`CoreWindow` +
//!   `NormalToastView`) through `SetWinEventHook` + lazy UI Automation on a
//!   dedicated worker thread that sleeps in kernel `GetMessageW` at 0% idle CPU.
//!   Switching Notifications off posts `WM_QUIT`, unhooks WinEvents and exits
//!   the worker immediately.

use crate::events::{AppEvent, EventSink};
use crate::state::NotifyAccess;
use halo_core::notifications::{clean, Seen};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::core::{Interface, Result, PWSTR, VARIANT};
use windows::Foundation::{AsyncOperationCompletedHandler, AsyncStatus, EventRegistrationToken, TypedEventHandler};
use windows::UI::Notifications::Management::{UserNotificationListener, UserNotificationListenerAccessStatus};
use windows::UI::Notifications::{KnownNotificationBindings, NotificationKinds, UserNotification, UserNotificationChangedEventArgs, UserNotificationChangedKind};
use windows::Win32::Foundation::{CloseHandle, HMODULE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, HWINEVENTHOOK, IUIAutomation, IUIAutomation2, IUIAutomationElement, IUIAutomationTreeWalker,
    SetWinEventHook, TreeScope_Descendants, UIA_AutomationIdPropertyId, UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId,
    UIA_ComboBoxControlTypeId, UIA_EditControlTypeId, UIA_MenuItemControlTypeId, UIA_TextControlTypeId, UnhookWinEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetAncestor, GetClassNameW, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, IsWindowVisible,
    KillTimer, PeekMessageW, PostThreadMessageW, SetTimer, ShowWindowAsync, TranslateMessage, EVENT_OBJECT_SHOW,
    EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_ALERT, GA_ROOT, MSG, OBJID_CARET, OBJID_CURSOR, PM_NOREMOVE, SW_HIDE,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_QUIT, WM_TIMER, WM_USER,
};

static HIDE_WIN_BANNER: AtomicBool = AtomicBool::new(false);

/// Enable or disable hiding the native Windows toast banner after Halo reads it.
pub fn set_hide_windows_banner(on: bool) {
    HIDE_WIN_BANNER.store(on, Ordering::Relaxed);
}

/// What the listener tells the UI thread.
#[derive(Debug)]
pub enum NotifyEvent {
    /// What Windows allows now (the app passes it to [`Listener::follow`]).
    Access(NotifyAccess),
    /// The apps with notifications in Windows' list when listening began
    /// (id, name), so the page lists them before they send a new one.
    Apps(Vec<(String, String)>),
    /// A new notification.
    Seen(Seen),
}

enum Backend {
    Packaged {
        listener: UserNotificationListener,
        token: Option<EventRegistrationToken>,
    },
    Unpackaged {
        watcher: Option<ToastWatcher>,
    },
}

/// The listener while Notifications is on.
pub struct Listener {
    backend: Backend,
    sink: EventSink,
}

impl Listener {
    /// Look at what Windows allows and listen if it lets us; `ask`: the
    /// person just switched Notifications on, so Windows' question comes now
    /// (at a start with it on, the page offers Allow instead).
    pub fn start(sink: EventSink, ask: bool) -> Option<Self> {
        if !crate::autostart::packaged() {
            let me = Self {
                backend: Backend::Unpackaged { watcher: None },
                sink,
            };
            me.tell(NotifyAccess::Allowed);
            return Some(me);
        }
        let listener = match UserNotificationListener::Current() {
            Ok(l) => l,
            Err(e) => {
                crate::pwarn!("notifications: no listener: {e}");
                sink.send(AppEvent::Notify(NotifyEvent::Access(NotifyAccess::Failed)));
                return None;
            }
        };
        let mut me = Self {
            backend: Backend::Packaged { listener, token: None },
            sink,
        };
        match me.access() {
            NotifyAccess::Ask if ask => me.ask(),
            a => me.tell(a),
        }
        Some(me)
    }

    /// What Windows says now (`Ask` for "not asked yet").
    fn access(&self) -> NotifyAccess {
        match &self.backend {
            Backend::Unpackaged { .. } => NotifyAccess::Allowed,
            Backend::Packaged { listener, .. } => match listener.GetAccessStatus() {
                Ok(s) => access_of(s, false),
                Err(e) => {
                    crate::pwarn!("notifications: access unreadable: {e}");
                    NotifyAccess::Failed
                }
            },
        }
    }

    /// Ask Windows (its question). On the UI thread: Windows wants it there.
    /// The answer comes back as `NotifyEvent::Access`.
    pub fn ask(&mut self) {
        let Backend::Packaged { listener, .. } = &self.backend else {
            self.tell(NotifyAccess::Allowed);
            return;
        };
        let op = match listener.RequestAccessAsync() {
            Ok(op) => op,
            Err(e) => {
                crate::pwarn!("notifications: couldn't ask Windows: {e}");
                self.tell(NotifyAccess::Failed);
                return;
            }
        };
        self.sink.send(AppEvent::Notify(NotifyEvent::Access(NotifyAccess::Asking)));
        let sink = self.sink.clone();
        let done = op.SetCompleted(&AsyncOperationCompletedHandler::new(move |op, status| {
            let access = match (status, op.map(|o| o.GetResults())) {
                (AsyncStatus::Completed, Some(Ok(s))) => access_of(s, true),
                _ => NotifyAccess::Failed,
            };
            crate::pinfo!("notifications: Windows answered {access:?}");
            sink.send(AppEvent::Notify(NotifyEvent::Access(access)));
            Ok(())
        }));
        if let Err(e) = done {
            crate::pwarn!("notifications: no answer will come: {e}");
            self.tell(NotifyAccess::Failed);
        }
    }

    /// Look again (the page opened): the person may have changed it in
    /// Windows' settings meanwhile.
    pub fn check(&mut self) {
        let a = self.access();
        self.tell(a);
    }

    /// Pass what Windows allows to the UI thread, which hands it to `follow`.
    fn tell(&self, access: NotifyAccess) {
        self.sink.send(AppEvent::Notify(NotifyEvent::Access(access)));
    }

    /// Do what Windows allows (the app calls it for each `NotifyEvent::Access`):
    /// listen once it's allowed, stop if it no longer is. Sends nothing back
    /// unless listening fails.
    pub fn follow(&mut self, access: NotifyAccess) {
        match access {
            NotifyAccess::Allowed => self.listen(),
            NotifyAccess::Asking => {}
            _ => self.stop(),
        }
    }

    /// Start hearing new notifications, and (in the Store copy) list the apps
    /// already in Windows' list for the page.
    fn listen(&mut self) {
        let sink = self.sink.clone();
        match &mut self.backend {
            Backend::Unpackaged { watcher } => {
                if watcher.is_some() {
                    return;
                }
                match ToastWatcher::start(sink) {
                    Some(w) => {
                        crate::pinfo!("notifications: toast watcher listening");
                        *watcher = Some(w);
                    }
                    None => self.tell(NotifyAccess::Failed),
                }
            }
            Backend::Packaged { listener, token } => {
                if token.is_some() {
                    return;
                }
                let handler_sink = sink.clone();
                let handler = TypedEventHandler::<UserNotificationListener, UserNotificationChangedEventArgs>::new(move |sender, args| {
                    let (Some(listener), Some(args)) = (sender.as_ref(), args.as_ref()) else { return Ok(()) };
                    if args.ChangeKind()? != UserNotificationChangedKind::Added {
                        return Ok(());
                    }
                    // One that can't be read (gone already, no words) is skipped.
                    match listener.GetNotification(args.UserNotificationId()?).and_then(|n| read(&n)) {
                        Ok(seen) => handler_sink.send(AppEvent::Notify(NotifyEvent::Seen(seen))),
                        Err(e) => crate::pinfo!("notifications: one skipped: {e}"),
                    }
                    Ok(())
                });
                match listener.NotificationChanged(&handler) {
                    Ok(t) => {
                        crate::pinfo!("notifications: listening");
                        *token = Some(t);
                    }
                    Err(e) => {
                        crate::pwarn!("notifications: couldn't listen: {e}");
                        self.tell(NotifyAccess::Failed);
                        return;
                    }
                }
                let listener = listener.clone();
                let spawned = std::thread::Builder::new().name("halo-notify-apps".into()).spawn(move || {
                    // `.get()` waits, so it runs here, never on the UI thread.
                    let apps = listener.GetNotificationsAsync(NotificationKinds::Toast).and_then(|op| op.get()).and_then(|list| {
                        let mut apps: Vec<(String, String)> = Vec::new();
                        for i in 0..list.Size()? {
                            if let Ok((id, name)) = list.GetAt(i).and_then(|n| app_of(&n)) {
                                if !apps.iter().any(|a| a.0 == id) {
                                    apps.push((id, name));
                                }
                            }
                        }
                        Ok(apps)
                    });
                    match apps {
                        Ok(apps) => sink.send(AppEvent::Notify(NotifyEvent::Apps(apps))),
                        Err(e) => crate::pinfo!("notifications: Windows' list unreadable: {e}"),
                    }
                });
                if let Err(e) = spawned {
                    crate::pwarn!("notifications: no thread to list the apps on: {e}");
                }
            }
        }
    }

    /// Stop hearing them (Notifications off, or Windows no longer allows it).
    pub fn stop(&mut self) {
        match &mut self.backend {
            Backend::Unpackaged { watcher } => {
                if let Some(mut w) = watcher.take() {
                    w.stop();
                    crate::pinfo!("notifications: toast watcher stopped");
                }
            }
            Backend::Packaged { listener, token } => {
                if let Some(t) = token.take() {
                    if let Err(e) = listener.RemoveNotificationChanged(t) {
                        crate::pwarn!("notifications: stopping failed: {e}");
                    }
                    crate::pinfo!("notifications: stopped listening");
                }
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Windows' status as the page shows it; `asked`: the answer to our
/// question, where "unspecified" means it went unanswered.
fn access_of(s: UserNotificationListenerAccessStatus, asked: bool) -> NotifyAccess {
    match s {
        UserNotificationListenerAccessStatus::Allowed => NotifyAccess::Allowed,
        UserNotificationListenerAccessStatus::Denied => NotifyAccess::Denied,
        _ if asked => NotifyAccess::Unanswered,
        _ => NotifyAccess::Ask,
    }
}

/// The app a notification came from: its AppUserModelID and name.
fn app_of(n: &UserNotification) -> Result<(String, String)> {
    let info = n.AppInfo()?;
    let id = info.AppUserModelId()?.to_string();
    let name = info.DisplayInfo().and_then(|d| d.DisplayName()).map(|h| h.to_string()).unwrap_or_default();
    Ok((id, name))
}

/// A notification's app and its lines of text (a toast's text elements).
fn read(n: &UserNotification) -> Result<Seen> {
    let (app_id, app) = app_of(n)?;
    let binding = n.Notification()?.Visual()?.GetBinding(&KnownNotificationBindings::ToastGeneric()?)?;
    let texts = binding.GetTextElements()?;
    let mut lines = Vec::new();
    for i in 0..texts.Size()? {
        if let Ok(t) = texts.GetAt(i).and_then(|t| t.Text()) {
            lines.push(t.to_string());
        }
    }
    Ok(Seen { app_id, app, lines })
}

/// For the self-test: what this copy can do, without asking Windows anything.
/// Err when a packaged copy can't reach the listener.
pub fn describe() -> std::result::Result<String, String> {
    if !crate::autostart::packaged() {
        return Ok("installer build: Windows toast watcher ready".into());
    }
    let status = UserNotificationListener::Current().and_then(|l| l.GetAccessStatus()).map_err(|e| format!("packaged: listener unavailable: {e}"))?;
    Ok(format!("packaged: Windows says {:?}", access_of(status, false)))
}

// ------------------------------------------------ unpackaged toast watcher

const TOAST_HOST_EXE: &str = "shellexperiencehost.exe";
const TOAST_CORE_CLASS: &str = "Windows.UI.Core.CoreWindow";
const TOAST_VIEW_ID: &str = "NormalToastView";
/// Short delay while XAML binds a toast's TextBlocks; kept tight to minimize banner flash.
const COALESCE_MS: u32 = 15;
const RETRY_MS: u32 = 20;
const MAX_RETRIES: u8 = 6;
/// Ignore identical `(app_id, lines)` re-emitted during toast layout updates.
const DEDUP_WINDOW: Duration = Duration::from_millis(3500);
const CONNECT_MS: u32 = 750;
const TRANSACTION_MS: u32 = 1000;

struct ToastHookState {
    /// Cached `(pid, is_shell_experience_host)` so non-shell events return in nanoseconds.
    pids: RefCell<Vec<(u32, bool)>>,
    pending_hwnd: Cell<isize>,
    timer_id: Cell<usize>,
    retries: Cell<u8>,
}

thread_local! {
    static TOAST_HOOK: RefCell<Option<ToastHookState>> = const { RefCell::new(None) };
}

struct ToastWatcher {
    tid: u32,
    join: Option<std::thread::JoinHandle<()>>,
}

impl ToastWatcher {
    fn start(sink: EventSink) -> Option<Self> {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Option<u32>>(1);
        let join = std::thread::Builder::new()
            .name("halo-toast-watch".into())
            .spawn(move || toast_worker(sink, tx))
            .map_err(|e| crate::pwarn!("notifications: couldn't start toast thread: {e}"))
            .ok()?;
        match rx.recv().ok().flatten() {
            Some(tid) => Some(Self { tid, join: Some(join) }),
            None => {
                let _ = join.join();
                None
            }
        }
    }

    fn stop(&mut self) {
        if let Some(join) = self.join.take() {
            unsafe {
                let _ = PostThreadMessageW(self.tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            let _ = join.join();
        }
    }
}

impl Drop for ToastWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn toast_worker(sink: EventSink, ready: std::sync::mpsc::SyncSender<Option<u32>>) {
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    // Force Win32 to create this thread's message queue before publishing `tid`.
    let mut msg = MSG::default();
    unsafe {
        let _ = PeekMessageW(&mut msg, HWND::default(), WM_USER, WM_USER, PM_NOREMOVE);
    }

    TOAST_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(ToastHookState {
            pids: RefCell::new(Vec::with_capacity(32)),
            pending_hwnd: Cell::new(0),
            timer_id: Cell::new(0),
            retries: Cell::new(0),
        });
    });

    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    let events = [
        (EVENT_SYSTEM_ALERT, EVENT_SYSTEM_ALERT),
        (EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW),
        (EVENT_OBJECT_UNCLOAKED, EVENT_OBJECT_UNCLOAKED),
    ];
    let mut hooks: Vec<HWINEVENTHOOK> = Vec::with_capacity(events.len());
    for (min, max) in events {
        let h = unsafe { SetWinEventHook(min, max, HMODULE::default(), Some(on_toast_win_event), 0, 0, flags) };
        if !h.is_invalid() {
            hooks.push(h);
        }
    }
    if hooks.is_empty() {
        crate::pwarn!("notifications: SetWinEventHook failed for toast watcher");
        TOAST_HOOK.with(|slot| *slot.borrow_mut() = None);
        if com {
            unsafe { CoUninitialize() };
        }
        let _ = ready.send(None);
        return;
    }

    let tid = unsafe { GetCurrentThreadId() };
    let _ = ready.send(Some(tid));

    // Lazy UIA instance: loaded only when the first shell toast actually appears.
    let mut uia: Option<IUIAutomation> = None;
    let mut recent: Vec<(String, Vec<String>, Instant)> = Vec::new();

    loop {
        let ret = unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) };
        if ret.0 <= 0 {
            break;
        }
        if msg.message == WM_TIMER && msg.hwnd.is_invalid() {
            let (raw_hwnd, retries) = TOAST_HOOK.with(|slot| {
                let b = slot.borrow();
                let Some(st) = b.as_ref() else { return (0, 0) };
                let id = st.timer_id.replace(0);
                if id != 0 {
                    unsafe {
                        let _ = KillTimer(HWND::default(), id);
                    }
                }
                (st.pending_hwnd.get(), st.retries.get())
            });
            if raw_hwnd != 0 {
                let root = HWND(raw_hwnd as *mut core::ffi::c_void);
                if uia.is_none() {
                    uia = create_uia().ok();
                }
                if let Some(u) = uia.as_ref() {
                    match read_toasts(u, root) {
                        ToastRead::Pending if retries < MAX_RETRIES => {
                            TOAST_HOOK.with(|slot| {
                                if let Some(st) = slot.borrow().as_ref() {
                                    st.retries.set(retries + 1);
                                    let id = unsafe { SetTimer(HWND::default(), 0, RETRY_MS, None) };
                                    st.timer_id.set(id);
                                }
                            });
                        }
                        outcome => {
                            TOAST_HOOK.with(|slot| {
                                if let Some(st) = slot.borrow().as_ref() {
                                    st.pending_hwnd.set(0);
                                    st.retries.set(0);
                                }
                            });
                            if let ToastRead::Found(list) = outcome {
                                let now = Instant::now();
                                recent.retain(|(_, _, t)| now.saturating_duration_since(*t) < DEDUP_WINDOW);
                                let mut forwarded = false;
                                for seen in list {
                                    if is_self_toast(&seen.app) {
                                        continue;
                                    }
                                    forwarded = true;
                                    if recent.iter().any(|(id, l, _)| *id == seen.app_id && *l == seen.lines) {
                                        continue;
                                    }
                                    if recent.len() >= 8 {
                                        recent.remove(0);
                                    }
                                    recent.push((seen.app_id.clone(), seen.lines.clone(), now));
                                    sink.send(AppEvent::Notify(NotifyEvent::Seen(seen)));
                                }
                                if forwarded
                                    && HIDE_WIN_BANNER.load(Ordering::Relaxed)
                                    && unsafe { GetForegroundWindow() } != root
                                {
                                    unsafe {
                                        let _ = ShowWindowAsync(root, SW_HIDE);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Clean teardown: kill any pending one-shot timer, release COM interfaces before CoUninitialize, and unhook.
    TOAST_HOOK.with(|slot| {
        if let Some(st) = slot.borrow_mut().take() {
            let id = st.timer_id.get();
            if id != 0 {
                unsafe {
                    let _ = KillTimer(HWND::default(), id);
                }
            }
        }
    });
    drop(uia);
    for h in hooks {
        unsafe {
            let _ = UnhookWinEvent(h);
        }
    }
    if com {
        unsafe { CoUninitialize() };
    }
}

unsafe extern "system" fn on_toast_win_event(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    idobject: i32,
    _idchild: i32,
    _thread: u32,
    _time: u32,
) {
    if idobject == OBJID_CURSOR.0 || idobject == OBJID_CARET.0 || hwnd.is_invalid() {
        return;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return;
    }
    TOAST_HOOK.with(|slot| {
        let b = slot.borrow();
        let Some(st) = b.as_ref() else { return };
        let is_host = {
            let mut pids = st.pids.borrow_mut();
            if let Some(&(_, ok)) = pids.iter().find(|&&(p, _)| p == pid) {
                ok
            } else {
                if pids.len() >= 96 {
                    pids.clear();
                }
                let ok = is_toast_host_pid(pid);
                pids.push((pid, ok));
                ok
            }
        };
        if !is_host {
            return;
        }
        let root = unsafe {
            let r = GetAncestor(hwnd, GA_ROOT);
            if r.is_invalid() { hwnd } else { r }
        };
        // Passive toast banners never take foreground focus, whereas Action Center
        // (`Win+N`), Calendar and Jump Lists activate their `CoreWindow`.
        if !unsafe { IsWindowVisible(root) }.as_bool() || unsafe { GetForegroundWindow() } == root {
            return;
        }
        if !has_class(root, TOAST_CORE_CLASS) {
            return;
        }
        let raw = root.0 as isize;
        // Don't reset an active timer for the same window, so burst events don't delay hiding.
        if st.pending_hwnd.get() == raw && st.timer_id.get() != 0 {
            return;
        }
        st.pending_hwnd.set(raw);
        st.retries.set(0);
        let id = unsafe { SetTimer(HWND::default(), st.timer_id.get(), COALESCE_MS, None) };
        if id != 0 {
            st.timer_id.set(id);
        }
    });
}

fn is_toast_host_pid(pid: u32) -> bool {
    let Ok(h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return false;
    };
    let mut buf = [0u16; 260];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.is_ok();
    unsafe {
        let _ = CloseHandle(h);
    }
    if !ok {
        return false;
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    let file = path.rsplit(['\\', '/']).next().unwrap_or(&path);
    file.eq_ignore_ascii_case(TOAST_HOST_EXE)
}

fn has_class(hwnd: HWND, want: &str) -> bool {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..n]) == want
}

fn create_uia() -> Result<IUIAutomation> {
    let a: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }
        .or_else(|_| unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) })?;
    if let Ok(a2) = a.cast::<IUIAutomation2>() {
        unsafe {
            let _ = a2.SetConnectionTimeout(CONNECT_MS);
            let _ = a2.SetTransactionTimeout(TRANSACTION_MS);
        }
    }
    Ok(a)
}

enum ToastRead {
    NotToast,
    Pending,
    Found(Vec<Seen>),
}

fn read_toasts(uia: &IUIAutomation, root_hwnd: HWND) -> ToastRead {
    if !unsafe { IsWindowVisible(root_hwnd) }.as_bool() || unsafe { GetForegroundWindow() } == root_hwnd {
        return ToastRead::NotToast;
    }
    let Ok(root) = (unsafe { uia.ElementFromHandle(root_hwnd) }) else {
        return ToastRead::NotToast;
    };
    let Ok(cond) = (unsafe { uia.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(TOAST_VIEW_ID)) }) else {
        return ToastRead::NotToast;
    };
    let Ok(views) = (unsafe { root.FindAll(TreeScope_Descendants, &cond) }) else {
        return ToastRead::NotToast;
    };
    let count = unsafe { views.Length() }.unwrap_or(0);
    if count <= 0 {
        return ToastRead::Pending;
    }
    let Ok(walker) = (unsafe { uia.ControlViewWalker() }) else {
        return ToastRead::NotToast;
    };
    let mut out = Vec::new();
    for i in 0..count {
        let Ok(view) = (unsafe { views.GetElement(i) }) else { continue };
        let mut texts: Vec<(String, String)> = Vec::new();
        collect_toast_texts(&walker, &view, 0, &mut texts);
        if let Some(seen) = parse_toast_texts(&texts) {
            out.push(seen);
        }
    }
    if out.is_empty() {
        ToastRead::Pending
    } else {
        ToastRead::Found(out)
    }
}

/// Walk `NormalToastView` in visual order, skipping buttons, text inputs and
/// menus so action labels ("Reply", "Dismiss") never leak into the message.
fn collect_toast_texts(
    walker: &IUIAutomationTreeWalker,
    el: &IUIAutomationElement,
    depth: u8,
    out: &mut Vec<(String, String)>,
) {
    if depth > 10 || out.len() >= 12 {
        return;
    }
    let mut child = unsafe { walker.GetFirstChildElement(el) }.ok();
    while let Some(c) = child {
        let next = unsafe { walker.GetNextSiblingElement(&c) }.ok();
        if let Ok(ct) = unsafe { c.CurrentControlType() } {
            if ct == UIA_ButtonControlTypeId
                || ct == UIA_EditControlTypeId
                || ct == UIA_ComboBoxControlTypeId
                || ct == UIA_MenuItemControlTypeId
                || ct == UIA_CheckBoxControlTypeId
            {
                child = next;
                continue;
            }
            if ct == UIA_TextControlTypeId {
                let name = unsafe { c.CurrentName() }.map(|b| clean(&b.to_string())).unwrap_or_default();
                if !name.is_empty() {
                    let aid = unsafe { c.CurrentAutomationId() }.map(|b| b.to_string()).unwrap_or_default();
                    out.push((aid, name));
                }
            } else {
                collect_toast_texts(walker, &c, depth + 1, out);
            }
        }
        child = next;
    }
}

fn parse_toast_texts(items: &[(String, String)]) -> Option<Seen> {
    if items.is_empty() {
        return None;
    }
    // Prefer the header's explicit `AppName` element when Windows names it;
    // otherwise the first text element in `NormalToastView` is the header app name.
    let app_idx = items.iter().position(|(aid, _)| aid.to_ascii_lowercase().contains("appname"));
    let (app, lines): (String, Vec<String>) = match app_idx {
        Some(idx) => {
            let app = items[idx].1.clone();
            let lines = items
                .iter()
                .enumerate()
                .filter(|&(i, (aid, _))| i != idx && !aid.to_ascii_lowercase().contains("timestamp"))
                .map(|(_, (_, t))| t.clone())
                .collect();
            (app, lines)
        }
        None if items.len() >= 2 => (items[0].1.clone(), items[1..].iter().map(|(_, t)| t.clone()).collect()),
        None => ("Notification".into(), vec![items[0].1.clone()]),
    };
    if lines.is_empty() {
        return None;
    }
    let app_id = format!("toast:{}", app_slug(&app));
    Some(Seen { app_id, app, lines })
}

fn app_slug(app: &str) -> String {
    let mut s = String::new();
    let mut dash = false;
    for c in app.chars() {
        if c.is_alphanumeric() {
            for lc in c.to_lowercase() {
                s.push(lc);
            }
            dash = false;
        } else if !s.is_empty() {
            dash = true;
        }
        if dash && !s.ends_with('-') {
            s.push('-');
        }
    }
    let trimmed = s.trim_matches('-');
    if trimmed.is_empty() { "app".into() } else { trimmed.into() }
}

fn is_self_toast(app: &str) -> bool {
    let a = app.trim();
    a.eq_ignore_ascii_case("Halo Island") || a.eq_ignore_ascii_case("Halo")
}
