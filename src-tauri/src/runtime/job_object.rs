#[cfg(windows)]
use std::ffi::c_void;
#[cfg(windows)]
use std::mem::size_of;
#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
#[cfg(windows)]
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};

/// RAII wrapper for a Win32 Job Object configured with `KILL_ON_JOB_CLOSE`.
/// Dropping this struct closes the Job handle, causing Windows to terminate all
/// assigned child processes immediately.
pub struct WinJobObject {
    #[cfg(windows)]
    handle: HANDLE,
}

// SAFETY: A Win32 Job Object HANDLE is a kernel object handle safe to send/share across threads;
// all access is synchronized by callers or occurs on Drop.
#[cfg(windows)]
unsafe impl Send for WinJobObject {}
#[cfg(windows)]
unsafe impl Sync for WinJobObject {}

impl WinJobObject {
    #[cfg(windows)]
    pub fn create_kill_on_close() -> Result<Self, std::io::Error> {
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }

        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

        let ok = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast::<c_void>(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            unsafe {
                CloseHandle(handle);
            }
            return Err(err);
        }

        Ok(Self { handle })
    }

    #[cfg(windows)]
    pub fn assign_process(
        &self,
        handle: std::os::windows::io::BorrowedHandle<'_>,
    ) -> Result<(), std::io::Error> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;

        let raw = handle.as_raw_handle();
        if self.handle.is_null() || raw.is_null() || raw == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Invalid job or process handle",
            ));
        }
        let ok = unsafe { AssignProcessToJobObject(self.handle, raw as HANDLE) };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for WinJobObject {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::io::AsHandle;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::time::Duration;

    #[test]
    fn dropping_job_object_terminates_assigned_child() {
        let job = WinJobObject::create_kill_on_close().expect("create job");
        let mut child = Command::new("cmd.exe")
            .args(["/C", "ping -n 30 127.0.0.1 >nul"])
            .creation_flags(crate::constants::CREATE_NO_WINDOW)
            .spawn()
            .expect("spawn dummy child");

        job.assign_process(child.as_handle())
            .expect("assign child to job");
        drop(job);

        // Child should be terminated by the kernel shortly after job handle closure.
        let mut exited = false;
        for _ in 0..30 {
            if let Ok(Some(_)) = child.try_wait() {
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if !exited {
            let _ = child.kill();
        }
        assert!(
            exited,
            "child process was not terminated on WinJobObject drop"
        );
    }

    #[test]
    fn rejects_null_and_invalid_handle_value() {
        use std::os::windows::io::BorrowedHandle;

        let job = WinJobObject::create_kill_on_close().expect("create job");
        let null_handle = unsafe { BorrowedHandle::borrow_raw(std::ptr::null_mut()) };
        let null_err = job.assign_process(null_handle).unwrap_err();
        assert_eq!(null_err.kind(), std::io::ErrorKind::InvalidInput);

        let invalid_handle = unsafe { BorrowedHandle::borrow_raw(-1isize as *mut c_void) };
        let invalid_err = job.assign_process(invalid_handle).unwrap_err();
        assert_eq!(invalid_err.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[test]
    fn empty_job_drops_cleanly_and_rejects_bogus_kernel_handle() {
        use std::os::windows::io::BorrowedHandle;

        let empty_job = WinJobObject::create_kill_on_close().expect("create empty job");
        drop(empty_job);

        let job = WinJobObject::create_kill_on_close().expect("create job");
        let bogus_handle = unsafe { BorrowedHandle::borrow_raw(0x1234_usize as *mut c_void) };
        let err = job.assign_process(bogus_handle).unwrap_err();
        assert_ne!(err.kind(), std::io::ErrorKind::InvalidInput);
    }
}
