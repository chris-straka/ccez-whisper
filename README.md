# Models for Android

Models runs on the phone under the existing `uk.ccez.whisper` package.
Upgrading keeps the installed Whisper file, download state and public
Binder API. The phone only runs the requested engine. A single queue serves
both interfaces. Switching models frees the previous session and two minutes
of inactivity unloads the current one. No recordings leave the phone.

| ID | Timings | Weight storage |
| --- | --- | --- |
| `whisper` | DTW segment bounds | Existing Whisper large-v3-turbo Q8 file, 874 MB |
| `cohere-nano` | Aligned words | Read-only 528 MB file from Keys |
| `cohere` | Aligned words | Optional Transcribe 2 Q8 file, 2.35 GB |

Open Models to see availability. Downloads start only on a tap, use the
Android download manager and require the expected length and SHA-256.
Keys manages its own Nano download. Models checks the pinned Keys signer and
verifies the descriptor from `v1.nano` before loading it. If Android prohibits
reopening that descriptor by path, the loader uses an anonymous memory file.
No second Nano download, exported filesystem path or API key is needed.

## Speech interfaces

* Existing clients can bind `uk.ccez.whisper/.WhisperService` with
  `uk.ccez.whisper.HEAR`. Any app may use `IWhisper.state` and
  `IWhisper.hear` with 16 kHz mono signed PCM16 LE or a WAV. The reply
  remains `{"lang":"fr","segments":[{"t0":0,"t1":300,"text":"…"}]}`.
* Signed Keys and Tube can bind `uk.ccez.whisper/.ModelsService` with
  `uk.ccez.whisper.SPEECH`. Copy [ISpeech.aidl](android/app/src/main/aidl/uk/ccez/whisper/ISpeech.aidl)
  unchanged. Check the service package and signer before sending audio.
  Call `state(model)`, optionally `prepare(model)`, then
  `hear(sound, lang, model, timed)` off the main thread. Supply a readable
  descriptor with raw 16 kHz PCM16 LE, close the writer at the end and
  bound each timed call to 35 seconds. An empty language requests detection.
  A failed call returns null. Clients choose fallback explicitly.
* Timed replies include `lang`, `model`, `alignment` (`word` or `dtw`) and
  `segments` with `t0`, `t1` in milliseconds and `text`. Cohere also returns
  the complete `text`. Use that field for characters without a reliable
  time. Preserve measured word starts for replay. Untimed replies are plain
  text. Cohere's clean dictation mode accepts up to 600 seconds.
* For both Cohere variants, the bundled Silero VAD checks for speech
  locally. Silent input succeeds with an empty string for dictation or
  empty `text` and `segments` for timing. Long pauses keep their original
  position on the recording. Detection may amplify quiet audio in memory.
  Recognition always receives original samples.
* Both [Cohere speech models](https://docs.cohere.com/v2/docs/transcribe)
  support en, fr, de, it, es, pt, el, nl, pl, zh (Mandarin), ja, ko, vi
  and ar. Use Whisper for other languages. No engine switch is automatic.

## Build

The existing Kotlin service and whisper.cpp JNI bridge share the app with
a Rust recognizer also used by desktop Models. JNI is optional for the
desktop build. The pinned transcribe.cpp CPU build uses
a separate CMake tree with private native symbols. Keep the whisper.cpp
submodule initialized. Install the ARM64 Rust Android target, JDK, Android SDK
and NDK listed in the app, CMake, Ninja, jq, rsync, patch, curl and
sha256sum or shasum on the worker. The build verifies the 1.24 MB
[Silero detector](https://huggingface.co/handy-computer/silero-vad-v6.2-gguf)
against its pinned SHA-256 before packaging the asset.
The Gradle preBuild task invokes the native build. Run unit tests and
assemble the debug APK through the workspace Android build tool.

## Earlier Whisper measurements

- whisper.cpp is a submodule (`third_party/whisper.cpp`), on the CPU: on
  the S24 a minute of speech takes about 35 s (8-bit, greedy, 6 threads).
  The GPU doesn't help (tried 2026-11-02, whisper.cpp 482279b):
  - Vulkan: Qualcomm's shader compiler (libllvm-qgl.so) crashes on a ggml
    shader; with integer dot, fp16 and coopmat off it runs, slower than
    the CPU and hearing garbage.
  - OpenCL: crashes asking a buffer's alignment before the backend
    exists (`ggml_backend_opencl_buffer_type_get_alignment`); calling
    `ggml_cl_init` there fixes it, but the encoder runs no faster and
    each token takes 270-300 ms against the CPU's 40 ms: 104 s a minute.
  - The real speed-up would be the Hexagon NPU (Qualcomm's QNN builds of
    Whisper), a different stack.

## Licence

MIT (LICENSE). Whisper and whisper.cpp are MIT licensed. The APK includes the
MIT-licensed Silero VAD with its license and conversion notice.
The speech recognition weights are managed separately. See the [Cohere model card](https://huggingface.co/CohereLabs/cohere-transcribe-2.0)
for the terms of those weights.
