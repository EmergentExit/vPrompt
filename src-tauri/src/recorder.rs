//! The cpal recorder is not `Send`: it lives on one dedicated thread and is
//! driven over a channel. The current level is mirrored into an atomic.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use crate::flow::AudioSource;
use crate::platform::{Captured, Recorder};

const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
const LEVEL_POLL: Duration = Duration::from_millis(30);

enum Cmd {
    Start(mpsc::Sender<Result<(), String>>),
    StartLevelOnly(mpsc::Sender<Result<(), String>>),
    Stop(mpsc::Sender<Result<Captured, String>>),
    SetDevice(Option<String>),
}

pub struct RecorderThread {
    tx: mpsc::Sender<Cmd>,
    level: Arc<AtomicU32>,
}

impl RecorderThread {
    /// `make` builds the recorder on the recorder thread (it may not be Send).
    pub fn spawn<R, F>(device: Option<String>, make: F) -> Self
    where
        R: Recorder + 'static,
        F: Fn(Option<String>) -> R + Send + 'static,
    {
        let (tx, rx) = mpsc::channel::<Cmd>();
        let level = Arc::new(AtomicU32::new(0));
        let lv = level.clone();
        std::thread::Builder::new()
            .name("vprompt-recorder".into())
            .spawn(move || {
                let mut rec = make(device);
                let mut active = false;
                loop {
                    match rx.recv_timeout(LEVEL_POLL) {
                        Ok(Cmd::Start(reply)) => {
                            let r = rec.start().map_err(|e| e.to_string());
                            active = r.is_ok();
                            let _ = reply.send(r);
                        }
                        Ok(Cmd::StartLevelOnly(reply)) => {
                            let r = rec.start_level_only().map_err(|e| e.to_string());
                            active = r.is_ok();
                            let _ = reply.send(r);
                        }
                        Ok(Cmd::Stop(reply)) => {
                            active = false;
                            lv.store(0, Ordering::Relaxed);
                            let _ = reply.send(rec.stop().map_err(|e| e.to_string()));
                        }
                        Ok(Cmd::SetDevice(d)) => {
                            if active {
                                let _ = rec.stop();
                                active = false;
                            }
                            rec = make(d);
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            if active {
                                lv.store(rec.level().to_bits(), Ordering::Relaxed);
                            }
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
            })
            .expect("spawn recorder thread");
        Self { tx, level }
    }

    /// Switch input device (takes effect for the next recording).
    pub fn set_device(&self, device: Option<String>) {
        let _ = self.tx.send(Cmd::SetDevice(device));
    }

    fn call<T>(&self, cmd: impl FnOnce(mpsc::Sender<Result<T, String>>) -> Cmd) -> Result<T, String> {
        let (rtx, rrx) = mpsc::channel();
        self.tx.send(cmd(rtx)).map_err(|_| "recorder thread gone".to_string())?;
        rrx.recv_timeout(REPLY_TIMEOUT).map_err(|_| "recorder did not answer".to_string())?
    }
}

impl AudioSource for RecorderThread {
    fn start(&self) -> Result<(), String> {
        self.call(Cmd::Start)
    }
    fn start_level_only(&self) -> Result<(), String> {
        self.call(Cmd::StartLevelOnly)
    }
    fn stop(&self) -> Result<Captured, String> {
        self.call(Cmd::Stop)
    }
    fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    /// Not Send (Rc), like the cpal recorder.
    struct NotSend {
        _rc: Rc<()>,
        dev: Option<String>,
        on: bool,
    }
    impl Recorder for NotSend {
        fn start(&mut self) -> crate::platform::Result<()> {
            self.on = true;
            Ok(())
        }
        fn stop(&mut self) -> crate::platform::Result<Captured> {
            let was = std::mem::replace(&mut self.on, false);
            if !was {
                return Err(crate::platform::PlatformError("not started".into()));
            }
            let n = self.dev.as_deref().map_or(1, str::len);
            Ok(Captured { samples: vec![0.5; n], rate: 16_000, channels: 1 })
        }
        fn level(&self) -> f32 {
            if self.on { 0.5 } else { 0.0 }
        }
    }

    #[test]
    fn proxies_to_thread_owned_recorder() {
        let r = RecorderThread::spawn(None, |dev| NotSend { _rc: Rc::new(()), dev, on: false });
        assert!(r.stop().is_err());
        r.start().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(r.level(), 0.5);
        assert_eq!(r.stop().unwrap().samples.len(), 1);
        assert_eq!(r.level(), 0.0);
        r.set_device(Some("abc".into()));
        r.start().unwrap();
        assert_eq!(r.stop().unwrap().samples.len(), 3);
    }
}
