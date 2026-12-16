//! Keep FFmpeg children inside the application's lifetime even on abrupt GUI exit.
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    process::Child,
    ptr,
};
use windows_sys::Win32::System::{
    JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    },
    Threading::{GetProcessAffinityMask, SetProcessAffinityMask},
};

// Limit against the machine, not half of an already restricted parent mask.
fn render_mask(mut allowed: usize, system: usize) -> usize {
    let keep = (system.count_ones() / 2)
        .clamp(1, 8)
        .min(allowed.count_ones());
    let mut selected = 0;
    for _ in 0..keep {
        selected |= allowed.isolate_lowest_one();
        allowed &= allowed - 1;
    }
    selected
}

pub(super) fn bind(child: &Child) -> io::Result<OwnedHandle> {
    let process = child.as_raw_handle();
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: the Child owns a live process handle. CreateJobObjectW returns
    // a new, non-inheritable handle which is owned exactly once thereafter.
    unsafe {
        let (mut mask, mut system) = (0, 0);
        if GetProcessAffinityMask(process, &mut mask, &mut system) != 0 && mask != 0 {
            SetProcessAffinityMask(process, render_mask(mask, system));
        }
        let raw = CreateJobObjectW(ptr::null(), ptr::null());
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(raw);
        if SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            ptr::from_ref(&limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        ) == 0
            || AssignProcessToJobObject(raw, process) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn honor_inherited_cpu_limits_without_halving_twice() {
        assert_eq!(render_mask(0xffff, 0xffff), 0xff);
        assert_eq!(render_mask(0xff, 0xffff), 0xff);
        assert_eq!(render_mask(0x82, 0xffff), 0x82);
        assert_eq!(render_mask(0xff, 0xff), 0xf);
        assert_eq!(render_mask(1, 1), 1);
    }
}
