//! Puts dictated text where the user types: pastes it into the focused text
//! field, or leaves it on the clipboard when there is none.

use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Marks our own key presses for the dictation key hook.
pub const OWN_INPUT: usize = 0xA6E7_0001;
const CF_UNICODETEXT: u32 = 13;
/// Apps read the clipboard some time after Ctrl+V.
const RESTORE_AFTER: Duration = Duration::from_millis(500);
const MAX_BACKUP: usize = 64 << 20;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    Text,
    NoText,
    /// The app does not say. Paste, but keep the text on the clipboard.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Pasted,
    Copied,
    Both,
}

// ---------------------------------------------------------------- what has the focus

struct Focus {
    kind: i32,
    class: String,
    /// Class of the foreground window.
    window: String,
    /// From the value pattern, if the element has one.
    read_only: Option<bool>,
    text_pattern: bool,
    caret: bool,
}

#[allow(non_upper_case_globals)]
fn classify(f: &Focus) -> Target {
    if matches!(f.window.as_str(), "ConsoleWindowClass" | "mintty" | "CASCADIA_HOSTING_WINDOW_CLASS") || f.class == "TermControl" {
        return Target::Text;
    }
    if matches!(f.window.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd") && UIA_CONTROLTYPE_ID(f.kind) != UIA_EditControlTypeId {
        return Target::NoText;
    }
    let editable = f.read_only != Some(true);
    match UIA_CONTROLTYPE_ID(f.kind) {
        UIA_EditControlTypeId | UIA_DocumentControlTypeId if !editable => Target::NoText,
        UIA_EditControlTypeId => Target::Text,
        _ if f.caret => Target::Text,
        UIA_DocumentControlTypeId if f.text_pattern => Target::Text,
        // spreadsheet cells
        UIA_ComboBoxControlTypeId | UIA_DataItemControlTypeId if f.read_only == Some(false) => Target::Text,
        UIA_ButtonControlTypeId | UIA_CheckBoxControlTypeId | UIA_ComboBoxControlTypeId | UIA_HyperlinkControlTypeId | UIA_ImageControlTypeId
        | UIA_ListControlTypeId | UIA_ListItemControlTypeId | UIA_MenuControlTypeId | UIA_MenuBarControlTypeId | UIA_MenuItemControlTypeId
        | UIA_RadioButtonControlTypeId | UIA_SliderControlTypeId | UIA_SplitButtonControlTypeId | UIA_TabControlTypeId | UIA_TabItemControlTypeId
        | UIA_ToolBarControlTypeId | UIA_TreeControlTypeId | UIA_TreeItemControlTypeId => Target::NoText,
        _ => Target::Unknown,
    }
}

fn class_of(h: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..n])
}

unsafe fn focus() -> windows::core::Result<Focus> {
    let window = class_of(GetForegroundWindow());
    let mut gui = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    let caret = GetGUIThreadInfo(0, &mut gui).is_ok() && !gui.hwndCaret.is_invalid();
    let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
    let el = uia.GetFocusedElement()?;
    Ok(Focus {
        kind: el.CurrentControlType()?.0,
        class: el.CurrentClassName().map(|s| s.to_string()).unwrap_or_default(),
        window,
        read_only: el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).and_then(|p| p.CurrentIsReadOnly()).ok().map(|b| b.as_bool()),
        text_pattern: el.GetCurrentPattern(UIA_TextPatternId).is_ok(),
        caret,
    })
}

/// Asks what has the focus. The call goes into the other app, which may hang, so it runs apart.
/// The first question also makes browsers switch their accessibility on.
pub fn target() -> Target {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let t = focus().map_or(Target::Unknown, |f| classify(&f));
        if com {
            CoUninitialize();
        }
        let _ = tx.send(t);
    });
    rx.recv_timeout(Duration::from_millis(800)).unwrap_or(Target::Unknown)
}

// ---------------------------------------------------------------- clipboard

struct Clipboard;

impl Clipboard {
    fn open() -> Result<Clipboard, String> {
        // another app may have it open for a moment
        for _ in 0..25 {
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(Clipboard);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err("another app blocks the clipboard".into())
    }

    fn put(&self, format: u32, data: &[u8]) -> Result<(), String> {
        unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1)).map_err(|e| e.message())?;
            let p = GlobalLock(h) as *mut u8;
            if p.is_null() {
                let _ = GlobalFree(Some(h));
                return Err("no memory for the clipboard".into());
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            let _ = GlobalUnlock(h);
            SetClipboardData(format, Some(HANDLE(h.0))).map(|_| ()).map_err(|e| {
                let _ = GlobalFree(Some(h));
                e.message()
            })
        }
    }

    fn put_text(&self, t: &str) -> Result<(), String> {
        let bytes: Vec<u8> = t.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        self.put(CF_UNICODETEXT, &bytes)
    }

    /// Keeps this content out of the clipboard history (Win+V) and the cloud clipboard.
    fn put_private_mark(&self) {
        let f = unsafe { RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")) };
        if f != 0 {
            let _ = self.put(f, &[0; 4]);
        }
    }

    /// All formats that are plain memory. Windows makes the bitmap formats again from CF_DIB.
    /// None when there is too much to keep.
    fn backup(&self) -> Option<Vec<(u32, Vec<u8>)>> {
        let mut out = vec![];
        let mut total = 0;
        let mut f = 0;
        unsafe {
            loop {
                f = EnumClipboardFormats(f);
                if f == 0 {
                    return Some(out);
                }
                // bitmap, metafiles, palette, owner display, private and GDI ranges hold no memory
                if matches!(f, 2 | 3 | 9 | 14 | 0x80..=0x8e | 0x200..=0x3ff) {
                    continue;
                }
                let Ok(h) = GetClipboardData(f) else { continue };
                let h = HGLOBAL(h.0);
                let size = GlobalSize(h);
                total += size;
                if total > MAX_BACKUP {
                    return None;
                }
                let p = GlobalLock(h) as *const u8;
                if !p.is_null() {
                    out.push((f, std::slice::from_raw_parts(p, size).to_vec()));
                    let _ = GlobalUnlock(h);
                }
            }
        }
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn copy(text: &str) -> Result<(), String> {
    let c = Clipboard::open()?;
    unsafe { EmptyClipboard() }.map_err(|e| e.message())?;
    c.put_text(text)
}

// ---------------------------------------------------------------- paste

fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if vk == VK_INSERT {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    let scan = unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) } as u16;
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: OWN_INPUT } } }
}

fn press_paste() -> Result<(), String> {
    // a held Shift or Alt would turn Ctrl+V into another shortcut
    let start = Instant::now();
    let held = || [VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, VK_LCONTROL].iter().any(|k| unsafe { GetAsyncKeyState(k.0 as i32) } < 0);
    while held() && start.elapsed() < Duration::from_secs(1) {
        std::thread::sleep(Duration::from_millis(15));
    }
    let mintty = class_of(unsafe { GetForegroundWindow() }) == "mintty";
    let (m, k) = if mintty { (VK_LSHIFT, VK_INSERT) } else { (VK_LCONTROL, VK_V) };
    let inputs = [key(m, false), key(k, false), key(k, true), key(m, true)];
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() { Ok(()) } else { Err("Windows did not accept the key press".into()) }
}

pub fn insert(text: &str) -> Result<Outcome, String> {
    match target() {
        Target::NoText => copy(text).map(|_| Outcome::Copied),
        Target::Unknown => {
            copy(text)?;
            press_paste().map(|_| Outcome::Both)
        }
        Target::Text => {
            let backup = {
                let c = Clipboard::open()?;
                let backup = c.backup();
                unsafe { EmptyClipboard() }.map_err(|e| e.message())?;
                // a space, so that the next dictation does not stick to this one
                c.put_text(&format!("{text} "))?;
                if backup.is_some() {
                    c.put_private_mark();
                }
                backup
            };
            let ours = unsafe { GetClipboardSequenceNumber() };
            press_paste()?;
            let Some(backup) = backup else { return Ok(Outcome::Both) };
            std::thread::sleep(RESTORE_AFTER);
            // not when something else was copied in the meantime
            if unsafe { GetClipboardSequenceNumber() } == ours {
                let c = Clipboard::open()?;
                unsafe { EmptyClipboard() }.map_err(|e| e.message())?;
                for (f, data) in &backup {
                    let _ = c.put(*f, data);
                }
                if !backup.is_empty() {
                    c.put_private_mark();
                }
            }
            Ok(Outcome::Pasted)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(kind: UIA_CONTROLTYPE_ID, read_only: Option<bool>) -> Focus {
        Focus { kind: kind.0, class: String::new(), window: "SomeApp".into(), read_only, text_pattern: false, caret: false }
    }

    #[test]
    fn finds_text_fields() {
        assert_eq!(classify(&f(UIA_EditControlTypeId, Some(false))), Target::Text);
        assert_eq!(classify(&f(UIA_EditControlTypeId, None)), Target::Text);
        assert_eq!(classify(&Focus { text_pattern: true, ..f(UIA_DocumentControlTypeId, None) }), Target::Text);
        assert_eq!(classify(&Focus { caret: true, ..f(UIA_PaneControlTypeId, None) }), Target::Text);
        assert_eq!(classify(&f(UIA_DataItemControlTypeId, Some(false))), Target::Text);
        assert_eq!(classify(&Focus { window: "ConsoleWindowClass".into(), ..f(UIA_WindowControlTypeId, None) }), Target::Text);
    }

    #[test]
    fn copies_where_nothing_can_be_typed() {
        // a web page without a focused field is a read-only document
        assert_eq!(classify(&Focus { text_pattern: true, ..f(UIA_DocumentControlTypeId, Some(true)) }), Target::NoText);
        assert_eq!(classify(&Focus { caret: true, ..f(UIA_EditControlTypeId, Some(true)) }), Target::NoText);
        assert_eq!(classify(&f(UIA_ButtonControlTypeId, None)), Target::NoText);
        assert_eq!(classify(&f(UIA_ListItemControlTypeId, None)), Target::NoText);
        assert_eq!(classify(&Focus { window: "Progman".into(), ..f(UIA_PaneControlTypeId, None) }), Target::NoText);
    }

    /// Opens a small window with a text field and a button for about two seconds.
    /// Presses keys only while that window is in front.
    #[test]
    #[ignore]
    fn pastes_into_a_real_text_field() {
        unsafe {
            let read = || Clipboard::open().unwrap().backup().unwrap();
            let before = read();
            let win = CreateWindowExW(WS_EX_TOPMOST, w!("STATIC"), w!("Agent Pill test"), WS_POPUP | WS_VISIBLE | WS_BORDER, 200, 200, 360, 80, None, None, None, None).unwrap();
            let child = |class, y| CreateWindowExW(WINDOW_EX_STYLE(0), class, w!(""), WS_CHILD | WS_VISIBLE | WS_TABSTOP, 5, y, 340, 26, Some(win), None, None, None).unwrap();
            let (edit, button) = (child(w!("EDIT"), 5), child(w!("BUTTON"), 38));
            // Windows gives the foreground only to a process that got input last
            SendInput(&[key(VK_LMENU, false), key(VK_LMENU, true)], std::mem::size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(win);
            let run = |focus: HWND, text: &'static str| {
                let _ = SetFocus(Some(focus));
                assert_eq!(GetForegroundWindow(), win, "the test window is not in front");
                let t = std::thread::spawn(move || insert(text));
                let mut msg = MSG::default();
                while !t.is_finished() {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                t.join().unwrap().unwrap()
            };
            let typed = run(edit, "Grüsse 1");
            let mut buf = [0u16; 64];
            let n = GetWindowTextW(edit, &mut buf) as usize;
            let restored = read();
            let copied = run(button, "Grüsse 2");
            let after = Clipboard::open().unwrap().backup().unwrap();
            let _ = DestroyWindow(win);
            // give the clipboard back before any check can fail
            {
                let c = Clipboard::open().unwrap();
                EmptyClipboard().unwrap();
                before.iter().for_each(|(f, d)| c.put(*f, d).unwrap());
            }
            assert_eq!(typed, Outcome::Pasted);
            assert_eq!(String::from_utf16_lossy(&buf[..n]), "Grüsse 1 ");
            assert!(before.iter().all(|x| restored.contains(x)), "the old clipboard is not back");
            assert_eq!(copied, Outcome::Copied);
            let text: Vec<u8> = "Grüsse 2\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
            assert!(after.iter().any(|(f, d)| *f == CF_UNICODETEXT && d.starts_with(&text)));
        }
    }

    #[test]
    fn does_both_when_the_app_does_not_say() {
        assert_eq!(classify(&f(UIA_PaneControlTypeId, None)), Target::Unknown);
        assert_eq!(classify(&f(UIA_CustomControlTypeId, None)), Target::Unknown);
    }
}
