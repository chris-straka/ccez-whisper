# Models for Android

Models runs on the phone under the existing `uk.ccez.whisper` package.
Upgrading keeps the installed Whisper file, download state and public
Binder API. The phone only runs the requested engine. A single queue serves
both speech interfaces. Switching models frees the previous session and two minutes
of inactivity unloads the current one. No recordings leave the phone.

| ID | Timings | Weight storage |
| --- | --- | --- |
| `whisper` | DTW segment bounds | Existing Whisper large-v3-turbo Q8 file, 874 MB |
| `cohere-nano` | Aligned words | 528 MB, held in Models |
| `cohere` | Aligned words | Optional Transcribe 2 Q8 file, 2.35 GB |

Open Models to check availability and download speech models. Downloads
use Android’s download manager and require the expected length and SHA-256.
An enabled keyboard can also request Nano on an unmetered connection.

On upgrade, Keys can offer its existing Nano file to Models. Models reads a
read-only descriptor from the signed keyboard, verifies the size and SHA-256,
and installs the file atomically in private storage. The transfer needs about
528 MB free temporarily. Keys retires its copy only after a successful receipt.
If interrupted, retrying verifies an existing copy before acknowledging it.
An older keyboard can still lend its file to Models for offline decoding.

## DeepSeek defaults

The signed Models provider at `content://uk.ccez.whisper.models` stores
the phone’s Flash and Pro IDs together. The active pair is visible in Models.
Signed clients can call `v1.deepseek` with no arguments for the last valid
pair (`flash`, `pro`). Only signed Keys can seed an empty cache or publish
a pair from the Mac’s vocabulary sync. A startup seed cannot replace a
previous sync. A missing pair yields an empty response. The provider
receives no API keys, grants, prompts, vocabulary or server addresses.

## Speech interfaces

* Existing clients can bind `uk.ccez.whisper/.WhisperService` with
  `uk.ccez.whisper.HEAR`. Any app may use `IWhisper.state` and
  `IWhisper.hear` with 16 kHz mono signed PCM16 LE or a WAV, up to 45
  minutes. The reply remains
  `{"lang":"fr","segments":[{"t0":0,"t1":300,"text":"…"}]}`.
* Signed Keys and Tube can bind `uk.ccez.whisper/.ModelsService` with
  `uk.ccez.whisper.SPEECH`. Copy [ISpeech.aidl](android/app/src/main/aidl/uk/ccez/whisper/ISpeech.aidl)
  unchanged. Check the service package and signer before sending audio.
  Call `state(model)`, optionally `prepare(model)`, then
  `hear(sound, lang, model, timed)` off the main thread. Supply a readable
  descriptor with raw 16 kHz PCM16 LE, close the writer at the end and
  bound each timed call to 35 seconds. An empty language requests detection.
  A failed call returns null, and the log says why with the clip's length,
  never its words. Clients choose fallback explicitly. Send through
  `createReliablePipe` and `closeWithError` so a clip cut short fails too.
* Timed replies include `lang`, `model`, `alignment` (`word` or `dtw`) and
  `segments` with `t0`, `t1` in milliseconds and `text`. Cohere also returns
  the complete `text`. Use that field for characters without a reliable
  time. Preserve measured word starts for replay. Untimed replies are plain
  text, word for word, and accept up to 600 seconds.
* For both Cohere variants, the bundled Silero VAD checks for speech
  locally. Silent input succeeds with an empty string for dictation or
  empty `text` and `segments` for timing. Long pauses keep their original
  position on the recording. Detection may amplify quiet audio in memory,
  each long pause at its own level, so quiet speech beside loud speech stays.
  Recognition always receives original samples. Where it loops to its length
  limit, that stretch is heard again in shorter parts, or the call fails.
  For dictation, a pause of at least 200 ms can separate languages.
  Models tries the phrases independently when each has sustained speech.
  It keeps that reading only if each phrase is a substantial sentence,
  the languages differ and the model gives each language outside the
  keyboard hint at least 90% probability. Otherwise it uses the whole
  recording for context. Timed calls always keep that context.
  On Android, Models reuses the scores from language detection and the
  CPU workers from the previous decoding step. The workers sleep when
  idle and are released when the engine unloads.
  For two to four phrases, Android Nano checks the languages together.
  If they agree, it skips generating the individual transcripts and
  reads the whole recording. Both checks share the speech detector's
  results for that region. On phones with Arm I8MM, Q8 matrix products
  keep the same four partial sums and rounding order as the dot products.
  Untimed calls recheck gaps with at least 550 ms of high-confidence
  speech and skip low rumbles. A recovered sentence, often in a second
  language, must fit between sentences or at either end. It needs at
  least three distinct words or five Chinese or Japanese characters.
  Short replies heard on the first pass stay intact.
  A single timestamp can cover a whole Chinese or Japanese sentence.
  If a reread overlaps it and starts with the same ending, Models skips
  that phrase and checks the remaining speech on its own.
* Both [Cohere speech models](https://docs.cohere.com/v2/docs/transcribe)
  support en, fr, de, it, es, pt, el, nl, pl, zh (Mandarin), ja, ko, vi
  and ar. Use Whisper for other languages. No engine switch is automatic.

## Offline translation

Models manages one ML Kit download per language for Keys, Launcher, Translate
and Tube. English needs no download. Open **Offline translation** to add a
language or confirm removal for all clients. Upgrades preserve older apps’
private files. A language previously downloaded by a different package
needs one download in Models. No migration reads another app’s private data.

Bind explicitly to `uk.ccez.whisper/.TranslationService` with action
`uk.ccez.whisper.TRANSLATE`. Copy [ITranslation.aidl](android/app/src/main/aidl/uk/ccez/whisper/ITranslation.aidl).
Check the service package and its pinned certificate before sending text.
The service checks the client package and certificate on every transaction.

* Call `state(language)` off the main thread for each language. It returns
  0 for ready, 1 for missing or failed, 2 for downloading or −1 for denied
  or unsupported. Use language tags such as `en`, `fr-CA` and `pt-BR`.
* Call `request(language, wifiOnly)` to start a missing download. It returns
  the current state without waiting for the network. Concurrent requests
  share the first download and its network policy. Poll `state` while bound.
* Call `translate(text, from, to)` off the main thread. It runs locally and
  never requests a download. Failure, missing models or input or output over
  65,536 UTF-16 units return null. Models keeps one active translator,
  serializes calls, and closes it after two idle minutes. It does not log,
  store or transmit the text. ML Kit’s native debug output includes source
  and translated sentences. A process-local log filter blocks that tag
  before creating the translator.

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

Run `bun ~/SWE/ccez-tube/scripts/build-android.ts check` from this checkout
on z. After pushing main, `scripts/release.sh` uses that builder to test,
build remotely and sign on z. Only the private Android release repository
gets the APK and SHA-256 checksum. Install the verified release over the
current package to retain its downloads.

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
