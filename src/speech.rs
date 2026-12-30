//! Speech recognition for dictation: whisper.cpp's server and a Whisper model.
//! Neither ships with the app. Both are downloaded on request to
//! `%LOCALAPPDATA%\agent-pill\dictation`, pinned to one version and checked by SHA-256.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::Cryptography::*;
use windows::Win32::System::JobObjects::*;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/";
const ENGINE_URL: &str = "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/";

pub struct Piece {
    pub id: &'static str,
    pub name: &'static str,
    pub note: &'static str,
    file: &'static str,
    pub size: u64,
    sha256: &'static str,
}

pub const MODELS: [Piece; 4] = [
    Piece {
        id: "base",
        name: "Base",
        note: "Smallest and fastest. Makes more mistakes, most of all outside English.",
        file: "ggml-base-q5_1.bin",
        size: 59_707_625,
        sha256: "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898",
    },
    Piece {
        id: "small",
        name: "Small",
        note: "Good for clear speech. The best choice without an NVIDIA GPU.",
        file: "ggml-small-q5_1.bin",
        size: 190_085_487,
        sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
    },
    Piece {
        id: "turbo",
        name: "Large v3 Turbo",
        note: "Very accurate and fast on a GPU. Slow on the CPU.",
        file: "ggml-large-v3-turbo-q5_0.bin",
        size: 574_041_195,
        sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
    },
    Piece {
        id: "large",
        name: "Large v3",
        note: "The full model, for dialects and difficult audio. Slower than Turbo.",
        file: "ggml-large-v3-q5_0.bin",
        size: 1_081_140_203,
        sha256: "d75795ecff3f83b5faa89d1900604ad8c780abd5739fae406de19f23ecd98ad1",
    },
];

/// When updating the GPU engine, check that the zip contains `cublas64_*.dll`. The CUDA 11.8 zip
/// of b5454 does not and silently runs on the CPU.
pub const ENGINES: [Piece; 2] = [
    Piece {
        id: "gpu",
        name: "GPU",
        note: "",
        file: "whisper-bin-win-cuda-12.4.0-x64.zip",
        size: 735_571_214,
        sha256: "34f872ce724ca1ff0a4afca481853e5ee74250f8cb22153e499f953562846039",
    },
    Piece {
        id: "cpu",
        name: "CPU",
        note: "",
        file: "whisper-bin-x64.zip",
        size: 9_168_428,
        sha256: "ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b",
    },
];

pub fn model(id: &str) -> &'static Piece {
    MODELS.iter().find(|m| m.id == id).unwrap_or(&MODELS[1])
}

pub fn engine(id: &str) -> &'static Piece {
    ENGINES.iter().find(|e| e.id == id).unwrap_or(&ENGINES[1])
}

/// The NVIDIA driver brings this file.
pub fn has_nvidia() -> bool {
    static N: OnceLock<bool> = OnceLock::new();
    *N.get_or_init(|| system32("nvcuda.dll").exists())
}

fn system32(file: &str) -> PathBuf {
    PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into())).join("System32").join(file)
}

// ---------------------------------------------------------------- files

fn dir() -> PathBuf {
    PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into())).join("agent-pill").join("dictation")
}

fn models_dir() -> PathBuf {
    dir().join("models")
}

fn engine_dir(e: &Piece) -> PathBuf {
    dir().join(format!("engine-{}", e.id))
}

fn engine_exe(e: &Piece) -> PathBuf {
    engine_dir(e).join("whisper-server.exe")
}

/// Pieces still to download. Files get their final name only after the check.
fn missing(engine_id: &str, model_id: &str) -> (Option<&'static Piece>, Option<&'static Piece>) {
    let (e, m) = (engine(engine_id), model(model_id));
    ((!engine_exe(e).exists()).then_some(e), (!models_dir().join(m.file).exists()).then_some(m))
}

/// Bytes still to download.
pub fn missing_bytes(engine_id: &str, model_id: &str) -> u64 {
    let (e, m) = missing(engine_id, model_id);
    e.map_or(0, |p| p.size) + m.map_or(0, |p| p.size)
}

pub fn ready(engine_id: &str, model_id: &str) -> bool {
    missing(engine_id, model_id) == (None, None)
}

impl PartialEq for Piece {
    fn eq(&self, other: &Self) -> bool {
        self.file == other.file
    }
}

pub fn disk_bytes() -> u64 {
    fn size(p: &Path) -> u64 {
        let Ok(rd) = std::fs::read_dir(p) else { return 0 };
        rd.flatten().map(|e| e.metadata().map_or(0, |m| if m.is_dir() { size(&e.path()) } else { m.len() })).sum()
    }
    size(&dir())
}

/// Deletes the engine and all models. Ends a running engine first, it locks its files.
pub fn remove_all() -> Result<(), String> {
    end_servers();
    let mut last = String::new();
    for _ in 0..20 {
        match std::fs::remove_dir_all(dir()) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => last = e.to_string(),
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(last)
}

// ---------------------------------------------------------------- download

#[derive(Clone, Default)]
pub struct Download {
    pub running: bool,
    pub done: u64,
    pub total: u64,
    pub unpacking: bool,
    pub error: Option<String>,
}

static DOWNLOAD: Mutex<Download> = Mutex::new(Download { running: false, done: 0, total: 0, unpacking: false, error: None });
static CANCEL: AtomicBool = AtomicBool::new(false);

pub fn download_state() -> Download {
    DOWNLOAD.lock().unwrap().clone()
}

pub fn cancel_download() {
    CANCEL.store(true, SeqCst);
}

/// Downloads what is missing, then calls `done`.
pub fn download(engine_id: &str, model_id: &str, done: impl FnOnce() + Send + 'static) {
    let (e, m) = missing(engine_id, model_id);
    {
        let mut d = DOWNLOAD.lock().unwrap();
        if d.running {
            return;
        }
        *d = Download { running: true, total: missing_bytes(engine_id, model_id), ..Default::default() };
    }
    CANCEL.store(false, SeqCst);
    std::thread::spawn(move || {
        let r = m.map_or(Ok(()), fetch_model).and_then(|_| e.map_or(Ok(()), fetch_engine));
        {
            let mut d = DOWNLOAD.lock().unwrap();
            *d = Download { error: r.err().filter(|_| !CANCEL.load(SeqCst)), ..Default::default() };
        }
        done();
    });
}

fn fetch_model(m: &'static Piece) -> Result<(), String> {
    let target = models_dir().join(m.file);
    let part = models_dir().join(format!("{}.part", m.file));
    fetch(&format!("{MODEL_URL}{}", m.file), &part, m.sha256)?;
    std::fs::rename(&part, &target).map_err(|e| e.to_string())
}

fn fetch_engine(e: &'static Piece) -> Result<(), String> {
    let zip = dir().join(format!("{}.part", e.file));
    fetch(&format!("{ENGINE_URL}{}", e.file), &zip, e.sha256)?;
    DOWNLOAD.lock().unwrap().unpacking = true;
    let tmp = dir().join(format!("engine-{}.tmp", e.id));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    // Windows' own tar reads zip files
    let out = Command::new(system32("tar.exe"))
        .arg("-xf").arg(&zip).arg("-C").arg(&tmp)
        .args(["--strip-components", "1", "Release/*.dll", "Release/whisper-server.exe"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let _ = std::fs::remove_file(&zip);
    let out = out.map_err(|e| format!("tar.exe: {e}"))?;
    if !out.status.success() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(format!("could not unpack the engine: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let _ = std::fs::remove_dir_all(engine_dir(e));
    std::fs::rename(&tmp, engine_dir(e)).map_err(|e| e.to_string())
}

fn fetch(url: &str, to: &Path, sha256: &str) -> Result<(), String> {
    let r = fetch_inner(url, to, sha256);
    if r.is_err() {
        let _ = std::fs::remove_file(to);
    }
    r
}

fn fetch_inner(url: &str, to: &Path, sha256: &str) -> Result<(), String> {
    if let Some(p) = to.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(20)).timeout_read(Duration::from_secs(30)).build();
    let mut body = agent.get(url).call().map_err(|e| e.to_string())?.into_reader();
    let mut file = std::fs::File::create(to).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new()?;
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        if CANCEL.load(SeqCst) {
            return Err("cancelled".into());
        }
        let n = body.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        hash.add(&buf[..n]);
        DOWNLOAD.lock().unwrap().done += n as u64;
    }
    if hash.hex() != sha256 {
        return Err("the downloaded file is damaged, try again".into());
    }
    Ok(())
}

struct Sha256(BCRYPT_HASH_HANDLE);

impl Sha256 {
    fn new() -> Result<Sha256, String> {
        let mut h = BCRYPT_HASH_HANDLE::default();
        unsafe { BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut h, None, None, 0) }.ok().map_err(|e| e.message())?;
        Ok(Sha256(h))
    }
    fn add(&mut self, data: &[u8]) {
        unsafe {
            let _ = BCryptHashData(self.0, data, 0);
        }
    }
    fn hex(self) -> String {
        let mut out = [0u8; 32];
        unsafe {
            let _ = BCryptFinishHash(self.0, &mut out, 0);
        }
        out.iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl Drop for Sha256 {
    fn drop(&mut self) {
        unsafe {
            let _ = BCryptDestroyHash(self.0);
        }
    }
}

// ---------------------------------------------------------------- engine process

/// Windows ends every process in this job together with the app, also after a crash.
fn job() -> Option<HANDLE> {
    static JOB: OnceLock<isize> = OnceLock::new();
    let h = *JOB.get_or_init(|| unsafe {
        let Ok(job) = CreateJobObjectW(None, None) else { return 0 };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let _ = SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const _, std::mem::size_of_val(&info) as u32);
        job.0 as isize
    });
    (h != 0).then_some(HANDLE(h as *mut _))
}

fn end_servers() {
    if let Some(j) = job() {
        unsafe {
            let _ = TerminateJobObject(j, 0);
        }
    }
}

/// A running engine with a loaded model. Answers only on this PC, under a random path.
pub struct Server {
    child: Child,
    url: String,
    pub used: Instant,
    pub engine: String,
    pub model: String,
    no_gpu: Arc<AtomicBool>,
    last_line: Arc<Mutex<String>>,
    up: bool,
}

impl Server {
    /// Starts the engine and returns at once; the model loads in the meantime.
    pub fn start(engine_id: &str, model_id: &str) -> Result<Server, String> {
        let (e, m) = (engine(engine_id), model(model_id));
        let port = std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
        let mut secret = [0u8; 16];
        unsafe { BCryptGenRandom(None, &mut secret, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.ok().map_err(|e| e.message())?;
        let path: String = std::iter::once("/".to_string()).chain(secret.iter().map(|b| format!("{b:02x}"))).collect();
        let threads = std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).clamp(2, 8));
        let mut child = Command::new(engine_exe(e))
            // the model by file name: the engine misreads folders with umlauts
            .current_dir(models_dir())
            .args(["-m", m.file, "--host", "127.0.0.1", "--port", &port.to_string(), "--request-path", &path])
            .args(["-t", &threads.to_string(), "-nt", "-sns"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("could not start the speech engine: {e}"))?;
        if let Some(j) = job() {
            unsafe {
                let _ = AssignProcessToJobObject(j, HANDLE(child.as_raw_handle()));
            }
        }
        let no_gpu = Arc::new(AtomicBool::new(false));
        let last_line = Arc::new(Mutex::new(String::new()));
        if let Some(err) = child.stderr.take() {
            let (no_gpu, last_line) = (no_gpu.clone(), last_line.clone());
            std::thread::spawn(move || {
                for line in BufReader::new(err).split(b'\n').map_while(Result::ok) {
                    let line = String::from_utf8_lossy(&line).trim().to_string();
                    if line.contains("no GPU found") {
                        no_gpu.store(true, SeqCst);
                    }
                    if !line.is_empty() {
                        *last_line.lock().unwrap() = line;
                    }
                }
            });
        }
        Ok(Server {
            child,
            url: format!("http://127.0.0.1:{port}{path}"),
            used: Instant::now(),
            engine: engine_id.into(),
            model: model_id.into(),
            no_gpu,
            last_line,
            up: false,
        })
    }

    fn wait_ready(&mut self) -> Result<(), String> {
        let start = Instant::now();
        while !self.up {
            if let Ok(Some(_)) = self.child.try_wait() {
                return Err(format!("the speech engine stopped: {}", self.last_line.lock().unwrap()));
            }
            if start.elapsed() > Duration::from_secs(60) {
                return Err("the speech engine did not start within a minute".into());
            }
            self.up = ureq::get(&format!("{}/health", self.url)).timeout(Duration::from_secs(2)).call().is_ok();
            if !self.up {
                std::thread::sleep(Duration::from_millis(40));
            }
        }
        // the engine would go on with the CPU, many times slower
        if self.engine == "gpu" && self.no_gpu.load(SeqCst) {
            return Err("the engine cannot use the NVIDIA GPU. Update its driver, or choose CPU in Settings.".into());
        }
        Ok(())
    }

    /// `samples`: 16 kHz mono. `lang`: a Whisper language code or "auto".
    pub fn transcribe(&mut self, samples: &[i16], lang: &str) -> Result<String, String> {
        self.wait_ready()?;
        self.used = Instant::now();
        const B: &str = "agent-pill-7d1f0c52b9";
        let mut body = Vec::with_capacity(samples.len() * 2 + 600);
        for (k, v) in [("response_format", "json"), ("language", lang)] {
            body.extend(format!("--{B}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n").bytes());
        }
        body.extend(format!("--{B}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\n").bytes());
        body.extend(wav(samples));
        body.extend(format!("\r\n--{B}--\r\n").bytes());
        let text = ureq::post(&format!("{}/inference", self.url))
            .timeout(Duration::from_secs(600))
            .set("Content-Type", &format!("multipart/form-data; boundary={B}"))
            .send_bytes(&body)
            .map_err(|e| e.to_string())?
            .into_string()
            .map_err(|e| e.to_string())?;
        self.used = Instant::now();
        let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        v["text"].as_str().map(str::to_string).ok_or_else(|| v["error"].as_str().unwrap_or("no text in the answer").to_string())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 16 kHz mono WAV. Whisper needs about a second of audio, so short clips get silence at the end.
fn wav(samples: &[i16]) -> Vec<u8> {
    let n = samples.len().max(19_200);
    let bytes = (n * 2) as u32;
    let mut w = Vec::with_capacity(44 + n * 2);
    w.extend(b"RIFF");
    w.extend((36 + bytes).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes()); // PCM
    w.extend(1u16.to_le_bytes()); // mono
    w.extend(16_000u32.to_le_bytes());
    w.extend(32_000u32.to_le_bytes());
    w.extend(2u16.to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend(bytes.to_le_bytes());
    w.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    w.resize(44 + n * 2, 0);
    w
}

/// One line of text, without Whisper's descriptions of sounds like "[BLANK_AUDIO]" or "(music)".
pub fn clean(raw: &str, swiss: bool) -> String {
    let t = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let only_sound = [('[', ']'), ('(', ')'), ('*', '*')].iter().any(|&(a, b)| t.len() > 1 && t.starts_with(a) && t.ends_with(b) && !t[1..t.len() - 1].contains([a, b]));
    if only_sound || !t.chars().any(char::is_alphanumeric) {
        return String::new();
    }
    if swiss { t.replace('ß', "ss").replace('ẞ', "SS") } else { t }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_like_everyone_else() {
        let mut h = Sha256::new().unwrap();
        h.add(b"a");
        h.add(b"bc");
        assert_eq!(h.hex(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn short_clips_are_padded() {
        let w = wav(&[1, 2, 3]);
        assert_eq!(w.len(), 44 + 38_400);
        assert_eq!(u32::from_le_bytes(w[40..44].try_into().unwrap()), 38_400);
        assert_eq!(&w[44..50], &[1, 0, 2, 0, 3, 0]);
        assert_eq!(wav(&[0; 20_000]).len(), 44 + 40_000);
    }

    #[test]
    fn cleans_the_text() {
        assert_eq!(clean(" Hello there.\n How are you?\n", false), "Hello there. How are you?");
        assert_eq!(clean(" Die Straße.", true), "Die Strasse.");
        assert_eq!(clean(" Die Straße.", false), "Die Straße.");
        for sound in ["[BLANK_AUDIO]", " (Musik)\n", "*lacht*", " ... ", ""] {
            assert_eq!(clean(sound, false), "");
        }
        assert_eq!(clean("(a) or (b)", false), "(a) or (b)");
    }

    /// Set LOCALAPPDATA to an empty folder and SPEECH_WAV to a 16 kHz mono recording.
    /// SPEECH_ENGINE and SPEECH_MODEL choose what to download (default: the smallest).
    #[test]
    #[ignore]
    fn downloads_and_transcribes() {
        let var = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.into());
        let (e, m) = (var("SPEECH_ENGINE", "cpu"), var("SPEECH_MODEL", "base"));
        if !ready(&e, &m) {
            let (tx, rx) = std::sync::mpsc::channel();
            download(&e, &m, move || tx.send(()).unwrap());
            rx.recv().unwrap();
            assert_eq!(download_state().error, None);
        }
        assert!(ready(&e, &m));
        let samples: Vec<i16> = std::fs::read(var("SPEECH_WAV", "")).unwrap()[44..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        let t = Instant::now();
        let mut s = Server::start(&e, &m).unwrap();
        for round in ["with model load", "warm"] {
            let t2 = if round == "warm" { Instant::now() } else { t };
            let text = clean(&s.transcribe(&samples, "auto").unwrap(), true);
            println!("{e} {m} {round}: {} ms: {text}", t2.elapsed().as_millis());
            assert!(text.split(' ').count() > 5);
        }
        let short = s.transcribe(&samples[..4000], "auto").unwrap();
        println!("quarter of a second: {short:?}");
    }

    #[test]
    fn unknown_ids_fall_back_to_the_small_ones() {
        assert_eq!(model("x").id, "small");
        assert_eq!(engine("x").id, "cpu");
    }
}
