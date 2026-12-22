//! Keeps the PC awake for a while or until turned off, on request with the
//! screens off. Runs on its own thread with a hidden window: Windows ties the
//! awake request to the thread, and input hooks need a message loop that never
//! stalls.
//!
//! Windows turns the screens on again for any input, also for input that
//! programs send, and when a program asks for the display. So while the screens
//! are off, hooks watch the input: only a key or mouse button pressed by hand
//! ends it. When the screens come on for any other reason, they go off again.
//!
//! "Go to bed" is screens off until the agents are done; then the PC sleeps.

use crate::look::now_ms;
use crate::usage::QUIET_MS;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicIsize, AtomicU32, Ordering::SeqCst};
use std::sync::Mutex;
use windows::core::{w, GUID};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_NOT_ALL_ASSIGNED, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Security::{AdjustTokenPrivileges, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::*;
use windows::Win32::System::StationsAndDesktops::{CloseDesktop, OpenInputDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Keep {
    #[default]
    Off,
    For { minutes: i64, ends: i64 },
    Forever,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State {
    pub keep: Keep,
    dark: bool,
    /// "Go to bed" was clicked at this time.
    bed: Option<i64>,
}

impl State {
    pub fn active(&self) -> bool {
        self.dark || self.keep != Keep::Off
    }

    fn expired(&self, now: i64) -> bool {
        matches!(self.keep, Keep::For { ends, .. } if now >= ends)
    }

    /// The interval is over. A night that waits for the agents goes on.
    fn expire(&mut self) {
        *self = State { dark: self.bed.is_some(), bed: self.bed, keep: Keep::Off };
    }

    fn bed_over(&self, now: i64, busy_until: i64) -> bool {
        self.bed.is_some_and(|since| now >= busy_until.max(since + QUIET_MS))
    }

    fn request(&self, for_agents: bool) -> EXECUTION_STATE {
        match (self.dark, self.keep) {
            (true, _) => ES_CONTINUOUS | ES_SYSTEM_REQUIRED,
            (false, Keep::Off) if for_agents => ES_CONTINUOUS | ES_SYSTEM_REQUIRED,
            (false, Keep::Off) => ES_CONTINUOUS,
            (false, _) => ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED,
        }
    }
}

static STATE: Mutex<State> = Mutex::new(State { keep: Keep::Off, dark: false, bed: None });
/// Agents count as busy until this time.
static BUSY_UNTIL: AtomicI64 = AtomicI64::new(0);
static FOR_AGENTS: AtomicBool = AtomicBool::new(false);
static REQUEST: AtomicU32 = AtomicU32::new(0);
static WINDOW: AtomicIsize = AtomicIsize::new(0);

const WM_APPLY: u32 = WM_APP + 1;
const WM_WAKE: u32 = WM_APP + 2;
const TIMER_TICK: usize = 1;
const TIMER_OFF: usize = 2;
const TICK_MS: u32 = 5_000;
/// Time for the hand to leave the mouse after the click on "Screens off".
const OFF_DELAY_MS: u32 = 800;
/// Lets pending input reach the hooks before the screens go off again.
const OFF_AGAIN_MS: u32 = 300;
const CONSOLE_DISPLAY_STATE: GUID = GUID::from_u128(0x6fe69556_704a_47a0_8f24_c28d936fda47);

pub fn state() -> State {
    *STATE.lock().unwrap()
}

/// `None`: until turned off.
pub fn keep(minutes: Option<i64>) {
    let keep = minutes.map_or(Keep::Forever, |m| Keep::For { minutes: m, ends: now_ms() + m * 60_000 });
    change(|s| s.keep = keep);
}

pub fn stop() {
    change(|s| *s = State::default());
}

/// Turns the screens off until a key or mouse button is pressed. The PC stays
/// awake for the running interval, or until then when none runs.
pub fn screens_off() {
    change(|s| s.dark = true);
}

/// Screens off, and the PC sleeps when the agents are done. A press by hand cancels both.
pub fn go_to_bed() {
    change(|s| {
        s.dark = true;
        s.bed = Some(now_ms());
    });
}

/// From the log scan: how long the agents count as busy, and whether that
/// alone keeps the PC awake.
pub fn set_agents(busy_until: i64, keep_awake: bool) {
    BUSY_UNTIL.store(busy_until, SeqCst);
    FOR_AGENTS.store(keep_awake, SeqCst);
}

/// The PC is kept awake because agents are busy.
pub fn for_agents() -> bool {
    FOR_AGENTS.load(SeqCst) && now_ms() < BUSY_UNTIL.load(SeqCst)
}

fn change(f: impl FnOnce(&mut State)) {
    f(&mut STATE.lock().unwrap());
    post(WM_APPLY);
}

fn window() -> HWND {
    HWND(WINDOW.load(SeqCst) as *mut _)
}

fn post(msg: u32) {
    if WINDOW.load(SeqCst) != 0 {
        unsafe {
            let _ = PostMessageW(Some(window()), msg, WPARAM(0), LPARAM(0));
        }
    }
}

// ---------------------------------------------------------------- input while the screens are off

static KEY_HOOK: AtomicIsize = AtomicIsize::new(0);
static MOUSE_HOOK: AtomicIsize = AtomicIsize::new(0);
static WATCHING: AtomicBool = AtomicBool::new(false);
/// A key or button went down by hand and is not up yet.
static PRESSED: AtomicBool = AtomicBool::new(false);
/// Tick of the newest input the hooks saw.
static SEEN: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Down,
    Up,
    Move,
}

#[derive(Debug, PartialEq)]
enum Verdict {
    Pass,
    Swallow,
    Wake,
}

/// Waking on release keeps the whole press away from the apps on the screen.
fn judge(kind: Kind, injected: bool, pressed: &mut bool) -> Verdict {
    match kind {
        _ if injected => Verdict::Pass,
        Kind::Move => Verdict::Swallow,
        Kind::Down => {
            *pressed = true;
            Verdict::Swallow
        }
        Kind::Up if *pressed => {
            *pressed = false;
            Verdict::Wake
        }
        // held since before the screens went off: the app needs the release
        Kind::Up => Verdict::Pass,
    }
}

/// Returns true when the input must not reach any app.
fn input(kind: Kind, injected: bool, time: u32) -> bool {
    SEEN.store(time, SeqCst);
    let mut pressed = PRESSED.load(SeqCst);
    let v = judge(kind, injected, &mut pressed);
    PRESSED.store(pressed, SeqCst);
    if v == Verdict::Wake {
        post(WM_WAKE);
    }
    v != Verdict::Pass
}

unsafe extern "system" fn key_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        let kind = if matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN) { Kind::Down } else { Kind::Up };
        if input(kind, k.flags.contains(LLKHF_INJECTED), k.time) {
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

unsafe extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let m = &*(lp.0 as *const MSLLHOOKSTRUCT);
        let kind = match wp.0 as u32 {
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => Kind::Down,
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => Kind::Up,
            _ => Kind::Move,
        };
        if input(kind, m.flags & LLMHF_INJECTED != 0, m.time) {
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

fn last_input() -> u32 {
    let mut l = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        let _ = GetLastInputInfo(&mut l);
    }
    l.dwTime
}

/// The hooks miss input for elevated windows and on the lock screen, and
/// Windows can drop them. Keeping the screens off then would lock the user out.
fn hooks_blind() -> bool {
    if last_input().wrapping_sub(SEEN.load(SeqCst)) as i32 > 250 {
        return true;
    }
    unsafe {
        match OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) {
            Ok(d) => {
                let _ = CloseDesktop(d);
                false
            }
            Err(_) => true,
        }
    }
}

unsafe fn watch() {
    if WATCHING.swap(true, SeqCst) {
        return;
    }
    PRESSED.store(false, SeqCst);
    SEEN.store(last_input(), SeqCst);
    let module: Option<HINSTANCE> = GetModuleHandleW(None).ok().map(Into::into);
    for (slot, id, f) in [(&KEY_HOOK, WH_KEYBOARD_LL, key_hook as unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT), (&MOUSE_HOOK, WH_MOUSE_LL, mouse_hook)] {
        let h = SetWindowsHookExW(id, Some(f), module, 0).map_or(0, |h| h.0 as isize);
        slot.store(h, SeqCst);
    }
}

unsafe fn unwatch() {
    WATCHING.store(false, SeqCst);
    for slot in [&KEY_HOOK, &MOUSE_HOOK] {
        let h = slot.swap(0, SeqCst);
        if h != 0 {
            let _ = UnhookWindowsHookEx(HHOOK(h as *mut _));
        }
    }
}

// ---------------------------------------------------------------- thread

unsafe fn apply(hwnd: HWND) {
    let mut sleep = false;
    let s = {
        let mut s = STATE.lock().unwrap();
        if s.expired(now_ms()) {
            s.expire();
        }
        if s.bed_over(now_ms(), BUSY_UNTIL.load(SeqCst)) && !PRESSED.load(SeqCst) {
            *s = State::default();
            sleep = true;
        }
        *s
    };
    let request = s.request(for_agents());
    if REQUEST.swap(request.0, SeqCst) != request.0 {
        SetThreadExecutionState(request);
    }
    if sleep {
        // Windows asks this window before it sleeps, so the call must not block it
        std::thread::spawn(|| {
            if let Err(e) = sleep_now() {
                crate::notify("⚠ The PC could not sleep".into(), e);
            }
        });
    }
    if !s.dark {
        let _ = KillTimer(Some(hwnd), TIMER_OFF);
        unwatch();
    } else if !WATCHING.load(SeqCst) {
        SetTimer(Some(hwnd), TIMER_OFF, OFF_DELAY_MS, None);
    }
}

unsafe fn end_dark(hwnd: HWND) {
    {
        let mut s = STATE.lock().unwrap();
        s.dark = false;
        s.bed = None;
    }
    apply(hwnd);
}

/// Every user has the right to put the PC to sleep, but a process must switch it on.
fn allow_sleep() -> windows::core::Result<()> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token)?;
        let mut tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, ..Default::default() };
        tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        let out = LookupPrivilegeValueW(None, SE_SHUTDOWN_NAME, &mut tp.Privileges[0].Luid)
            .and_then(|_| AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None))
            .and_then(|_| match GetLastError() {
                // the call succeeds also when the right is missing
                ERROR_NOT_ALL_ASSIGNED => Err(ERROR_NOT_ALL_ASSIGNED.into()),
                _ => Ok(()),
            });
        let _ = CloseHandle(token);
        out
    }
}

fn sleep_now() -> Result<(), String> {
    allow_sleep().map_err(|e| e.message())?;
    if unsafe { SetSuspendState(false, false, false) } {
        Ok(())
    } else {
        Err(windows::core::Error::from_thread().message())
    }
}

/// The press by hand was swallowed, so Windows may not have turned the screens on.
unsafe fn light() {
    SetThreadExecutionState(ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
    let nudge = |dx: i32| INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dwFlags: MOUSEEVENTF_MOVE, ..Default::default() } } };
    SendInput(&[nudge(1), nudge(-1)], std::mem::size_of::<INPUT>() as i32);
}

unsafe fn off_due(hwnd: HWND) {
    let _ = KillTimer(Some(hwnd), TIMER_OFF);
    if !state().dark {
        return;
    }
    if WATCHING.load(SeqCst) && hooks_blind() {
        end_dark(hwnd);
        return;
    }
    watch();
    if PRESSED.load(SeqCst) {
        SetTimer(Some(hwnd), TIMER_OFF, OFF_AGAIN_MS, None);
        return;
    }
    DefWindowProcW(hwnd, WM_SYSCOMMAND, WPARAM(SC_MONITORPOWER as usize), LPARAM(2));
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_APPLY => apply(hwnd),
        WM_WAKE => {
            if state().dark {
                end_dark(hwnd);
                light();
            }
        }
        WM_TIMER if wp.0 == TIMER_TICK => apply(hwnd),
        WM_TIMER if wp.0 == TIMER_OFF => off_due(hwnd),
        WM_POWERBROADCAST => {
            match wp.0 as u32 {
                PBT_POWERSETTINGCHANGE => {
                    let p = &*(lp.0 as *const POWERBROADCAST_SETTING);
                    if p.PowerSetting == CONSOLE_DISPLAY_STATE {
                        #[cfg(test)]
                        tests::DISPLAY.store(p.Data[0] as u32, SeqCst);
                        if p.Data[0] == 1 && WATCHING.load(SeqCst) {
                            SetTimer(Some(hwnd), TIMER_OFF, OFF_AGAIN_MS, None);
                        }
                    }
                }
                // whoever wakes the PC from sleep wants to see something
                PBT_APMSUSPEND | PBT_APMRESUMEAUTOMATIC => end_dark(hwnd),
                _ => {}
            }
            return LRESULT(1);
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

unsafe fn run() -> windows::core::Result<()> {
    let module = GetModuleHandleW(None)?;
    let class = w!("AgentPillAwake");
    let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: module.into(), lpszClassName: class, ..Default::default() };
    RegisterClassW(&wc);
    let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW, class, w!("Agent Pill"), WS_POPUP, 0, 0, 0, 0, None, None, Some(module.into()), None)?;
    let _ = RegisterPowerSettingNotification(HANDLE(hwnd.0), &CONSOLE_DISPLAY_STATE, DEVICE_NOTIFY_WINDOW_HANDLE);
    WINDOW.store(hwnd.0 as isize, SeqCst);
    apply(hwnd);
    SetTimer(Some(hwnd), TIMER_TICK, TICK_MS, None);
    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
        DispatchMessageW(&msg);
    }
    Ok(())
}

pub fn start() {
    std::thread::spawn(|| {
        if let Err(e) = unsafe { run() } {
            eprintln!("awake: {e}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    pub static DISPLAY: AtomicU32 = AtomicU32::new(9);

    #[test]
    fn only_a_press_by_hand_wakes() {
        let mut pressed = false;
        assert_eq!(judge(Kind::Move, false, &mut pressed), Verdict::Swallow);
        for kind in [Kind::Down, Kind::Up, Kind::Move] {
            assert_eq!(judge(kind, true, &mut pressed), Verdict::Pass);
            assert!(!pressed);
        }
        assert_eq!(judge(Kind::Up, false, &mut pressed), Verdict::Pass);
        assert_eq!(judge(Kind::Down, false, &mut pressed), Verdict::Swallow);
        assert_eq!(judge(Kind::Up, true, &mut pressed), Verdict::Pass);
        assert_eq!(judge(Kind::Up, false, &mut pressed), Verdict::Wake);
    }

    #[test]
    fn requests_follow_the_state() {
        let ends = 1_000;
        let timed = State { keep: Keep::For { minutes: 1, ends }, ..Default::default() };
        assert!(!timed.expired(ends - 1) && timed.expired(ends));
        assert!(!State { keep: Keep::Forever, ..Default::default() }.expired(i64::MAX));
        assert_eq!(State::default().request(false), ES_CONTINUOUS);
        let agents = State::default().request(true);
        assert!(agents.contains(ES_SYSTEM_REQUIRED) && !agents.contains(ES_DISPLAY_REQUIRED));
        assert!(timed.request(false).contains(ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED));
        let dark = State { dark: true, ..Default::default() };
        assert!(dark.active() && dark.request(false).contains(ES_SYSTEM_REQUIRED));
        assert!(!dark.request(false).contains(ES_DISPLAY_REQUIRED));
    }

    #[test]
    fn bed_waits_for_the_agents() {
        let since = 1_000_000;
        let s = State { dark: true, bed: Some(since), keep: Keep::For { minutes: 1, ends: since + 60_000 } };
        // nothing runs: the quiet time counts from the click
        assert!(!s.bed_over(since + QUIET_MS - 1, 0) && s.bed_over(since + QUIET_MS, 0));
        let busy = since + 5 * QUIET_MS;
        assert!(!s.bed_over(busy - 1, busy) && s.bed_over(busy, busy));
        assert!(!State { bed: None, ..s }.bed_over(i64::MAX, 0));
        // a timer that runs out leaves the night alone, but ends plain screens off
        let mut night = s;
        night.expire();
        assert_eq!(night, State { keep: Keep::Off, ..s });
        let mut plain = State { bed: None, ..s };
        plain.expire();
        assert_eq!(plain, State::default());
    }

    #[test]
    fn may_put_the_pc_to_sleep() {
        allow_sleep().unwrap();
    }

    fn wait_for(display: u32, secs: u64) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(secs) {
            if DISPLAY.load(SeqCst) == display {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn system_state() -> EXECUTION_STATE {
        let mut v = 0u32;
        unsafe {
            let _ = CallNtPowerInformation(SystemExecutionState, None, 0, Some(&mut v as *mut _ as *mut _), 4);
        }
        EXECUTION_STATE(v)
    }

    /// Asks Windows whether the request arrives. Other programs that keep the
    /// PC awake hide the difference.
    #[test]
    #[ignore]
    fn windows_sees_the_request() {
        start();
        assert!(wait_for(1, 5), "display state not reported");
        let pause = || std::thread::sleep(Duration::from_millis(300));
        let before = system_state();
        keep(None);
        pause();
        let during = system_state();
        stop();
        pause();
        let after = system_state();
        println!("before {before:?}, during {during:?}, after {after:?}");
        assert!(during.contains(ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED));
        assert_eq!(before, after);
        // a timer that has run out ends by itself
        STATE.lock().unwrap().keep = Keep::For { minutes: 1, ends: now_ms() + 500 };
        post(WM_APPLY);
        pause();
        assert!(state().active());
        std::thread::sleep(Duration::from_millis(TICK_MS as u64 + 500));
        assert!(!state().active());
    }

    /// Turns the real screens off for some seconds:
    /// `cargo test screens_stay_off -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn screens_stay_off() {
        start();
        assert!(wait_for(1, 5), "display state not reported");
        screens_off();
        let off = wait_for(0, 6);
        // what an agent that moves the mouse does
        unsafe { light() };
        let came_on = wait_for(1, 3);
        let off_again = wait_for(0, 6);
        let still_dark = state().dark;
        // the same as a press by hand
        post(WM_WAKE);
        let woke = wait_for(1, 6);
        std::thread::sleep(Duration::from_millis(1500));
        let stays_on = DISPLAY.load(SeqCst) == 1;
        println!("off {off}, came on by sent input {came_on}, off again {off_again}, woke {woke}");
        assert!(off && off_again && still_dark && woke && stays_on);
    }
}
