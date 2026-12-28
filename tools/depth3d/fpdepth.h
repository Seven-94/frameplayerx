// The depth model of 3D from 2D (crates/fp-render/src/depth3d.rs), run by
// ncnn on the processor.
#pragma once

#if defined(_WIN32)
#define FPD_API extern "C" __declspec(dllexport)
#else
#define FPD_API extern "C" __attribute__((visibility("default")))
#endif

struct fpd_model;

// The model in the files `param` and `bin`, named in UTF-8, for pictures w x h, on `threads`
// threads, which are kept to the cores this one is. Null where it can't be
// opened, with why in `err`.
FPD_API fpd_model* fpd_open(const char* param, const char* bin, int w, int h, int threads, char* err, int err_len);
// The depth of `rgba` into `out`, w x h values, larger for nearer; how long
// it took into `ms`. 0 when it worked. One thread at a time.
FPD_API int fpd_run(fpd_model* m, const unsigned char* rgba, float* out, float* ms);
FPD_API void fpd_close(fpd_model* m);
