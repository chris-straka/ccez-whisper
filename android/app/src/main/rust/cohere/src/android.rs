use crate::engine::{self, Recognizer};
use jni::{
    JNIEnv,
    objects::{JByteArray, JObject, JString},
    sys::{jboolean, jbyteArray},
};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    ptr,
    sync::Mutex,
};

// A Session is Send but not Sync. Never expose a pointer to the JVM, or
// unmap the weights while a Binder thread has a decode in progress.
static ENGINE: Mutex<Option<(PathBuf, Recognizer)>> = Mutex::new(None);

// Do not unwind across JNI. Reject a poisoned session until close drops it.
fn guarded<T>(f: impl FnOnce() -> Option<T>) -> Option<T> {
    catch_unwind(AssertUnwindSafe(f)).ok().flatten()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_uk_ccez_whisper_Cohere_load(
    mut env: JNIEnv,
    _: JObject,
    path: JString,
    vad: JString,
) -> jboolean {
    guarded(|| {
        let name: String = env.get_string(&path).ok()?.into();
        let path = PathBuf::from(name);
        let mut current = ENGINE.lock().ok()?;
        if current.as_ref().is_some_and(|(loaded, _)| *loaded == path) {
            return Some(());
        }
        // Unmap the previous GGUF before loading a different model.
        *current = None;
        let vad: String = env.get_string(&vad).ok()?.into();
        let engine = Recognizer::open(&path, std::path::Path::new(&vad))?;
        *current = Some((path, engine));
        Some(())
    })
    .is_some()
    .into()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_uk_ccez_whisper_Cohere_decode(
    mut env: JNIEnv,
    _: JObject,
    pcm: JByteArray,
    lang: JString,
    timed: jboolean,
) -> jbyteArray {
    guarded(|| {
        let timed = timed != 0;
        if !engine::valid_size(env.get_array_length(&pcm).ok()? as usize, timed) {
            return None;
        }
        let lang: String = env.get_string(&lang).ok()?.into();
        let mut current = ENGINE.lock().ok()?;
        let (_, engine) = current.as_mut()?;
        // Copy only after validating the bound. Do not pin JVM memory while decoding.
        let pcm = env.convert_byte_array(&pcm).ok()?;
        let output = engine.decode(&pcm, &lang, timed)?;
        Some(env.byte_array_from_slice(&output).ok()?.into_raw())
    })
    .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_uk_ccez_whisper_Cohere_close(_: JNIEnv, _: JObject) {
    guarded(|| {
        let mut current = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
        *current = None;
        ENGINE.clear_poison();
        Some(())
    });
}
