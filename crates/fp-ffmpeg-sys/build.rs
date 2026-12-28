//! Links the FFmpeg shared libraries built by tools/build-ffmpeg.sh, and
//! libass beside them.
//!
//! Library directory: `$FP_FFMPEG_LIB_DIR`, else
//! `<workspace>/third_party/ffmpeg/<target arch>/lib`, or
//! `<target arch>-windows` there.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=FP_FFMPEG_LIB_DIR");
    let mut arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let windows = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows");
    if windows {
        arch += "-windows";
    }
    let dir = match std::env::var_os("FP_FFMPEG_LIB_DIR") {
        Some(d) => PathBuf::from(d),
        None => {
            let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
            manifest
                .join("../../third_party/ffmpeg")
                .join(&arch)
                .join("lib")
        }
    };
    let library = if windows {
        "avcodec.lib"
    } else {
        "libavcodec.so"
    };
    if !dir.join(library).exists() {
        println!(
            "cargo:warning=FFmpeg libraries not found in {}; run tools/build-ffmpeg.sh {}",
            dir.display(),
            arch
        );
    }
    println!("cargo:rustc-link-search=native={}", dir.display());
    for lib in [
        "avformat",
        "avcodec",
        "avfilter",
        "swresample",
        "swscale",
        "avutil",
        "ass",
    ] {
        println!("cargo:rustc-link-lib=dylib={lib}");
    }
    // Let dependent build scripts and tests find the libraries.
    println!("cargo:lib_dir={}", dir.display());
}
