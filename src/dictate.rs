//! Dictate anywhere: hold a key, talk, release it. Off by default. While it is
//! off there is no key hook, no thread and no download.
//!
//! Three threads while it is on: the key hook, one that runs the recording, and
//! one that owns the speech engine and inserts the text. The engine starts when
//! the key is held and ends after `UNLOAD_AFTER`, which frees the GPU memory.

use crate::insert::{self, Outcome, OWN_INPUT};
use crate::settings::Settings;
use crate::{mic, speech};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// A shorter press is an ordinary key press.
const MIN_HOLD: Duration = Duration::from_millis(300);
const MAX_LENGTH: Duration = Duration::from_secs(300);
const UNLOAD_AFTER: Duration = Duration::from_secs(300);

pub struct Key {
    pub id: &'static str,
    pub name: &'static str,
    vk: VIRTUAL_KEY,
    /// Ctrl stays usable for shortcuts. The other keys do nothing else while dictation is on.
    swallow: bool,
}

pub const KEYS: [Key; 4] = [
    Key { id: "rctrl", name: "Right Ctrl", vk: VK_RCONTROL, swallow: false },
    Key { id: "f8", name: "F8", vk: VK_F8, swallow: true },
    Key { id: "f9", name: "F9", vk: VK_F9, swallow: true },
    Key { id: "pause", name: "Pause", vk: VK_PAUSE, swallow: true },
];

/// Whisper language codes, except "de-ch": German with ss instead of ß.
pub const LANGUAGES: [(&str, &str); 9] = [
    ("auto", "Detect"),
    ("en", "English"),
    ("de", "German"),
    ("de-ch", "German (Switzerland)"),
    ("fr", "French"),
    ("it", "Italian"),
    ("es", "Spanish"),
    ("pt", "Portuguese"),
    ("nl", "Dutch"),
];

// ---------------------------------------------------------------- status for the pill

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Idle,
    Listening(Instant),
    Busy,
    Note { text: String, warn: bool, until: Instant },
}

static STATUS: Mutex<Status> = Mutex::new(Status::Idle);

pub fn status() -> Status {
    let mut s = STATUS.lock().unwrap();
    if matches!(&*s, Status::Note { until, .. } if *until <= Instant::now()) {
        *s = Status::Idle;
    }
    s.clone()
}

fn set(s: Status) {
    *STATUS.lock().unwrap() = s;
}

/// From the engine thread: a new recording may already run.
fn set_unless_listening(new: Status) {
    let mut s = STATUS.lock().unwrap();
    if !matches!(*s, Status::Listening(_)) {
        *s = new;
    }
}

fn note(text: &str) -> Status {
    Status::Note { text: text.into(), warn: false, until: Instant::now() + Duration::from_millis(1800) }
}

fn failed(error: String) -> Status {
    crate::notify("⚠ Dictation failed".into(), crate::capitalize(&error));
    Status::Note { text: "Dictation failed".into(), warn: true, until: Instant::now() + Duration::from_secs(4) }
}

// ---------------------------------------------------------------- on and off

#[derive(Clone, Default)]
struct Config {
    engine: String,
    model: String,
    lang: String,
}

static CONFIG: Mutex<Config> = Mutex::new(Config { engine: String::new(), model: String::new(), lang: String::new() });
static KEY: AtomicUsize = AtomicUsize::new(0);
/// Id of the hook thread while dictation runs.
static RUNNING: Mutex<Option<u32>> = Mutex::new(None);
static EVENTS: Mutex<Option<Sender<Event>>> = Mutex::new(None);

/// Applies the settings. Dictation runs only when it is on, not paused and everything is downloaded.
pub fn configure(s: &Settings) {
    let mut running = RUNNING.lock().unwrap();
    *CONFIG.lock().unwrap() = Config { engine: s.dictate_engine.clone(), model: s.dictate_model.clone(), lang: s.dictate_lang.clone() };
    KEY.store(KEYS.iter().position(|k| k.id == s.dictate_key).unwrap_or(0), SeqCst);
    let want = s.dictate && !s.dictate_paused && speech::ready(&s.dictate_engine, &s.dictate_model);
    if want && running.is_none() {
        let (tx, rx) = channel();
        *EVENTS.lock().unwrap() = Some(tx);
        std::thread::spawn(move || record_loop(rx));
        *running = start_hook();
        if running.is_none() {
            *EVENTS.lock().unwrap() = None;
            set(failed("Windows did not allow the key hook".into()));
        }
    } else if !want {
        if let Some(id) = running.take() {
            unsafe {
                let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        // the other threads end when their channel closes
        *EVENTS.lock().unwrap() = None;
    }
}

/// Stops dictation, then deletes the engine and all models.
pub fn remove_files(s: &Settings) {
    configure(&Settings { dictate: false, ..s.clone() });
    std::thread::spawn(|| {
        if let Err(e) = speech::remove_all() {
            crate::notify("⚠ Could not remove the dictation files".into(), e);
        }
    });
}

/// What Settings shows.
#[derive(Clone, Default)]
pub struct View {
    pub nvidia: bool,
    pub missing: u64,
    pub disk: u64,
    pub download: speech::Download,
}

pub fn view(s: &Settings) -> View {
    View {
        nvidia: speech::has_nvidia(),
        missing: speech::missing_bytes(&s.dictate_engine, &s.dictate_model),
        disk: speech::disk_bytes(),
        download: speech::download_state(),
    }
}

// ---------------------------------------------------------------- the key

#[derive(Clone, Copy, Debug, PartialEq)]
enum Event {
    Start,
    Stop,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hold {
    Up,
    Down,
    /// Another key came in between, so it was a shortcut. Wait for the release.
    Spent,
}

static HOLD: Mutex<Hold> = Mutex::new(Hold::Up);

fn judge(hold: &mut Hold, is_key: bool, down: bool) -> Option<Event> {
    match (*hold, is_key, down) {
        (Hold::Up, true, true) => {
            *hold = Hold::Down;
            Some(Event::Start)
        }
        (Hold::Down, true, false) => {
            *hold = Hold::Up;
            Some(Event::Stop)
        }
        (Hold::Spent, true, false) => {
            *hold = Hold::Up;
            None
        }
        (Hold::Down, false, true) => {
            *hold = Hold::Spent;
            Some(Event::Cancel)
        }
        _ => None,
    }
}

unsafe extern "system" fn key_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        if k.dwExtraInfo != OWN_INPUT {
            let key = &KEYS[KEY.load(SeqCst)];
            let is_key = k.vkCode == key.vk.0 as u32;
            let down = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let event = judge(&mut HOLD.lock().unwrap(), is_key, down);
            if let (Some(e), Some(tx)) = (event, EVENTS.lock().unwrap().as_ref()) {
                let _ = tx.send(e);
            }
            if is_key && key.swallow {
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

fn start_hook() -> Option<u32> {
    let (tx, rx) = channel();
    std::thread::spawn(move || unsafe {
        *HOLD.lock().unwrap() = Hold::Up;
        let mut msg = MSG::default();
        // creates the message queue, so that WM_QUIT can arrive
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        let module: Option<HINSTANCE> = GetModuleHandleW(None).ok().map(Into::into);
        let Ok(hook) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), module, 0) else {
            let _ = tx.send(None);
            return;
        };
        let _ = tx.send(Some(GetCurrentThreadId()));
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
        let _ = UnhookWindowsHookEx(hook);
    });
    rx.recv().ok().flatten()
}

/// The release is lost when Windows switches to the lock screen or an admin prompt.
fn release_lost() -> bool {
    let key = &KEYS[KEY.load(SeqCst)];
    !key.swallow && unsafe { GetAsyncKeyState(key.vk.0 as i32) } >= 0
}

// ---------------------------------------------------------------- recording

enum Job {
    /// The key is held: load the model while the user talks.
    Warm,
    Audio(Vec<i16>),
}

fn record_loop(events: Receiver<Event>) {
    let (jobs, rx) = channel();
    std::thread::spawn(move || engine_loop(rx));
    let mut rec: Option<(mic::Recording, Instant, bool)> = None;
    loop {
        let event = if rec.is_some() {
            events.recv_timeout(Duration::from_millis(50))
        } else {
            events.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        let stop = match event {
            Ok(Event::Start) => {
                if let Some((r, ..)) = rec.replace((mic::start(), Instant::now(), false)) {
                    r.discard();
                }
                false
            }
            Ok(Event::Stop) => true,
            Ok(Event::Cancel) => {
                if let Some((r, ..)) = rec.take() {
                    r.discard();
                    set(Status::Idle);
                }
                false
            }
            Err(RecvTimeoutError::Timeout) => {
                let Some((r, since, warm)) = rec.as_mut() else { continue };
                if !*warm && since.elapsed() >= MIN_HOLD {
                    *warm = true;
                    set(Status::Listening(*since));
                    let _ = jobs.send(Job::Warm);
                    // makes a browser build its accessibility tree in time for the paste
                    std::thread::spawn(insert::target);
                }
                let lost = *warm && release_lost();
                if lost {
                    *HOLD.lock().unwrap() = Hold::Up;
                }
                lost || since.elapsed() >= MAX_LENGTH || r.failed()
            }
            Err(RecvTimeoutError::Disconnected) => {
                if let Some((r, ..)) = rec.take() {
                    r.discard();
                }
                set(Status::Idle);
                return;
            }
        };
        if !stop {
            continue;
        }
        let Some((r, since, _)) = rec.take() else { continue };
        if since.elapsed() < MIN_HOLD && !r.failed() {
            r.discard();
            continue;
        }
        set(Status::Busy);
        match r.finish() {
            Ok(audio) if mic::is_silent(&audio) => set(note("Nothing heard")),
            Ok(audio) => {
                let _ = jobs.send(Job::Audio(audio));
            }
            Err(e) => set(failed(e)),
        }
    }
}

// ---------------------------------------------------------------- engine

fn engine_loop(jobs: Receiver<Job>) {
    let mut server: Option<speech::Server> = None;
    loop {
        match jobs.recv_timeout(Duration::from_secs(20)) {
            Ok(Job::Warm) => {
                // an error comes back with the audio
                let _ = ensure(&mut server);
            }
            Ok(Job::Audio(audio)) => {
                let s = match transcribe(&mut server, &audio) {
                    Ok(t) if t.is_empty() => note("Nothing heard"),
                    Ok(t) => match insert::insert(&t) {
                        Ok(Outcome::Pasted) => Status::Idle,
                        Ok(Outcome::Copied) => note("Copied"),
                        Ok(Outcome::Both) => note("Pasted and copied"),
                        Err(e) => failed(e),
                    },
                    Err(e) => failed(e),
                };
                set_unless_listening(s);
            }
            Err(RecvTimeoutError::Timeout) => {
                if server.as_ref().is_some_and(|s| s.used.elapsed() >= UNLOAD_AFTER) {
                    server = None;
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn ensure(server: &mut Option<speech::Server>) -> Result<&mut speech::Server, String> {
    let c = CONFIG.lock().unwrap().clone();
    if server.as_ref().is_some_and(|s| s.engine != c.engine || s.model != c.model) {
        *server = None;
    }
    if server.is_none() {
        *server = Some(speech::Server::start(&c.engine, &c.model)?);
    }
    server.as_mut().ok_or_else(String::new)
}

fn transcribe(server: &mut Option<speech::Server>, audio: &[i16]) -> Result<String, String> {
    let lang = CONFIG.lock().unwrap().lang.clone();
    let swiss = lang == "de-ch";
    let code = if swiss { "de" } else { lang.as_str() };
    let reused = server.is_some();
    let mut r = ensure(server)?.transcribe(audio, code);
    if r.is_err() {
        *server = None;
        // it may have crashed since the last time
        if reused {
            r = ensure(server)?.transcribe(audio, code);
        }
    }
    r.map(|t| speech::clean(&t, swiss))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(keys: &[(bool, bool)]) -> Vec<Event> {
        let mut h = Hold::Up;
        keys.iter().filter_map(|&(is_key, down)| judge(&mut h, is_key, down)).collect()
    }

    #[test]
    fn records_while_the_key_is_held() {
        // Windows repeats the press while the key is held
        assert_eq!(play(&[(true, true), (true, true), (true, true), (true, false)]), [Event::Start, Event::Stop]);
    }

    #[test]
    fn a_shortcut_is_not_a_dictation() {
        let shortcut = [(true, true), (false, true), (false, false), (true, true), (true, false)];
        assert_eq!(play(&shortcut), [Event::Start, Event::Cancel]);
        let again = [&shortcut[..], &[(true, true), (true, false)]].concat();
        assert_eq!(play(&again), [Event::Start, Event::Cancel, Event::Start, Event::Stop]);
    }

    /// Needs dictation to be downloaded on this PC. Opens the microphone for a moment, inserts nothing.
    #[test]
    #[ignore]
    fn pausing_ends_the_engine() {
        let engines = || {
            let out = std::process::Command::new("tasklist").args(["/FI", "IMAGENAME eq whisper-server.exe", "/NH"]).output().unwrap();
            String::from_utf8_lossy(&out.stdout).matches("whisper-server").count()
        };
        let before = engines();
        // F8: its release is never taken as lost, so nothing gets transcribed
        let on = Settings { dictate: true, dictate_key: "f8".into(), ..Settings::default() };
        configure(&on);
        let send = |e| EVENTS.lock().unwrap().as_ref().expect("not running").send(e).unwrap();
        send(Event::Start);
        std::thread::sleep(Duration::from_millis(1500));
        let held = engines();
        send(Event::Cancel);
        std::thread::sleep(Duration::from_millis(200));
        let idle = engines();
        configure(&Settings { dictate_paused: true, ..on });
        std::thread::sleep(Duration::from_millis(500));
        let paused = engines();
        println!("engines: before {before}, held {held}, idle {idle}, paused {paused}");
        assert_eq!((held, idle, paused), (before + 1, before + 1, before));
        assert!(EVENTS.lock().unwrap().is_none() && RUNNING.lock().unwrap().is_none());
    }

    /// Holds the real Right Ctrl for a moment, then cancels with F24.
    #[test]
    #[ignore]
    fn the_hook_sees_the_key() {
        let (tx, rx) = channel();
        *EVENTS.lock().unwrap() = Some(tx);
        let id = start_hook().expect("no hook");
        let press = |vk: VIRTUAL_KEY, up: bool| unsafe {
            let flags = KEYEVENTF_EXTENDEDKEY | if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
            keybd_event(vk.0 as u8, 0x1d, flags, 0);
            std::thread::sleep(Duration::from_millis(80));
        };
        press(VK_RCONTROL, false);
        let lost = release_lost();
        press(VK_F24, false);
        press(VK_F24, true);
        press(VK_RCONTROL, true);
        let seen: Vec<Event> = rx.try_iter().collect();
        unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)).unwrap() };
        println!("{seen:?}, release lost while held: {lost}");
        assert_eq!(seen, [Event::Start, Event::Cancel]);
        assert!(!lost);
    }

    #[test]
    fn a_key_released_while_talking_does_not_cancel() {
        assert_eq!(play(&[(false, true), (true, true), (false, false), (true, false)]), [Event::Start, Event::Stop]);
    }
}
