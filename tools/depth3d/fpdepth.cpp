#include "fpdepth.h"

#include <chrono>
#include <cstdio>
#include <cstring>

#include <net.h>

#ifdef _WIN32
#include <windows.h>
#endif

struct fpd_model {
    ncnn::Net net;
    int w = 0, h = 0;
};

struct File {
    FILE* f = nullptr;
    // Windows reads the names fopen is given in the PC's own code page, which
    // may not have every letter of a user's folder.
    explicit File(const char* path) {
#ifdef _WIN32
        wchar_t wide[4096];
        if (MultiByteToWideChar(CP_UTF8, 0, path, -1, wide, 4096) > 0) f = _wfopen(wide, L"rb");
#else
        f = fopen(path, "rb");
#endif
    }
    ~File() {
        if (f) fclose(f);
    }
};

fpd_model* fpd_open(const char* param, const char* bin, int w, int h, int threads, char* err, int err_len) {
    auto* m = new fpd_model;
    m->w = w;
    m->h = h;
    m->net.opt.num_threads = threads;
    const char* why = nullptr;
    File layers(param), weights(bin);
    if (!layers.f || m->net.load_param(layers.f) != 0)
        why = "reading the model's layers failed";
    else if (!weights.f || m->net.load_model(weights.f) != 0)
        why = "reading the model's weights failed";
    else if (m->net.input_indexes().size() != 1 || m->net.output_indexes().size() != 1)
        why = "the model's input or output isn't as expected";
    if (!why) return m;
    if (err && err_len > 0) snprintf(err, err_len, "%s", why);
    delete m;
    return nullptr;
}

int fpd_run(fpd_model* m, const unsigned char* rgba, float* out, float* ms) {
    const auto started = std::chrono::steady_clock::now();
    ncnn::Mat in = ncnn::Mat::from_pixels(rgba, ncnn::Mat::PIXEL_RGBA2RGB, m->w, m->h);
    if (in.empty()) return -1;
    const float scale[3] = {1 / 255.f, 1 / 255.f, 1 / 255.f};
    in.substract_mean_normalize(nullptr, scale);
    ncnn::Extractor ex = m->net.create_extractor();
    ncnn::Mat depth;
    if (ex.input(m->net.input_indexes()[0], in) != 0) return -2;
    if (ex.extract(m->net.output_indexes()[0], depth) != 0) return -3;
    if (depth.w * depth.h * depth.c != m->w * m->h) return -4;
    for (int y = 0; y < m->h; y++) {
        const float* row = depth.dims == 1 ? (const float*)depth + y * m->w : depth.channel(0).row(y);
        memcpy(out + y * m->w, row, m->w * sizeof(float));
    }
    if (ms) *ms = std::chrono::duration<float, std::milli>(std::chrono::steady_clock::now() - started).count();
    return 0;
}

void fpd_close(fpd_model* m) { delete m; }
