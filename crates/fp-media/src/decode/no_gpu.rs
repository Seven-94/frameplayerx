//! In place of `on_gpu.rs` on the Frame, whose GPU decodes no video: no way
//! to decode on it, so a decoder never opened.

use super::{Decoder, Frame};
use crate::{Error, Result};
use fp_ffmpeg_sys as ff;
use std::ffi::CStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Way {}

pub(super) fn ways(_codec: ff::AVCodecID) -> (&'static [Way], &'static CStr) {
    (&[], c"")
}

pub(super) enum OnGpu {}

impl OnGpu {
    pub(super) fn sent(&mut self, _pkt: *const ff::AVPacket, _sent: Result<bool>) -> Result<bool> {
        match *self {}
    }

    pub(super) fn gave_up(&self, _r: i32) -> Option<Error> {
        match *self {}
    }

    pub(super) fn take(&mut self, _frame: &mut Frame) -> Result<()> {
        match *self {}
    }

    pub(super) fn share_frames(&mut self) {
        match *self {}
    }

    pub(super) fn flush(&mut self) {
        match *self {}
    }
}

impl Decoder {
    pub(super) fn open_on_gpu(
        way: Way,
        _name: &CStr,
        _par: *const ff::AVCodecParameters,
        _time_base: ff::AVRational,
    ) -> Result<Decoder> {
        match way {}
    }

    pub(super) fn leave_gpu(&mut self, _why: &Error) -> Result<()> {
        Ok(())
    }
}
