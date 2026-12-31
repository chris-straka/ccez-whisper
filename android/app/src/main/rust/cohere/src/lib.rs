//! Shared local speech recognition for Android Models and the desktop worker.
#[cfg(feature = "android-jni")]
mod android;
mod engine;
mod speech;
pub use engine::Recognizer;
