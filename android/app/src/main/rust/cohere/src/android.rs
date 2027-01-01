use crate::engine::{self, Failure, Recognizer};
use jni::{
    JNIEnv,
    objects::{JByteArray, JObject, JString},
    sys::{jboolean, jbyteArray},
};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    ptr,
    sync::{Mutex, MutexGuard},
};

// A Session is Send but not Sync. Never expose a pointer to the JVM, or
// unmap the weights while a Binder thread has a decode in progress.
static ENGINE: Mutex<Option<(PathBuf, Recognizer)>> = Mutex::new(None);

// The session, dropped first if a panic left it in an unknown state.
fn recovered() -> MutexGuard<'static, Option<(PathBuf, Recognizer)>> {
    ENGINE.lock().unwrap_or_else(|e| {
        let mut broken = e.into_inner();
        *broken = None;
        ENGINE.clear_poison();
        broken
    })
}

// Do not unwind across JNI. A poisoned session is refused until close or the
// next load drops it.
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
        let mut current = recovered();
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
    let result = catch_unwind(AssertUnwindSafe(|| {
        let timed = timed != 0;
        let broken = |_| Failure::Engine;
        if !engine::valid_size(env.get_array_length(&pcm).map_err(broken)? as usize, timed) {
            return Err(Failure::Size);
        }
        let lang: String = env.get_string(&lang).map_err(broken)?.into();
        let mut current = ENGINE.lock().map_err(|_| Failure::Engine)?;
        let (_, engine) = current.as_mut().ok_or(Failure::Engine)?;
        // Copy only after validating the bound. Do not pin JVM memory while decoding.
        let pcm = env.convert_byte_array(&pcm).map_err(broken)?;
        let output = engine.try_decode(&pcm, &lang, timed)?;
        Ok(env
            .byte_array_from_slice(&output)
            .map_err(broken)?
            .into_raw())
    }))
    .unwrap_or(Err(Failure::Engine));
    result.unwrap_or_else(|failure| {
        // The service reloads after a broken engine, not after a refused clip.
        let class = match failure {
            Failure::Engine => "java/lang/IllegalStateException",
            _ => "java/lang/IllegalArgumentException",
        };
        if !env.exception_check().unwrap_or(true) {
            let _ = env.throw_new(class, failure.reason());
        }
        ptr::null_mut()
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_uk_ccez_whisper_Cohere_close(_: JNIEnv, _: JObject) {
    guarded(|| {
        *recovered() = None;
        Some(())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_does_not_refuse_the_next_load() {
        let panicked = guarded::<()>(|| {
            let _held = ENGINE.lock().unwrap();
            panic!("decode");
        });
        assert!(panicked.is_none() && ENGINE.lock().is_err());
        assert!(recovered().is_none());
        assert!(ENGINE.lock().is_ok());
    }
}
