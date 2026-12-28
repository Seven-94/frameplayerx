//! How the decoder lays out its pictures, in NV12 and in Q10C.

pub(crate) const fn fourcc(c: &[u8; 4]) -> u32 {
    (c[0] as u32) | ((c[1] as u32) << 8) | ((c[2] as u32) << 16) | ((c[3] as u32) << 24)
}

/// Whether CAPTURE buffers already allocated can serve the new stream format
/// after a resolution change, so decoding can resume without `REQBUFS`: the
/// coded size must be the one they were allocated for, every buffer large
/// enough, and enough of them.
pub(crate) fn can_reuse_capture(
    allocated_for: (u32, u32),
    have_count: u32,
    smallest_buffer: usize,
    new_format: (u32, u32),
    need_min_count: u32,
    need_size: usize,
) -> bool {
    allocated_for == new_format
        && have_count > 0
        && have_count >= need_min_count
        && need_size > 0
        && smallest_buffer >= need_size
}

/// How an NV12 picture sits in a single-plane CAPTURE buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Nv12Layout {
    /// Visible size.
    pub width: u32,
    pub height: u32,
    /// Bytes per row of both planes.
    pub stride: usize,
    /// Offset of the interleaved UV plane.
    pub uv_offset: usize,
}

impl Nv12Layout {
    /// From the CAPTURE format (`fmt_height` is the buffer's luma height,
    /// already aligned by the driver) and the visible (compose) size.
    pub(crate) fn new(
        stride: usize,
        fmt_height: u32,
        visible: (u32, u32),
        sizeimage: usize,
    ) -> Option<Nv12Layout> {
        let (width, height) = visible;
        let l = Nv12Layout {
            width,
            height,
            stride,
            uv_offset: stride * fmt_height.max(height) as usize,
        };
        (width > 0 && height > 0 && stride >= width as usize && l.end() <= sizeimage).then_some(l)
    }

    /// Bytes from the start of the buffer to the end of the visible chroma.
    pub(crate) fn end(&self) -> usize {
        self.uv_offset + self.stride * self.height.div_ceil(2) as usize
    }

    /// Bytes of a tightly stacked copy (Y rows then UV rows, same stride).
    pub(crate) fn copy_size(&self) -> usize {
        self.stride * (self.height as usize + self.height.div_ceil(2) as usize)
    }
}

/// How a Q10C picture sits in a single-plane CAPTURE buffer: Y metadata, Y,
/// UV metadata and UV, each 4096-aligned, three 10-bit samples in four
/// bytes. The driver reports only the stride and the total; the plane sizes
/// follow Qualcomm's rules for the format (as in the kernel's venus and iris
/// drivers), checked against that total.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Q10cLayout {
    /// Visible size.
    pub width: u32,
    pub height: u32,
    /// Bytes per row of both planes.
    pub stride: usize,
    /// Luma rows of the buffer (the CAPTURE format's height).
    pub rows: u32,
    /// Offset of the UV plane's metadata.
    pub uv_offset: usize,
    /// Bytes of the whole picture.
    pub size: usize,
}

impl Q10cLayout {
    /// From the CAPTURE format (`fmt` its width and height, already aligned
    /// by the driver, then its stride and size) and the visible (compose)
    /// size.
    pub(crate) fn new(
        fmt: (u32, u32),
        stride: usize,
        sizeimage: usize,
        visible: (u32, u32),
    ) -> Option<Q10cLayout> {
        let (uv_offset, size) = Self::planes(fmt, stride);
        let l = Q10cLayout {
            width: visible.0,
            height: visible.1,
            stride,
            rows: fmt.1,
            uv_offset,
            size,
        };
        let fits = visible.0 > 0 && visible.1 > 0 && visible.0 <= fmt.0 && visible.1 <= fmt.1;
        (fits && stride == Self::stride(fmt.0) && l.size == sizeimage).then_some(l)
    }

    /// The stride of a CAPTURE format `width` wide: whole groups of 192
    /// samples (64 of three samples in four bytes), rows to 256 bytes.
    fn stride(width: u32) -> usize {
        ((width as usize).next_multiple_of(192) * 4 / 3).next_multiple_of(256)
    }

    /// Where the UV plane's metadata starts, and the bytes of the whole
    /// picture, for CAPTURE format `fmt` with `stride`.
    fn planes(fmt: (u32, u32), stride: usize) -> (usize, usize) {
        let a = usize::next_multiple_of;
        let (w, h) = (fmt.0 as usize, fmt.1 as usize);
        let y_meta = a(a(w.div_ceil(48), 64) * a(h.div_ceil(4), 16), 4096);
        let y = a(stride * a(h, 16), 4096);
        let uv_meta = a(
            a(w.div_ceil(2).div_ceil(24), 64) * a(h.div_ceil(2).div_ceil(4), 16),
            4096,
        );
        let uv = a(stride * a(h.div_ceil(2), 16), 4096);
        (y_meta + y, y_meta + y + uv_meta + uv)
    }
}

/// The CAPTURE format the driver gives a Q10C stream of visible size
/// `stream`: the width in whole groups of 192 samples (as its stride), the
/// height in whole 16-line rows. That is every size measured on the Frame,
/// with both drivers: 1920x1080 as 1920x1088, 8192 wide as 8256 (4096, 4064
/// and 4032 high), and 3840x2160, 5760x2880 and 7680x3840 as they are. A
/// stream coded larger than that around its visible picture gets more.
pub(crate) fn q10c_format(stream: (u32, u32)) -> (u32, u32) {
    (
        stream.0.next_multiple_of(192),
        stream.1.next_multiple_of(16),
    )
}

/// Bytes of a Q10C CAPTURE buffer for a stream of visible size `stream`,
/// by [`q10c_format`] and [`Q10cLayout`]'s arithmetic: what the driver will
/// report once the stream's source change comes, foreseen at open.
pub(crate) fn q10c_size(stream: (u32, u32)) -> usize {
    let fmt = q10c_format(stream);
    Q10cLayout::planes(fmt, Q10cLayout::stride(fmt.0)).1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuse_decision() {
        let nv12_8k = 8192 * 4096 * 3 / 2;
        let k8 = (8192, 4096);
        // Measured: primer 8192x4080 and stream 8192x4096 both report an
        // 8192x4096 CAPTURE format; 8 buffers of 50331648 bytes, minimum 7.
        assert!(can_reuse_capture(k8, 8, nv12_8k, k8, 7, nv12_8k));
        // A different coded size never reuses, even when the buffers are big
        // enough: the firmware's internal buffers would not match (it faults).
        assert!(!can_reuse_capture(
            k8,
            8,
            nv12_8k,
            (8192, 2304),
            7,
            8192 * 2304 * 3 / 2
        ));
        assert!(!can_reuse_capture((256, 128), 8, nv12_8k, k8, 7, nv12_8k));
        // Too small or too few: reallocate.
        assert!(!can_reuse_capture(k8, 8, 256 * 128 * 3 / 2, k8, 7, nv12_8k));
        assert!(!can_reuse_capture(k8, 6, nv12_8k, k8, 7, nv12_8k));
        assert!(!can_reuse_capture(k8, 0, nv12_8k, k8, 1, nv12_8k));
        assert!(!can_reuse_capture(k8, 8, nv12_8k, k8, 7, 0));
    }

    #[test]
    fn q10c_buffers_are_foreseen_from_the_stream_size() {
        // Visible size, and the CAPTURE format and bytes the drivers gave
        // it: the first three from the mainline driver (SteamOS 0.5.10),
        // the rest from the earlier one.
        for (stream, fmt, size) in [
            ((8192, 4096), (8256, 4096), 67_928_064),
            ((8192, 4064), (8256, 4064), 67_399_680),
            ((8192, 4032), (8256, 4032), 66_871_296),
            ((1920, 1080), (1920, 1088), 4_210_688),
            ((3840, 2160), (3840, 2160), 16_736_256),
            ((5760, 2880), (5760, 2880), 33_320_960),
            ((7680, 3840), (7680, 3840), 59_260_928),
        ] {
            assert_eq!(q10c_format(stream), fmt, "{stream:?}");
            assert_eq!(q10c_size(stream), size, "{stream:?}");
            let stride = fmt.0 as usize * 4 / 3;
            assert!(Q10cLayout::new(fmt, stride, size, stream).is_some());
        }
    }

    #[test]
    fn nv12_layout_from_driver_format() {
        // What iris reports for an 8192x4080 picture.
        let l = Nv12Layout::new(8192, 4096, (8192, 4080), 50_331_648).unwrap();
        assert_eq!(l.uv_offset, 8192 * 4096);
        assert_eq!(l.end(), 8192 * 4096 + 8192 * 2040);
        assert_eq!(l.copy_size(), 8192 * (4080 + 2040));
        // A buffer too small for the picture is rejected.
        assert!(Nv12Layout::new(8192, 4096, (8192, 4096), 1 << 20).is_none());
        // Stride narrower than the picture is rejected.
        assert!(Nv12Layout::new(1024, 1088, (1920, 1080), 1 << 24).is_none());
        // Odd heights round the chroma up.
        let l = Nv12Layout::new(128, 64, (100, 51), 128 * 96).unwrap();
        assert_eq!(l.end(), 128 * 64 + 128 * 26);
    }

    #[test]
    fn q10c_layout_matches_the_driver() {
        // (CAPTURE format, stride, sizeimage) as iris reports them, and
        // where the UV plane starts by the GPU's own layout of the Y plane.
        let measured = [
            ((1920, 1088), 2560, 4_210_688, (1920, 1080), 2_805_760),
            ((3840, 2160), 5120, 16_736_256, (3840, 2160), 11_128_832),
            ((5760, 2880), 7680, 33_320_960, (5760, 2880), 22_212_608),
            ((7680, 3840), 10240, 59_260_928, (7680, 3840), 39_505_920),
            ((8256, 4096), 11008, 67_928_064, (8192, 4096), 45_285_376),
        ];
        for (fmt, stride, size, visible, uv_offset) in measured {
            let l = Q10cLayout::new(fmt, stride, size, visible).unwrap();
            assert_eq!((l.uv_offset, l.size, l.rows), (uv_offset, size, fmt.1));
            assert_eq!((l.width, l.height), visible);
        }
        // The 8192x4080 primer gets smaller buffers than an 8192x4096 stream.
        let primer = Q10cLayout::new((8256, 4080), 11008, 67_751_936, (8192, 4080)).unwrap();
        assert!(primer.size < 67_928_064);
        // A stride or size the rules don't give is not a layout we know.
        assert!(Q10cLayout::new((1920, 1088), 2048, 4_210_688, (1920, 1080)).is_none());
        assert!(Q10cLayout::new((1920, 1088), 2560, 4_210_689, (1920, 1080)).is_none());
        assert!(Q10cLayout::new((1920, 1088), 2560, 4_210_688, (1920, 1100)).is_none());
    }
}
