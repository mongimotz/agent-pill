//! Records the default microphone as 16 kHz mono, in memory only.

use std::sync::atomic::{AtomicU8, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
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

pub const BANDS: usize = 9;
/// Samples per spectrum (32 ms).
const WINDOW: usize = 512;
/// Band edges in Hz, wider towards the top like hearing.
const EDGES: [f32; BANDS + 1] = [90.0, 180.0, 300.0, 460.0, 700.0, 1050.0, 1600.0, 2400.0, 3700.0, 6000.0];

/// Loudness per frequency band of the last moment, low to high, 0 to 255.
static SPECTRUM: Mutex<[u8; BANDS]> = Mutex::new([0; BANDS]);

pub fn spectrum() -> [u8; BANDS] {
    *SPECTRUM.lock().unwrap()
}

pub struct Recording {
    stop: Arc<AtomicU8>,
    thread: JoinHandle<Result<Vec<i16>, String>>,
}

pub fn start() -> Recording {
    *SPECTRUM.lock().unwrap() = [0; BANDS];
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
    let mut meter = Meter::new();
    let mut measured = 0;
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
        if out.len() >= measured + RATE / 40 {
            measured = out.len();
            *SPECTRUM.lock().unwrap() = meter.next(&out[out.len().saturating_sub(WINDOW)..]);
        }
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

/// The moving bars: they jump up with the voice and fall back slowly.
struct Meter {
    /// One turn of the cosine, so that the transform needs no trigonometry.
    cos: Vec<f32>,
    shown: [f32; BANDS],
}

impl Meter {
    fn new() -> Meter {
        Meter { cos: (0..WINDOW).map(|i| (std::f32::consts::TAU * i as f32 / WINDOW as f32).cos()).collect(), shown: [0.0; BANDS] }
    }

    fn next(&mut self, samples: &[i16]) -> [u8; BANDS] {
        let now = self.bands(samples);
        for (s, n) in self.shown.iter_mut().zip(now) {
            *s = if n > *s { *s + (n - *s) * 0.7 } else { *s + (n - *s) * 0.25 };
        }
        self.shown.map(|v| (v * 255.0) as u8)
    }

    /// Loudness per band, 0 to 1.
    fn bands(&self, samples: &[i16]) -> [f32; BANDS] {
        if samples.len() < WINDOW {
            return [0.0; BANDS];
        }
        // Hann window
        let x: Vec<f32> = samples[..WINDOW].iter().zip(&self.cos).map(|(&s, c)| s as f32 / 32768.0 * (0.5 - 0.5 * c)).collect();
        std::array::from_fn(|b| {
            let bin = |hz: f32| (hz * WINDOW as f32 / RATE as f32).round() as usize;
            let power: f32 = (bin(EDGES[b])..bin(EDGES[b + 1]))
                .map(|k| {
                    let (mut re, mut im) = (0.0, 0.0);
                    for (n, v) in x.iter().enumerate() {
                        re += v * self.cos[k * n % WINDOW];
                        im += v * self.cos[(k * n + WINDOW / 4) % WINDOW];
                    }
                    re * re + im * im
                })
                .sum();
            let db = 10.0 * (power.max(1e-12) * (4.0 / WINDOW as f32).powi(2)).log10();
            // voices get quieter towards the top, about 2.5 dB per band
            ((db + 2.5 * b as f32 + 58.0) / 40.0).clamp(0.0, 1.0)
        })
    }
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

    fn sine(hz: f32, amp: f32) -> Vec<i16> {
        (0..WINDOW).map(|i| ((i as f32 * std::f32::consts::TAU * hz / RATE as f32).sin() * amp * 32768.0) as i16).collect()
    }

    #[test]
    fn each_tone_moves_its_own_bar() {
        let m = Meter::new();
        for b in 0..BANDS {
            let v = m.bands(&sine((EDGES[b] * EDGES[b + 1]).sqrt(), 0.02));
            let top = (0..BANDS).max_by(|&i, &j| v[i].total_cmp(&v[j])).unwrap();
            assert_eq!(top, b, "{v:?}");
        }
    }

    #[test]
    fn bars_jump_up_and_fall_slowly() {
        let mut m = Meter::new();
        assert_eq!(m.next(&[0; WINDOW]), [0; BANDS]);
        assert_eq!(m.next(&[]), [0; BANDS]);
        let up = m.next(&sine(560.0, 0.1))[3];
        let down = m.next(&[0; WINDOW])[3];
        assert!(up > 100 && down > up / 2 && down < up, "{up} {down}");
    }
}
