//! Job Object that kills our child processes (llama-server) when vPrompt exits,
//! including crashes and Task Manager kills: the kernel closes the job handle
//! with the process, and `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` takes the children
//! down with it.

use std::os::windows::io::AsRawHandle;
use std::process::Child;
use std::sync::OnceLock;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
};
use windows::core::PCWSTR;

use crate::platform::{PlatformError, Result, err};

pub struct KillOnCloseJob(HANDLE);

// A job handle is a kernel handle; using it from any thread is fine.
unsafe impl Send for KillOnCloseJob {}
unsafe impl Sync for KillOnCloseJob {}

const INFO_LEN: u32 = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;

impl KillOnCloseJob {
    /// A new (unnamed, non-inheritable) job that kills its processes when closed.
    pub fn new() -> Result<Self> {
        // SAFETY: plain Win32 calls on a handle we own; `info` outlives the call.
        unsafe {
            let h = CreateJobObjectW(None, PCWSTR::null()).map_err(|e| err("CreateJobObjectW", e))?;
            let job = Self(h); // closed by Drop on the error path below
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(h, JobObjectExtendedLimitInformation, &info as *const _ as *const _, INFO_LEN)
                .map_err(|e| err("SetInformationJobObject", e))?;
            Ok(job)
        }
    }

    pub fn assign(&self, child: &Child) -> Result<()> {
        // SAFETY: the child's process handle stays valid while `child` is borrowed.
        unsafe { AssignProcessToJobObject(self.0, HANDLE(child.as_raw_handle())) }
            .map_err(|e| err("AssignProcessToJobObject", e))
    }

    /// True when `child` belongs to this job.
    pub fn contains(&self, child: &Child) -> bool {
        let mut inside = windows::core::BOOL(0);
        // SAFETY: valid handles; `inside` is a writable BOOL.
        let ok = unsafe { IsProcessInJob(HANDLE(child.as_raw_handle()), Some(self.0), &mut inside) };
        ok.is_ok() && inside.as_bool()
    }

    /// True when the kill-on-close limit is set.
    pub fn kills_on_close(&self) -> bool {
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // SAFETY: `info` is a writable buffer of INFO_LEN bytes.
        let ok = unsafe {
            QueryInformationJobObject(
                Some(self.0),
                JobObjectExtendedLimitInformation,
                &mut info as *mut _ as *mut _,
                INFO_LEN,
                None,
            )
        };
        ok.is_ok() && info.BasicLimitInformation.LimitFlags.contains(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
    }
}

impl Drop for KillOnCloseJob {
    fn drop(&mut self) {
        // SAFETY: we own the handle and close it once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// The job shared by every child of this process (created on first use, never closed
/// before the process exits). None if Windows refused to create it.
pub fn app_job() -> Option<&'static KillOnCloseJob> {
    static JOB: OnceLock<Option<KillOnCloseJob>> = OnceLock::new();
    JOB.get_or_init(|| {
        KillOnCloseJob::new()
            .map_err(|e| crate::logging::warn(&format!("job object: {e}")))
            .ok()
    })
    .as_ref()
}

/// Makes `child` die with this process.
pub fn tie_to_app(child: &Child) -> Result<()> {
    app_job().ok_or_else(|| PlatformError("no job object".into()))?.assign(child)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    fn sleeper() -> std::process::Child {
        // ping waits ~1 s per echo: a 30 s child that needs no console.
        Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    #[test]
    fn job_kills_children_when_closed() {
        let job = KillOnCloseJob::new().unwrap();
        assert!(job.kills_on_close());
        let mut child = sleeper();
        job.assign(&child).unwrap();
        assert!(job.contains(&child));
        assert!(child.try_wait().unwrap().is_none());
        drop(job); // what process exit does to the handle
        let t = Instant::now();
        while child.try_wait().unwrap().is_none() {
            assert!(t.elapsed() < Duration::from_secs(5), "child survived the job");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn app_job_is_shared_and_accepts_children() {
        let mut child = sleeper();
        tie_to_app(&child).unwrap();
        assert!(app_job().expect("app job").kills_on_close());
        assert!(std::ptr::eq(app_job().unwrap(), app_job().unwrap()));
        let _ = child.kill();
        let _ = child.wait();
    }
}
