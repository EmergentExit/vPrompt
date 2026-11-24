//! cpal-based recorder (default input device or one selected by name).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use crate::platform::{Captured, PlatformError, Recorder, Result, err};

pub struct CpalRecorder {
    device_name: Option<String>,
    // cpal::Stream is !Send; the recorder lives on the thread that created it.
    stream: Option<cpal::Stream>,
    buf: Arc<Mutex<Vec<f32>>>,
    level: Arc<AtomicU32>,
    /// Level-meter mode: the callback updates the level but never grows `buf`
    /// (the onboarding mic test can run for a while without unbounded memory).
    level_only: Arc<AtomicBool>,
    rate: u32,
    channels: u16,
}

impl CpalRecorder {
    /// `device_name = None` selects the default input device.
    pub fn new(device_name: Option<String>) -> Self {
        Self {
            device_name,
            stream: None,
            buf: Arc::new(Mutex::new(Vec::new())),
            level: Arc::new(AtomicU32::new(0)),
            level_only: Arc::new(AtomicBool::new(false)),
            rate: 0,
            channels: 0,
        }
    }

    fn pick_device(&self) -> Result<cpal::Device> {
        let host = cpal::default_host();
        if let Some(want) = &self.device_name {
            if let Ok(devs) = host.input_devices() {
                for d in devs {
                    if d.description().map(|x| x.name() == want).unwrap_or(false) {
                        return Ok(d);
                    }
                }
            }
            // Selected device vanished: fall back to the default input.
        }
        host.default_input_device()
            .ok_or_else(|| PlatformError("no input device".into()))
    }
}

fn build<T>(
    dev: &cpal::Device,
    cfg: &cpal::StreamConfig,
    buf: Arc<Mutex<Vec<f32>>>,
    level: Arc<AtomicU32>,
    level_only: Arc<AtomicBool>,
) -> Result<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    dev.build_input_stream(
        cfg.clone(),
        move |data: &[T], _| {
            let conv: Vec<f32> = data.iter().map(|&x| f32::from_sample_(x)).collect();
            if !conv.is_empty() {
                let rms = (conv.iter().map(|x| x * x).sum::<f32>() / conv.len() as f32).sqrt();
                level.store(rms.min(1.0).to_bits(), Ordering::Relaxed);
            }
            if !level_only.load(Ordering::Relaxed) {
                if let Ok(mut b) = buf.lock() {
                    b.extend_from_slice(&conv);
                }
            }
        },
        |e| crate::logging::warn(&format!("audio stream error: {e}")),
        None,
    )
    .map_err(|e| err("build input stream", e))
}

impl CpalRecorder {
    fn start_mode(&mut self, level_only: bool) -> Result<()> {
        if self.stream.is_some() {
            return Ok(());
        }
        let dev = self.pick_device()?;
        let sup = dev
            .default_input_config()
            .map_err(|e| err("default input config", e))?;
        let fmt = sup.sample_format();
        let cfg = sup.config();
        self.rate = cfg.sample_rate;
        self.channels = cfg.channels;
        self.buf.lock().unwrap().clear();
        self.level.store(0, Ordering::Relaxed);
        // Level-only mode must never grow the sample buffer.
        self.level_only.store(level_only, Ordering::Relaxed);
        if level_only {
            self.buf.lock().unwrap().shrink_to_fit();
        }
        let (b, l, lo) = (self.buf.clone(), self.level.clone(), self.level_only.clone());
        let stream = match fmt {
            SampleFormat::F32 => build::<f32>(&dev, &cfg, b, l, lo)?,
            SampleFormat::I16 => build::<i16>(&dev, &cfg, b, l, lo)?,
            SampleFormat::U16 => build::<u16>(&dev, &cfg, b, l, lo)?,
            other => return Err(PlatformError(format!("unsupported sample format {other:?}"))),
        };
        stream.play().map_err(|e| err("start stream", e))?;
        self.stream = Some(stream);
        Ok(())
    }
}

impl Recorder for CpalRecorder {
    fn start(&mut self) -> Result<()> {
        self.start_mode(false)
    }

    fn start_level_only(&mut self) -> Result<()> {
        self.start_mode(true)
    }

    fn stop(&mut self) -> Result<Captured> {
        // Dropping the stream stops the callbacks.
        if self.stream.take().is_none() {
            return Err(PlatformError("recorder not started".into()));
        }
        self.level.store(0, Ordering::Relaxed);
        let samples = std::mem::take(&mut *self.buf.lock().unwrap());
        Ok(Captured { samples, rate: self.rate, channels: self.channels })
    }

    fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }
}
