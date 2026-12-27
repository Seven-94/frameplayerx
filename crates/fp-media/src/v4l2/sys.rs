//! The slice of `linux/videodev2.h` this decoder uses (64-bit layouts).

pub const BUF_TYPE_CAPTURE: u32 = 1;
pub const BUF_TYPE_CAPTURE_MPLANE: u32 = 9;
pub const BUF_TYPE_OUTPUT_MPLANE: u32 = 10;
pub const MEMORY_MMAP: u32 = 1;
pub const FIELD_NONE: u32 = 1;

pub const CAP_VIDEO_M2M_MPLANE: u32 = 0x4000;
pub const CAP_STREAMING: u32 = 0x0400_0000;
pub const CAP_DEVICE_CAPS: u32 = 0x8000_0000;

pub const BUF_FLAG_ERROR: u32 = 0x40;
pub const BUF_FLAG_LAST: u32 = 0x0010_0000;

pub const EVENT_EOS: u32 = 2;
pub const EVENT_SOURCE_CHANGE: u32 = 5;

pub const DEC_CMD_START: u32 = 0;
pub const DEC_CMD_STOP: u32 = 1;

pub const CID_MIN_BUFFERS_FOR_CAPTURE: u32 = 0x0098_0900 + 39;
pub const CTRL_FLAG_DISABLED: u32 = 0x0001;
pub const SEL_TGT_COMPOSE: u32 = 0x0100;

pub const FMT_FLAG_DYN_RESOLUTION: u32 = 0x0008;

#[repr(C)]
#[derive(Default)]
pub struct Capability {
    pub driver: [u8; 16],
    pub card: [u8; 32],
    pub bus_info: [u8; 32],
    pub version: u32,
    pub capabilities: u32,
    pub device_caps: u32,
    pub reserved: [u32; 3],
}

#[repr(C)]
#[derive(Default)]
pub struct FmtDesc {
    pub index: u32,
    pub type_: u32,
    pub flags: u32,
    pub description: [u8; 32],
    pub pixelformat: u32,
    pub mbus_code: u32,
    pub reserved: [u32; 3],
}

/// `struct v4l2_format`; the union starts at offset 8 on 64-bit.
#[repr(C)]
#[derive(Clone)]
pub struct Format {
    pub type_: u32,
    pub pad: u32,
    pub raw: [u8; 200],
}

impl Format {
    pub fn new(type_: u32) -> Format {
        Format {
            type_,
            pad: 0,
            raw: [0; 200],
        }
    }
    fn u32_at(&self, o: usize) -> u32 {
        u32::from_ne_bytes([
            self.raw[o],
            self.raw[o + 1],
            self.raw[o + 2],
            self.raw[o + 3],
        ])
    }
    fn set_u32_at(&mut self, o: usize, v: u32) {
        self.raw[o..o + 4].copy_from_slice(&v.to_ne_bytes());
    }
    // struct v4l2_pix_format_mplane (packed): width, height, pixelformat,
    // field, colorspace, plane_fmt[8] {sizeimage, bytesperline, u16[6]},
    // num_planes, ...
    pub fn width(&self) -> u32 {
        self.u32_at(0)
    }
    pub fn height(&self) -> u32 {
        self.u32_at(4)
    }
    pub fn pixelformat(&self) -> u32 {
        self.u32_at(8)
    }
    pub fn sizeimage(&self, plane: usize) -> u32 {
        self.u32_at(20 + 20 * plane)
    }
    pub fn bytesperline(&self, plane: usize) -> u32 {
        self.u32_at(24 + 20 * plane)
    }
    pub fn num_planes(&self) -> u8 {
        self.raw[180]
    }
    pub fn set_size(&mut self, w: u32, h: u32) {
        self.set_u32_at(0, w);
        self.set_u32_at(4, h);
    }
    pub fn set_pixelformat(&mut self, f: u32) {
        self.set_u32_at(8, f);
    }
    pub fn set_field(&mut self, f: u32) {
        self.set_u32_at(12, f);
    }
    pub fn set_num_planes(&mut self, n: u8) {
        self.raw[180] = n;
    }
}

#[repr(C)]
#[derive(Default)]
pub struct RequestBuffers {
    pub count: u32,
    pub type_: u32,
    pub memory: u32,
    pub capabilities: u32,
    pub flags: u8,
    pub reserved: [u8; 3],
}

/// `struct v4l2_create_buffers`. `struct v4l2_format` is 8-aligned on
/// 64-bit (its union holds pointers), hence `pad` before it.
#[repr(C)]
pub struct CreateBuffers {
    pub index: u32,
    pub count: u32,
    pub memory: u32,
    pub pad: u32,
    pub format: Format,
    pub capabilities: u32,
    pub flags: u32,
    pub max_num_buffers: u32,
    pub reserved: [u32; 5],
}

impl CreateBuffers {
    /// `count` MMAP buffers for `format`.
    pub fn new(count: u32, format: &Format) -> CreateBuffers {
        CreateBuffers {
            index: 0,
            count,
            memory: MEMORY_MMAP,
            pad: 0,
            format: format.clone(),
            capabilities: 0,
            flags: 0,
            max_num_buffers: 0,
            reserved: [0; 5],
        }
    }
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Plane {
    pub bytesused: u32,
    pub length: u32,
    /// Union of mem_offset (u32), userptr and fd; mem_offset is the low
    /// 32 bits on little-endian machines.
    pub m: u64,
    pub data_offset: u32,
    pub reserved: [u32; 11],
}

#[repr(C)]
pub struct Buffer {
    pub index: u32,
    pub type_: u32,
    pub bytesused: u32,
    pub flags: u32,
    pub field: u32,
    pub pad0: u32,
    /// struct timeval {tv_sec, tv_usec}.
    pub timestamp: [i64; 2],
    pub timecode: [u32; 4],
    pub sequence: u32,
    pub memory: u32,
    /// Pointer to the planes array for multi-planar buffers.
    pub m: usize,
    pub length: u32,
    pub reserved2: u32,
    pub request_fd: u32,
    pub pad1: u32,
}

impl Buffer {
    /// A multi-planar MMAP buffer descriptor pointing at `planes`.
    pub fn new(type_: u32, index: u32, planes: &mut [Plane]) -> Buffer {
        Buffer {
            index,
            type_,
            bytesused: 0,
            flags: 0,
            field: 0,
            pad0: 0,
            timestamp: [0; 2],
            timecode: [0; 4],
            sequence: 0,
            memory: MEMORY_MMAP,
            m: planes.as_mut_ptr() as usize,
            length: planes.len() as u32,
            reserved2: 0,
            request_fd: 0,
            pad1: 0,
        }
    }
}

#[repr(C)]
#[derive(Default)]
pub struct EventSubscription {
    pub type_: u32,
    pub id: u32,
    pub flags: u32,
    pub reserved: [u32; 5],
}

#[repr(C)]
#[derive(Default)]
pub struct Event {
    pub type_: u32,
    pub pad: u32,
    pub u: [u64; 8],
    pub pending: u32,
    pub sequence: u32,
    pub timestamp: [i64; 2],
    pub id: u32,
    pub reserved: [u32; 8],
}

#[repr(C)]
#[derive(Default)]
pub struct DecoderCmd {
    pub cmd: u32,
    pub flags: u32,
    pub raw: [u32; 16],
}

#[repr(C)]
#[derive(Default)]
pub struct Control {
    pub id: u32,
    pub value: i32,
}

/// `struct v4l2_queryctrl`.
#[repr(C)]
#[derive(Default)]
pub struct QueryCtrl {
    pub id: u32,
    pub type_: u32,
    pub name: [u8; 32],
    pub minimum: i32,
    pub maximum: i32,
    pub step: i32,
    pub default_value: i32,
    pub flags: u32,
    pub reserved: [u32; 2],
}

#[repr(C)]
#[derive(Default)]
pub struct Selection {
    pub type_: u32,
    pub target: u32,
    pub flags: u32,
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub reserved: [u32; 9],
}

/// `struct v4l2_exportbuffer`.
#[repr(C)]
#[derive(Default)]
pub struct ExportBuffer {
    pub type_: u32,
    pub index: u32,
    pub plane: u32,
    pub flags: u32,
    pub fd: i32,
    pub reserved: [u32; 11],
}

const WRITE: u64 = 1;
const READ: u64 = 2;
const fn ioc(dir: u64, nr: u64, size: usize) -> u64 {
    (dir << 30) | ((size as u64) << 16) | ((b'V' as u64) << 8) | nr
}
const fn ior<T>(nr: u64) -> u64 {
    ioc(READ, nr, size_of::<T>())
}
const fn iow<T>(nr: u64) -> u64 {
    ioc(WRITE, nr, size_of::<T>())
}
const fn iowr<T>(nr: u64) -> u64 {
    ioc(READ | WRITE, nr, size_of::<T>())
}

pub const VIDIOC_QUERYCAP: u64 = ior::<Capability>(0);
pub const VIDIOC_ENUM_FMT: u64 = iowr::<FmtDesc>(2);
pub const VIDIOC_G_FMT: u64 = iowr::<Format>(4);
pub const VIDIOC_S_FMT: u64 = iowr::<Format>(5);
pub const VIDIOC_REQBUFS: u64 = iowr::<RequestBuffers>(8);
pub const VIDIOC_QUERYBUF: u64 = iowr::<Buffer>(9);
pub const VIDIOC_QBUF: u64 = iowr::<Buffer>(15);
pub const VIDIOC_EXPBUF: u64 = iowr::<ExportBuffer>(16);
pub const VIDIOC_DQBUF: u64 = iowr::<Buffer>(17);
pub const VIDIOC_STREAMON: u64 = iow::<i32>(18);
pub const VIDIOC_STREAMOFF: u64 = iow::<i32>(19);
pub const VIDIOC_G_CTRL: u64 = iowr::<Control>(27);
pub const VIDIOC_QUERYCTRL: u64 = iowr::<QueryCtrl>(36);
pub const VIDIOC_DQEVENT: u64 = ior::<Event>(89);
pub const VIDIOC_SUBSCRIBE_EVENT: u64 = iow::<EventSubscription>(90);
pub const VIDIOC_CREATE_BUFS: u64 = iowr::<CreateBuffers>(92);
pub const VIDIOC_G_SELECTION: u64 = iowr::<Selection>(94);
pub const VIDIOC_DECODER_CMD: u64 = iowr::<DecoderCmd>(96);

// The kernel's sizes; the ioctl numbers encode them.
const _: () = assert!(size_of::<Capability>() == 104);
const _: () = assert!(size_of::<FmtDesc>() == 64);
const _: () = assert!(size_of::<Format>() == 208);
const _: () = assert!(size_of::<RequestBuffers>() == 20);
const _: () = assert!(size_of::<CreateBuffers>() == 256);
const _: () = assert!(std::mem::offset_of!(CreateBuffers, format) == 16);
const _: () = assert!(size_of::<Plane>() == 64);
const _: () = assert!(size_of::<Buffer>() == 88);
const _: () = assert!(size_of::<EventSubscription>() == 32);
const _: () = assert!(size_of::<Event>() == 136);
const _: () = assert!(size_of::<DecoderCmd>() == 72);
const _: () = assert!(size_of::<Control>() == 8);
const _: () = assert!(size_of::<QueryCtrl>() == 68);
const _: () = assert!(size_of::<Selection>() == 64);

// Known values from videodev2.h, as a check on the encoding.
const _: () = assert!(VIDIOC_QUERYCAP == 0x8068_5600);
const _: () = assert!(VIDIOC_S_FMT == 0xc0d0_5605);
const _: () = assert!(VIDIOC_QBUF == 0xc058_560f);
const _: () = assert!(VIDIOC_STREAMON == 0x4004_5612);
const _: () = assert!(VIDIOC_DQEVENT == 0x8088_5659);
const _: () = assert!(VIDIOC_QUERYCTRL == 0xc044_5624);
const _: () = assert!(VIDIOC_CREATE_BUFS == 0xc100_565c);
