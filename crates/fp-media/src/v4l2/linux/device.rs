//! Finding the device, and asking it what it can do.

use super::NV12;
use crate::v4l2::bitstream::Codec;
use crate::v4l2::driver::Driver;
use crate::v4l2::sys::*;
use crate::{Error, Result};
use std::ffi::c_void;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

pub(super) fn ioctl<T>(fd: &OwnedFd, req: u64, arg: &mut T) -> std::io::Result<()> {
    loop {
        // SAFETY: `arg` is the kernel struct matching `req` (sizes are
        // asserted in `sys`); any pointers inside it outlive the call.
        let r = unsafe {
            libc::ioctl(
                fd.as_raw_fd(),
                req as libc::Ioctl,
                arg as *mut T as *mut c_void,
            )
        };
        if r >= 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::EINTR) {
            return Err(e);
        }
    }
}

pub(crate) fn err(what: &str, e: std::io::Error) -> Error {
    let said = format!("V4L2 {what}: {e}");
    match e.raw_os_error() {
        Some(libc::ENOMEM) => Error::HardwareMemory(said),
        Some(libc::EBUSY) => Error::HardwareTaken(said),
        _ => Error::Unsupported(said),
    }
}

pub(super) fn fourcc_str(f: u32) -> String {
    f.to_le_bytes().iter().map(|&b| b as char).collect()
}

fn query_caps(fd: &OwnedFd) -> Option<u32> {
    let mut c = Capability::default();
    ioctl(fd, VIDIOC_QUERYCAP, &mut c).ok()?;
    Some(if c.capabilities & CAP_DEVICE_CAPS != 0 {
        c.device_caps
    } else {
        c.capabilities
    })
}

/// The formats of queue `type_`, each with its `V4L2_FMT_FLAG_*` flags.
fn formats(fd: &OwnedFd, type_: u32) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for index in 0..64 {
        let mut d = FmtDesc {
            index,
            type_,
            ..Default::default()
        };
        if ioctl(fd, VIDIOC_ENUM_FMT, &mut d).is_err() {
            break;
        }
        out.push((d.pixelformat, d.flags));
    }
    out
}

/// Whether the device has control `id`, and it isn't disabled for good.
fn has_control(fd: &OwnedFd, id: u32) -> bool {
    let mut q = QueryCtrl {
        id,
        ..Default::default()
    };
    ioctl(fd, VIDIOC_QUERYCTRL, &mut q).is_ok() && q.flags & CTRL_FLAG_DISABLED == 0
}

/// Which driver `fd` is, from what it reports for `codec`
/// ([`Driver::from_reports`]).
pub(super) fn which_driver(fd: &OwnedFd, codec: Codec) -> Driver {
    let dynamic_resolution = formats(fd, BUF_TYPE_OUTPUT_MPLANE)
        .iter()
        .any(|&(f, flags)| f == codec.fourcc() && flags & FMT_FLAG_DYN_RESOLUTION != 0);
    Driver::from_reports(
        dynamic_resolution,
        has_control(fd, CID_MIN_BUFFERS_FOR_CAPTURE),
    )
}

fn open_node(path: &str) -> std::io::Result<OwnedFd> {
    let c = std::ffi::CString::new(path).unwrap_or_default();
    // SAFETY: plain open(2) of a device node.
    let fd = unsafe {
        libc::open(
            c.as_ptr(),
            libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: we own the new descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Whether `fd` is a multi-planar M2M decoder for `codec` with NV12 out.
fn suitable(fd: &OwnedFd, codec: Codec) -> bool {
    let Some(caps) = query_caps(fd) else {
        return false;
    };
    let lists = |type_, format| formats(fd, type_).iter().any(|&(f, _)| f == format);
    caps & CAP_VIDEO_M2M_MPLANE != 0
        && caps & CAP_STREAMING != 0
        && lists(BUF_TYPE_OUTPUT_MPLANE, codec.fourcc())
        && lists(BUF_TYPE_CAPTURE_MPLANE, NV12)
}

/// `/dev/video-dec0` (the Frame's decoder), else the first `/dev/video*`
/// M2M device decoding `codec`. `FRAMEPLAYERX_V4L2_DEVICE` overrides.
pub(super) fn find_device(codec: Codec) -> Result<(String, OwnedFd)> {
    let mut paths: Vec<String> = Vec::new();
    if let Ok(p) = std::env::var("FRAMEPLAYERX_V4L2_DEVICE") {
        paths.push(p);
    } else {
        paths.push("/dev/video-dec0".into());
        let mut nodes: Vec<(u32, String)> = std::fs::read_dir("/dev")
            .map(|d| {
                d.flatten()
                    .filter_map(|e| {
                        let n = e.file_name().to_string_lossy().into_owned();
                        let num = n.strip_prefix("video")?.parse().ok()?;
                        Some((num, format!("/dev/{n}")))
                    })
                    .collect()
            })
            .unwrap_or_default();
        nodes.sort();
        paths.extend(nodes.into_iter().map(|(_, p)| p));
    }
    for p in paths {
        if let Ok(fd) = open_node(&p)
            && suitable(&fd, codec)
        {
            return Ok((p, fd));
        }
    }
    Err(Error::NoHardwareDecoder(format!(
        "no V4L2 decoder for {codec:?} with NV12 output"
    )))
}

/// Whether a device decodes `codec` ([`find_device`]), closed again.
#[cfg(not(target_arch = "x86_64"))]
pub(crate) fn has_decoder(codec: Codec) -> bool {
    find_device(codec).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_driver_out_of_memory_or_busy_is_told_from_one_that_refuses() {
        let failed = |code| err("STREAMON capture", std::io::Error::from_raw_os_error(code));
        // What the driver says when its firmware refuses a session.
        let memory = failed(libc::ENOMEM);
        assert!(memory.out_of_room() && memory.out_of_memory());
        let busy = failed(libc::EBUSY);
        assert!(busy.out_of_room() && !busy.out_of_memory());
        assert!(!failed(libc::EINVAL).out_of_room());
        assert!(memory.to_string().starts_with("V4L2 STREAMON capture: "));
    }
}
