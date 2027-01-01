// Standalone bit comparison for an I8MM phone. Use the patched source
// from a local Android build and the NDK's aarch64-linux-android31-clang++.
// Run from the repository root with that compiler on PATH.
/*
g=android/app/build/cohere/source/ggml
aarch64-linux-android31-clang++ -std=c++17 -O3 -DNDEBUG -DGGML_SCHED_MAX_COPIES=4 \
    -DGGML_USE_CPU_REPACK -DGGML_USE_LLAMAFILE -I"$g" -I"$g/src" -I"$g/src/ggml-cpu" \
    -I"$g/include" -march=armv8.2-a+dotprod+fp16 -ffunction-sections -fdata-sections \
    -Wl,--gc-sections -static-libstdc++ scripts/test-android-q8.cpp -o /tmp/test-android-q8
*/
// Include the implementation so we can call the original private kernel
// directly as well as exercising the new dispatch, strides and tail.
#include "llamafile/sgemm.cpp"
#include <random>
#include <vector>
#include <cstdio>
int main() {
    if (!(getauxval(AT_HWCAP2) & HWCAP2_I8MM)) {
        return 4;
    }
    std::mt19937 rng(939114);
    int count = 0;
    long long cells = 0;
    auto fill = [&](int blocks) {
        std::vector<block_q8_0> r(blocks);
        for (auto & x : r) {
            x.d = GGML_CPU_FP32_TO_FP16((int(rng() % 2049) - 1024) * 0.00003125f);
            for (auto & v : x.qs) {
                v = int(rng() % 256) - 128;
            }
        }
        return r;
    };
    for (int k : {1, 3, 8, 16, 24, 32, 48, 64, 72, 96, 127, 128, 129}) {
        for (int n : {2, 4, 7, 8, 9, 10, 11, 12, 14, 21, 31, 32, 64, 101, 193}) {
            for (int m : {4, 7, 12, 28, 64, 100}) {
                int lda = k + 1, ldb = k + 3, ldc = m + 7;
                auto a = fill(m * lda), b = fill(n * ldb);
                std::vector<float> ref(n * ldc, 0.125f), out = ref;
                int nth = 1 + rng() % 8;
                for (int ith = 0; ith < nth; ith++) {
                    tinyBLAS_Q0_ARM<block_q8_0> base{k,          a.data(), lda, b.data(), ldb,
                                                     ref.data(), ldc,      ith, nth};
                    base.matmul(m, n);
                    ggml_compute_params params = {};
                    params.nth = nth;
                    params.ith = ith;
                    if (!llamafile_sgemm(&params, m, n, k, a.data(), lda, b.data(), ldb, out.data(), ldc,
                                         GGML_TYPE_Q8_0, GGML_TYPE_Q8_0, GGML_TYPE_F32)) {
                        return 3;
                    }
                }
                if (memcmp(ref.data(), out.data(), sizeof(float) * ref.size())) {
                    printf("mismatch %d %d %d\n", m, n, k);
                    return 1;
                }
                ++count;
                cells += m * n;
            }
        }
    }
    printf("%d tests, %lld dot products, identical bits and padding\n", count, cells);
}
