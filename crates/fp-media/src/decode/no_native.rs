//! In place of `native.rs` where there is no V4L2: a decoder never opened.

use super::{Decoder, Frame, HwDecode, Skip};
use crate::{Error, Result};
use fp_ffmpeg_sys as ff;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

pub(super) enum Native {}

impl Native {
    pub(super) fn send(&mut self, _pkt: *const ff::AVPacket) -> Result<bool> {
        match *self {}
    }

    pub(super) fn receive(
        &mut self,
        _frame: &mut Frame,
        _skip: Option<Skip>,
    ) -> Result<Option<bool>> {
        match *self {}
    }

    pub(super) fn ended(&self) -> bool {
        match *self {}
    }

    pub(super) fn share_frames(&mut self) {
        match *self {}
    }

    pub(super) fn set_interrupt(&mut self, _flag: Arc<AtomicBool>) {
        match *self {}
    }

    pub(super) fn flush(&mut self) {
        match *self {}
    }
}

impl Decoder {
    pub(super) fn open_native(
        _par: *const ff::AVCodecParameters,
        _time_base: ff::AVRational,
        _hw: HwDecode,
    ) -> Result<Decoder> {
        Err(Error::Unsupported("V4L2 needs Linux".into()))
    }

    pub(super) fn leave_native(&mut self, _why: &Error) -> Result<()> {
        Ok(())
    }
}
