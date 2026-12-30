//! Records the default microphone as 16 kHz mono, in memory only.

use std::sync::atomic::{AtomicU32, AtomicU8, Ordering::SeqCst};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

pub const RATE: usize = 16_000;
/// People let go of the key while they still say the last syllable.
const TAIL: Duration = Duration::from_millis(150);

const RUN: u8 = 0;
const FINISH: u8 = 1;
const DISCARD: u8 = 2;

/// Loudness of the last moment, 0 to 5 bars.
static LEVEL: AtomicU32 = AtomicU32::new(0);

pub fn level() -> u8 {
    LEVEL.load(SeqCst) as u8
}

pub struct Recording {
    stop: Arc<AtomicU8>,
    thread: JoinHandle<Result<Vec<i16>, String>>,
}

pub fn start() -> Recording {
    LEVEL.store(0, SeqCst);
    let stop = Arc::new(AtomicU8::new(RUN));
    let s = stop.clone();
    let thread = std::thread::spawn(move || unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let r = record(&s).map_err(|e| message(&e));
        if com {
            CoUninitialize();
        }
        r
    });
    Recording { stop, thread }
}

impl Recording {
    /// True when the microphone failed before the end.
    pub fn failed(&self) -> bool {
        self.thread.is_finished()
    }

    pub fn finish(self) -> Result<Vec<i16>, String> {
        self.stop.store(FINISH, SeqCst);
        self.thread.join().unwrap_or_else(|_| Err("the recording failed".into()))
    }

    pub fn discard(self) {
        self.stop.store(DISCARD, SeqCst);
    }
}

fn message(e: &windows::core::Error) -> String {
    match e.code().0 as u32 {
        0x8007_0005 => "Windows blocks the microphone. Allow it in Windows Settings → Privacy → Microphone.".into(),
        0x8007_0490 => "no microphone found".into(),
        _ => format!("microphone: {}", e.message()),
    }
}

unsafe fn record(stop: &AtomicU8) -> windows::core::Result<Vec<i16>> {
    let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let client: IAudioClient = devices.GetDefaultAudioEndpoint(eCapture, eConsole)?.Activate(CLSCTX_ALL, None)?;
    let format = WAVEFORMATEX {
        wFormatTag: 1, // PCM
        nChannels: 1,
        nSamplesPerSec: RATE as u32,
        nAvgBytesPerSec: RATE as u32 * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    // Windows converts from the format of the device
    let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 10_000_000, 0, &format, None)?;
    let capture: IAudioCaptureClient = client.GetService()?;
    client.Start()?;
    let mut out: Vec<i16> = Vec::with_capacity(RATE * 30);
    let mut until: Option<Instant> = None;
    loop {
        match stop.load(SeqCst) {
            DISCARD => return Ok(vec![]),
            FINISH => {
                if *until.get_or_insert_with(|| Instant::now() + TAIL) <= Instant::now() {
                    break;
                }
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(10));
        while capture.GetNextPacketSize()? > 0 {
            let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
            capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                out.resize(out.len() + frames as usize, 0);
            } else {
                out.extend_from_slice(std::slice::from_raw_parts(data as *const i16, frames as usize));
            }
            capture.ReleaseBuffer(frames)?;
        }
        let recent = &out[out.len().saturating_sub(RATE / 10)..];
        LEVEL.store(bars(rms(recent)) as u32, SeqCst);
    }
    let _ = client.Stop();
    Ok(out)
}

fn rms(s: &[i16]) -> f32 {
    if s.is_empty() {
        return 0.0;
    }
    (s.iter().map(|&x| (x as f32 / 32768.0).powi(2)).sum::<f32>() / s.len() as f32).sqrt()
}

/// One bar per 8 dB, from -54 dB.
fn bars(rms: f32) -> u8 {
    let db = 20.0 * rms.max(1e-6).log10();
    ((db + 54.0) / 8.0).ceil().clamp(0.0, 5.0) as u8
}

/// Whisper invents sentences for silence, so silence must not reach it.
pub fn is_silent(samples: &[i16]) -> bool {
    samples.chunks(RATE / 20).all(|c| rms(c) < 0.002)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_silence_from_speech() {
        let tone = |amp: f32| -> Vec<i16> { (0..RATE).map(|i| ((i as f32 * 0.17).sin() * amp * 32768.0) as i16).collect() };
        assert!(is_silent(&[]));
        assert!(is_silent(&vec![0; RATE]));
        assert!(is_silent(&tone(0.001)));
        assert!(!is_silent(&tone(0.02)));
        let mut word = vec![0; RATE * 3];
        word.extend(&tone(0.02)[..RATE / 5]);
        assert!(!is_silent(&word));
    }

    /// Opens the real microphone for a second. Prints only the length.
    #[test]
    #[ignore]
    fn records_the_microphone() {
        let r = start();
        std::thread::sleep(Duration::from_secs(1));
        assert!(!r.failed());
        let n = r.finish().unwrap().len();
        println!("{n} samples");
        assert!((RATE * 8 / 10..RATE * 13 / 10).contains(&n));
    }

    #[test]
    fn level_grows_with_the_loudness() {
        assert_eq!(bars(0.0), 0);
        assert_eq!(bars(1.0), 5);
        let steps: Vec<u8> = [0.001, 0.004, 0.01, 0.03, 0.08, 0.2].map(bars).to_vec();
        assert!(steps.windows(2).all(|w| w[0] <= w[1]), "{steps:?}");
    }
}
