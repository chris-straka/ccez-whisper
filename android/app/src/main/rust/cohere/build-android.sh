#!/usr/bin/env bash
# Gradle passes the NDK and a private build directory. No edits to Cargo's checkout.
set -euo pipefail
ndk=${1:?NDK path}
work=${2:?build directory}
target=aarch64-linux-android
mkdir -p "$work/source" "$work/jniLibs/arm64-v8a"
export CARGO_TARGET_DIR="$work/target"
export TRANSCRIBE_DIR="$work/install"

# Use exactly the same revision for the C++ core and its safe Rust bindings.
manifest=$(cargo metadata --locked --format-version 1 --filter-platform "$target" |
    jq -er '.packages[] | select(.name == "transcribe-cpp-sys") | .manifest_path')
src=$(dirname "$manifest")
rsync -a "$src"/{CMakeLists.txt,cmake,ggml,include,src} "$work/source/"
# The Keys patch keeps only Cohere v2 and disables spawning a debugger on Android.
patch -d "$work/source" -p1 -N -t -F0 < cohere-only.patch
cmake -G Ninja -S "$work/source" -B "$work/native" \
    -DCMAKE_TOOLCHAIN_FILE="$ndk/build/cmake/android.toolchain.cmake" \
    -DANDROID_ABI=arm64-v8a -DANDROID_PLATFORM=android-31 -DANDROID_STL=c++_static \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
    -DCMAKE_C_FLAGS="-ffunction-sections -fdata-sections" \
    -DCMAKE_CXX_FLAGS="-ffunction-sections -fdata-sections" \
    -DTRANSCRIBE_BUILD_SHARED=OFF -DTRANSCRIBE_INSTALL=ON \
    -DTRANSCRIBE_BUILD_TESTS=OFF -DTRANSCRIBE_BUILD_EXAMPLES=OFF \
    -DTRANSCRIBE_BUILD_TOOLS=OFF -DTRANSCRIBE_USE_OPENMP=OFF \
    -DGGML_NATIVE=OFF -DGGML_CPU_ARM_ARCH=armv8.2-a+dotprod+fp16+i8mm
cmake --build "$work/native" --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-4}"
cmake --install "$work/native" --prefix "$TRANSCRIBE_DIR"

# Both engines have their own static ggml. Hide all archive symbols at the
# shared-library boundary and fail at link time on missing dependencies.
bin=("$ndk"/toolchains/llvm/prebuilt/*/bin)
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$bin/aarch64-linux-android31-clang"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-lc++_static -C link-arg=-lc++abi -C link-arg=-lunwind -C link-arg=-Wl,--exclude-libs,ALL,--no-undefined,-z,max-page-size=16384,-soname,libccez_cohere.so"
cargo build --locked --release --lib --target "$target"
cp "$CARGO_TARGET_DIR/$target/release/libccez_cohere.so" "$work/jniLibs/arm64-v8a/"
