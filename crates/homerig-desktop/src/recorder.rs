//! Records the microphone as the sound Whisper wants: one channel, 16 kHz.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};

pub const WHISPER_RATE: u32 = 16_000;
/// Longer recordings stop growing here.
const MAX_SECONDS: usize = 300;
const NO_MICROPHONE: &str = "No microphone was found. Check the sound settings of Windows.";

type Sound = Arc<Mutex<Vec<f32>>>;

pub struct Recorder {
    sound: Sound,
    rate: u32,
    /// Dropping it ends the recording.
    stop: Sender<()>,
    thread: JoinHandle<()>,
}

impl Recorder {
    /// `on_level` gets the loudness, from 0 to 1, about ten times a second.
    pub fn start(on_level: impl FnMut(f32) + Send + 'static) -> Result<Self, String> {
        let sound = Sound::default();
        let (stop, stopped) = mpsc::channel();
        let (ready, is_ready) = mpsc::channel();
        let kept = sound.clone();
        // The recording cannot move between threads, so one thread owns it.
        let thread = std::thread::spawn(move || record(kept, on_level, &ready, &stopped));
        let rate = is_ready.recv().map_err(|_| "The microphone could not be opened.")??;
        Ok(Self { sound, rate, stop, thread })
    }

    pub fn finish(self) -> Vec<f32> {
        drop(self.stop);
        // A crashed recording still leaves what was heard until then.
        let _ = self.thread.join();
        let sound = std::mem::take(&mut *self.sound.lock().unwrap_or_else(PoisonError::into_inner));
        resample(&sound, self.rate)
    }
}

fn record(sound: Sound, on_level: impl FnMut(f32) + Send + 'static, ready: &Sender<Result<u32, String>>, stopped: &Receiver<()>) {
    let opened = open(sound, on_level);
    let rate = opened.as_ref().map(|(_, rate)| *rate).map_err(Clone::clone);
    if ready.send(rate).is_ok() && opened.is_ok() {
        // Ends with an error once the other side is dropped, which is the sign to stop.
        let _ = stopped.recv();
    }
}

fn open(sound: Sound, on_level: impl FnMut(f32) + Send + 'static) -> Result<(Stream, u32), String> {
    let device = cpal::default_host().default_input_device().ok_or(NO_MICROPHONE)?;
    let supported = device.default_input_config().map_err(|e| format!("The microphone could not be used: {e}"))?;
    let config: StreamConfig = supported.config();
    let stream = match supported.sample_format() {
        SampleFormat::F32 => listen::<f32>(&device, &config, sound, on_level),
        SampleFormat::I16 => listen::<i16>(&device, &config, sound, on_level),
        SampleFormat::I32 => listen::<i32>(&device, &config, sound, on_level),
        other => return Err(format!("The microphone uses a format that is not supported: {other}")),
    };
    let stream = stream.map_err(|e| format!("The microphone could not be opened. Windows may not allow apps to use it: {e}"))?;
    stream.play().map_err(|e| format!("The microphone did not start: {e}"))?;
    Ok((stream, config.sample_rate))
}

fn listen<T: SizedSample>(
    device: &cpal::Device,
    config: &StreamConfig,
    sound: Sound,
    mut on_level: impl FnMut(f32) + Send + 'static,
) -> Result<Stream, cpal::BuildStreamError>
where
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels.max(1));
    let rate = config.sample_rate as usize;
    let mut recent = Vec::new();
    let heard = move |data: &[T], _: &cpal::InputCallbackInfo| {
        let mono: Vec<f32> = data.chunks(channels).map(|frame| frame.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / frame.len() as f32).collect();
        let mut sound = sound.lock().unwrap_or_else(PoisonError::into_inner);
        if sound.len() < rate * MAX_SECONDS {
            sound.extend_from_slice(&mono);
        }
        recent.extend(mono);
        if recent.len() >= rate / 10 {
            on_level((loudness(&recent) * 8.0).min(1.0));
            recent.clear();
        }
    };
    device.build_input_stream(config, heard, |error| eprintln!("the microphone had a problem: {error}"), None)
}

pub fn loudness(sound: &[f32]) -> f32 {
    (sound.iter().map(|s| s * s).sum::<f32>() / sound.len().max(1) as f32).sqrt()
}

/// Changes the rate with a windowed sinc, which also removes the tones that
/// are too high for the new rate and would come back as noise.
fn resample(sound: &[f32], rate: u32) -> Vec<f32> {
    if rate == WHISPER_RATE {
        return sound.to_vec();
    }
    const LOBES: f64 = 16.0;
    let step = f64::from(rate) / f64::from(WHISPER_RATE);
    let width = step.max(1.0);
    let reach = LOBES * width;
    let weight = |distance: f64| {
        let x = distance / width;
        let sinc = if x.abs() < 1e-9 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
        sinc * (0.5 + 0.5 * (std::f64::consts::PI * distance / reach).cos()) / width
    };
    let count = (sound.len() as f64 / step) as usize;
    (0..count)
        .map(|index| {
            let center = index as f64 * step;
            let first = (center - reach).ceil().max(0.0) as usize;
            let last = ((center + reach).floor() as usize).min(sound.len().saturating_sub(1));
            (first..=last).map(|i| f64::from(sound[i]) * weight(i as f64 - center)).sum::<f64>() as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hertz: f32, rate: u32) -> Vec<f32> {
        (0..rate).map(|i| (i as f32 / rate as f32 * hertz * std::f32::consts::TAU).sin()).collect()
    }

    #[test]
    fn resampling_keeps_speech_and_drops_what_is_too_high() {
        for rate in [44_100, 48_000, 8_000] {
            let speech = resample(&tone(1_000.0, rate), rate);
            assert!(speech.len().abs_diff(16_000) <= 1);
            assert!((loudness(&speech) - 0.707).abs() < 0.01, "{rate}: {}", loudness(&speech));
        }
        assert!(loudness(&resample(&tone(12_000.0, 48_000), 48_000)) < 0.01);
    }
}
