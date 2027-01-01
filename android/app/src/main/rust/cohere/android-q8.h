// Included inside llamafile's anonymous namespace on Android arm64.
// Use I8MM for four Q8_0 rows by four columns, preserving the dot-product
// kernel's four partial sums. A different reduction can change a token.
namespace android_q8 {
struct Quad {
    int8x16_t v[4][2];
    float32x4_t scale;
};

// Each SDOT lane covers four bytes from each half of a 32-byte
// block. Put those eight bytes together for SMMLA, pairing two rows
// per vector. Do not change the weight file or retain packed audio.
static inline void pack4(Quad * dst, const block_q8_0 * src, int64_t ld, int k) {
    for (int l = 0; l < k; ++l) {
        for (int p = 0; p < 2; ++p) {
            auto a = src[l + 2 * p * ld].qs;
            auto b = src[l + (2 * p + 1) * ld].qs;
            int32x4_t a0 = vreinterpretq_s32_s8(vld1q_s8(a)), a1 = vreinterpretq_s32_s8(vld1q_s8(a + 16));
            int32x4_t b0 = vreinterpretq_s32_s8(vld1q_s8(b)), b1 = vreinterpretq_s32_s8(vld1q_s8(b + 16));
            for (int j = 0; j < 2; ++j) {
                int64x2_t x = vreinterpretq_s64_s32(j ? vzip2q_s32(a0, a1) : vzip1q_s32(a0, a1));
                int64x2_t y = vreinterpretq_s64_s32(j ? vzip2q_s32(b0, b1) : vzip1q_s32(b0, b1));
                dst[l].v[2 * j][p] = vreinterpretq_s8_s64(vzip1q_s64(x, y));
                dst[l].v[2 * j + 1][p] = vreinterpretq_s8_s64(vzip2q_s64(x, y));
            }
        }
        dst[l].scale = (float32x4_t){unhalf(src[l].d), unhalf(src[ld + l].d), unhalf(src[2 * ld + l].d),
                                     unhalf(src[3 * ld + l].d)};
    }
}

__attribute__((target("i8mm"))) NOINLINE static void dots(const Quad * a, const Quad * b, float * c,
                                                          int64_t ldc, int k) {
    float32x4_t f[2][2][4] = {};
    for (int l = 0; l < k; ++l) {
        float32x4_t x[2] = {vzip1q_f32(a[l].scale, a[l].scale), vzip2q_f32(a[l].scale, a[l].scale)};
        float32x4_t y[2] = {vcombine_f32(vget_low_f32(b[l].scale), vget_low_f32(b[l].scale)),
                            vcombine_f32(vget_high_f32(b[l].scale), vget_high_f32(b[l].scale))};
        for (int p = 0; p < 4; p++) {
            for (int i = 0; i < 2; i++)
                for (int j = 0; j < 2; j++) {
                    float32x4_t s = vmulq_f32(x[i], y[j]);
                    int32x4_t d = vmmlaq_s32(vdupq_n_s32(0), a[l].v[p][i], b[l].v[p][j]);
                    f[i][j][p] = vfmaq_f32(f[i][j][p], vcvtq_f32_s32(d), s);
                }
            // Keep all sixteen accumulators in registers. Otherwise Clang
            // hoists loads across lanes and spills in the innermost loop.
            asm volatile(""
                         : "+w"(f[0][0][p]), "+w"(f[0][1][p]), "+w"(f[1][0][p]), "+w"(f[1][1][p])::"memory");
        }
    }
    // Same pairwise order as vaddvq_f32. Unzip the two output columns.
    for (int j = 0; j < 2; ++j) {
        float32x4_t r[2];
        for (int i = 0; i < 2; i++) {
            auto v = f[i][j];
            r[i] = vaddq_f32(vaddq_f32(v[0], v[1]), vaddq_f32(v[2], v[3]));
        }
        vst1q_f32(c + 2 * j * ldc, vuzp1q_f32(r[0], r[1]));
        vst1q_f32(c + (2 * j + 1) * ldc, vuzp2q_f32(r[0], r[1]));
    }
}

// Only enter for complete groups of rows. The usual kernel handles
// leftover columns. Bound this per-worker scratch space to 72 KiB.
constexpr int max_blocks = 128;
NOINLINE static void multiply(const ggml_compute_params * params, int64_t m, int64_t n, int k,
                              const block_q8_0 * a, int64_t lda, const block_q8_0 * b, int64_t ldb, float * c,
                              int64_t ldc) {
    const int64_t first = m / 4 * params->ith / params->nth * 4;
    const int64_t end = m / 4 * (params->ith + 1) / params->nth * 4;
    constexpr int capacity = 384;
    const int64_t tile = (capacity / k) * 4;
    Quad rows[max_blocks], cols[capacity];
    for (int64_t jb = 0; jb < n; jb += tile) {
        const int64_t size = MIN(tile, n - jb);
        for (int64_t j = 0; j < size; j += 4) {
            pack4(cols + k * (j / 4), b + (jb + j) * ldb, ldb, k);
        }
        for (int64_t i = first; i < end; i += 4) {
            pack4(rows, a + lda * i, lda, k);
            for (int64_t j = 0; j < size; j += 4) {
                dots(rows, cols + k * (j / 4), c + i + ldc * (jb + j), ldc, k);
            }
        }
    }
}
} // namespace android_q8
