//! The Whisper models, and turning sound into text with them. Everything
//! runs on the processor, so the graphics card stays free for the AI model.

use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperError};

use crate::recorder::{loudness, WHISPER_RATE};

const SOURCE: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main";
/// Below this nobody spoke, and Whisper would make words up.
const SILENCE: f32 = 0.003;
/// Whisper refuses less than a second.
const MIN_SAMPLES: usize = WHISPER_RATE as usize * 11 / 10;

pub struct File {
    name: &'static str,
    pub bytes: u64,
    sha256: &'static str,
}

pub struct Model {
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    /// What it takes to load it and to write something down.
    memory_mb: u64,
    english: File,
    /// `None` when one file does all languages.
    all: Option<File>,
}

pub const MODELS: [Model; 4] = [
    Model {
        id: "turbo",
        name: "Large v3 Turbo",
        about: "Most accurate, slowest",
        memory_mb: 1700,
        english: File { name: "ggml-large-v3-turbo-q5_0.bin", bytes: 574_041_195, sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2" },
        all: None,
    },
    Model {
        id: "small",
        name: "Small",
        about: "Good, and lighter",
        memory_mb: 800,
        english: File { name: "ggml-small.en-q5_1.bin", bytes: 190_098_681, sha256: "bfdff4894dcb76bbf647d56263ea2a96645423f1669176f4844a1bf8e478ad30" },
        all: Some(File { name: "ggml-small-q5_1.bin", bytes: 190_085_487, sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb" }),
    },
    Model {
        id: "base",
        name: "Base",
        about: "Fast, for simple sentences",
        memory_mb: 500,
        english: File { name: "ggml-base.en.bin", bytes: 147_964_211, sha256: "a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002" },
        all: Some(File { name: "ggml-base.bin", bytes: 147_951_465, sha256: "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe" }),
    },
    Model {
        id: "tiny",
        name: "Tiny",
        about: "Fastest, most mistakes",
        memory_mb: 400,
        english: File { name: "ggml-tiny.en.bin", bytes: 77_704_715, sha256: "921e4cf8686fdd993dcd081a5da5b6c365bfde1162e72b08d75ac75289920b1f" },
        all: Some(File { name: "ggml-tiny.bin", bytes: 77_691_713, sha256: "be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21" }),
    },
];

pub fn model(id: &str) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.id == id)
}

impl Model {
    /// Whisper ends the whole program when it gets no memory, so this has to
    /// be asked before it starts.
    pub fn check_memory(&self) -> Result<(), String> {
        let free = free_memory_mb();
        if free >= self.memory_mb {
            return Ok(());
        }
        Err(format!(
            "Not enough memory for {}: it needs {:.1} GB and Windows has {:.1} GB left. Close a big program or pick a smaller voice model.",
            self.name,
            self.memory_mb as f64 / 1000.0,
            free as f64 / 1000.0,
        ))
    }

    pub fn file(&self, detects_language: bool) -> &File {
        self.all.as_ref().filter(|_| detects_language).unwrap_or(&self.english)
    }
}

impl File {
    pub fn path(&self, home: &Path) -> PathBuf {
        home.join("whisper").join(self.name)
    }

    pub fn is_installed(&self, home: &Path) -> bool {
        self.path(home).metadata().is_ok_and(|m| m.len() == self.bytes)
    }

    /// The file only gets its real name once its checksum is right.
    pub async fn download(&self, home: &Path, on_progress: impl Fn(u64)) -> Result<(), String> {
        let path = self.path(home);
        let part = path.with_extension("part");
        let failed = |e: std::io::Error| format!("The model could not be saved: {e}");
        tokio::fs::create_dir_all(home.join("whisper")).await.map_err(failed)?;
        let result = self.fetch(&part, on_progress).await;
        if let Err(problem) = result {
            // A leftover is overwritten by the next try anyway.
            let _ = tokio::fs::remove_file(&part).await;
            return Err(problem);
        }
        tokio::fs::rename(&part, &path).await.map_err(failed)
    }

    async fn fetch(&self, part: &Path, on_progress: impl Fn(u64)) -> Result<(), String> {
        let lost = |e: reqwest::Error| format!("The download stopped: {}", e.without_url());
        let answer = reqwest::get(format!("{SOURCE}/{}", self.name)).await.and_then(reqwest::Response::error_for_status).map_err(lost)?;
        let failed = |e: std::io::Error| format!("The model could not be saved: {e}");
        let mut file = tokio::fs::File::create(part).await.map_err(failed)?;
        let (mut body, mut hash, mut done, mut told) = (answer.bytes_stream(), Sha256::new(), 0, 0);
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(lost)?;
            file.write_all(&chunk).await.map_err(failed)?;
            hash.update(&chunk);
            done += chunk.len() as u64;
            if done - told > self.bytes / 100 {
                told = done;
                on_progress(done);
            }
        }
        file.flush().await.map_err(failed)?;
        let sha256: String = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
        if sha256 == self.sha256 { Ok(()) } else { Err("The download was damaged. Please try again.".into()) }
    }
}

/// What programs can still reserve. Windows can run out of this while there
/// is still free RAM.
#[cfg(windows)]
fn free_memory_mb() -> u64 {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: the structure is ours and says how long it is.
    match unsafe { GlobalMemoryStatusEx(&mut status) } {
        Ok(()) => status.ullAvailPageFile / 1_000_000,
        // Not knowing is no reason to refuse.
        Err(_) => u64::MAX,
    }
}

#[cfg(not(windows))]
fn free_memory_mb() -> u64 {
    u64::MAX
}

pub fn load(path: &Path) -> Result<WhisperContext, String> {
    whisper_rs::install_logging_hooks();
    let mut parameters = WhisperContextParameters::default();
    parameters.use_gpu(false);
    WhisperContext::new_with_params(path, parameters).map_err(|e| format!("The voice model could not be loaded: {e}"))
}

/// How much Whisper looks at, in steps of 20 ms. It normally looks at 30
/// seconds, however short the recording is, which takes several times longer.
/// With too small a window it repeats itself.
fn window(samples: usize) -> i32 {
    const FULL: usize = 1500;
    /// Single words need more than sentences.
    const SHORT: usize = WHISPER_RATE as usize * 3;
    const MARGIN: usize = 128;
    (samples * 50 / WHISPER_RATE as usize + MARGIN).clamp(if samples < SHORT { 768 } else { 512 }, FULL) as i32
}

/// Cuts long recordings where it is quietest, between 15 and 25 seconds.
/// Whisper would cut after 30 seconds, also in the middle of a sentence.
fn split(sound: &[f32]) -> Vec<&[f32]> {
    const RATE: usize = WHISPER_RATE as usize;
    const PAUSE: usize = RATE * 3 / 10;
    let (mut rest, mut parts) = (sound, Vec::new());
    while rest.len() > 25 * RATE {
        let starts = (15 * RATE..25 * RATE - PAUSE).step_by(RATE / 20);
        let quietest = starts.min_by(|a, b| loudness(&rest[*a..a + PAUSE]).total_cmp(&loudness(&rest[*b..b + PAUSE])));
        let (part, after) = rest.split_at(quietest.unwrap_or(20 * RATE) + PAUSE / 2);
        parts.push(part);
        rest = after;
    }
    parts.push(rest);
    parts
}

/// `words` are names that are likely to be said, so that they are spelled
/// right.
pub fn transcribe(context: &WhisperContext, sound: &[f32], detects_language: bool, words: &str) -> Result<String, String> {
    let is_spoken = |part: &&[f32]| part.chunks(WHISPER_RATE as usize / 10).any(|p| loudness(p) > SILENCE);
    let parts: Vec<_> = split(sound).into_iter().filter(is_spoken).collect();
    if parts.is_empty() {
        return Err("Nothing was heard. Check which microphone Windows uses.".into());
    }
    let texts: Result<Vec<_>, _> = parts.into_iter().map(|part| write_down(context, part, detects_language, words)).collect();
    let text = texts.map_err(|e| format!("Your words could not be written down: {e}"))?.join(" ").trim().to_string();
    if text.is_empty() { Err("No words were heard.".into()) } else { Ok(text) }
}

fn write_down(context: &WhisperContext, sound: &[f32], detects_language: bool, words: &str) -> Result<String, WhisperError> {
    let mut sound = sound.to_vec();
    sound.resize(sound.len().max(MIN_SAMPLES), 0.0);
    let mut parameters = FullParams::new(SamplingStrategy::BeamSearch { beam_size: 5, patience: -1.0 });
    parameters.set_language(Some(if detects_language { "auto" } else { "en" }));
    parameters.set_initial_prompt(words);
    parameters.set_no_timestamps(true);
    parameters.set_suppress_nst(true);
    parameters.set_print_progress(false);
    parameters.set_print_realtime(false);
    // More threads than real cores make the computer slow.
    let threads = std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).max(1));
    parameters.set_n_threads(threads as i32);
    parameters.set_audio_ctx(window(sound.len()));
    // Nobody says more than this, so it can only be repetition.
    parameters.set_max_tokens((sound.len() * 10 / WHISPER_RATE as usize + 20) as i32);
    let mut state = context.create_state()?;
    state.full(parameters, &sound)?;
    let parts: Result<Vec<_>, _> = state.as_iter().map(|segment| segment.to_str_lossy().map(|t| t.trim().to_string())).collect();
    Ok(parts?.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_is_not_sent_to_the_model_and_files_fit_the_language() {
        let small = model("small").unwrap();
        assert!(small.file(false).name.contains(".en") && !small.file(true).name.contains(".en"));
        assert_eq!(model("turbo").unwrap().file(true).name, model("turbo").unwrap().file(false).name);
        assert!(model("huge").is_none());
        assert!(free_memory_mb() > 0);
        let greedy = Model { id: "", name: "Big", about: "", memory_mb: u64::MAX, english: File { name: "", bytes: 0, sha256: "" }, all: None };
        assert!(cfg!(not(windows)) || greedy.check_memory().unwrap_err().contains("Not enough memory for Big"));
        assert_eq!((window(16_000), window(16_000 * 4), window(16_000 * 10), window(16_000 * 60)), (768, 512, 628, 1500));
        let mut long = vec![0.5; 16_000 * 40];
        long[16_000 * 18..16_000 * 19].fill(0.0);
        let parts: Vec<_> = split(&long).iter().map(|p| p.len() / 16_000).collect();
        assert_eq!(parts, [18, 21]);
    }

    /// Reads `VOICE_MODEL` and every .wav in `VOICE_FOLDER` (16 kHz, 16 bit,
    /// one channel).
    #[test]
    #[ignore = "needs a model and recordings"]
    fn writes_down_recordings() {
        let started = std::time::Instant::now();
        let context = load(Path::new(&std::env::var("VOICE_MODEL").unwrap())).unwrap();
        println!("FREE {}", free_memory_mb());
        println!("LOAD {:.2}", started.elapsed().as_secs_f32());
        assert!(transcribe(&context, &[0.0; 32_000], false, "").is_err());
        let words = std::env::var("VOICE_WORDS").unwrap_or_default();
        let mut files: Vec<_> = std::fs::read_dir(std::env::var("VOICE_FOLDER").unwrap()).unwrap().map(|f| f.unwrap().path()).collect();
        files.sort();
        for file in files.iter().filter(|f| f.extension().is_some_and(|e| e == "wav")) {
            let bytes = std::fs::read(file).unwrap();
            let start = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
            let sound: Vec<f32> = bytes[start..].chunks_exact(2).map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0).collect();
            let (seconds, started) = (sound.len() as f32 / 16_000.0, std::time::Instant::now());
            let text = transcribe(&context, &sound, false, &words).unwrap();
            println!("HEARD\t{}\t{seconds:.1}\t{:.2}\t{text}", file.file_stem().unwrap().to_string_lossy(), started.elapsed().as_secs_f32());
        }
    }
}
