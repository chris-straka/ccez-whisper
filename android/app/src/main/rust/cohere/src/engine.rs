use serde_json::json;
use std::{path::Path, sync::Once};
use transcribe_cpp::{
    Backend, Model, ModelOptions, RunOptions, Session, SessionOptions, TimestampKind, Transcript,
    TranscriptStyle, Word,
};
use unicode_general_category::{GeneralCategory, get_general_category};

const RATE: usize = 16_000;

pub fn valid_size(bytes: usize, timed: bool) -> bool {
    let seconds = if timed { 35 } else { 600 };
    bytes > 0 && bytes.is_multiple_of(2) && bytes <= RATE * 2 * seconds
}

pub struct Recognizer {
    session: Session,
    languages: Vec<String>,
}

impl Recognizer {
    pub fn open(path: &Path) -> Option<Self> {
        if !path.is_absolute() || !path.is_file() {
            return None;
        }
        static QUIET: Once = Once::new();
        QUIET.call_once(transcribe_cpp::disable_logging);
        let model = Model::load_with(
            path,
            &ModelOptions {
                backend: Backend::Cpu,
                ..Default::default()
            },
        )
        .ok()?;
        let caps = model.capabilities().ok()?;
        if model.arch() != "cohere_v2"
            || !matches!(
                model.variant().as_str(),
                "cohere-transcribe-2.0" | "cohere-transcribe-2.0-nano"
            )
            || caps.native_sample_rate != RATE as i32
            || !matches!(
                caps.max_timestamp_kind,
                TimestampKind::Word | TimestampKind::Token
            )
        {
            return None;
        }
        let session = model
            .session_with(&SessionOptions {
                n_threads: 4,
                ..Default::default()
            })
            .ok()?;
        Some(Self {
            session,
            languages: caps.languages,
        })
    }

    pub fn decode(&mut self, pcm: &[u8], lang: &str, timed: bool) -> Option<Vec<u8>> {
        if !valid_size(pcm.len(), timed) {
            return None;
        }
        let language = match lang {
            "" | "auto" => None,
            code if self.languages.iter().any(|s| s == code) => Some(code.to_owned()),
            _ => return None,
        };
        let hint = language.as_deref().unwrap_or("auto");
        if pcm.iter().all(|&b| b == 0) {
            return if timed {
                words(Transcript::default(), hint, 0)
            } else {
                Some(Vec::new())
            };
        }
        let samples: Vec<f32> = pcm
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| f32::from(i16::from_le_bytes(pair)) / 32768.0)
            .collect();
        let options = RunOptions {
            language,
            timestamps: if timed {
                TimestampKind::Word
            } else {
                TimestampKind::None
            },
            transcript_style: if timed {
                TranscriptStyle::Default
            } else {
                TranscriptStyle::Clean
            },
            ..Default::default()
        };
        let result = self.session.run(&samples, &options).ok()?;
        if self.session.was_truncated() {
            return None;
        }
        if timed {
            words(
                result,
                options.language.as_deref().unwrap_or("auto"),
                samples.len(),
            )
        } else {
            Some(result.text.into_bytes())
        }
    }
}

// The aligner skips standalone punctuation (often Japanese 、 and 。), but
// it also skips some rare characters. Only punctuation belongs on a nearby
// word. The complete transcript remains available separately without times.
fn restore_marks(mut text: &str, words: &mut [Word]) -> Option<()> {
    fn marks(gap: &str) -> impl Iterator<Item = char> {
        gap.chars()
            .filter(|&c| get_general_category(c).abbreviation().starts_with('P'))
    }

    let mut previous: Option<&mut String> = None;
    for word in words {
        let token = word.text.trim();
        let (gap, tail) = text.split_once(token)?;
        let before = match previous {
            None => gap,
            Some(last) => {
                let split = gap
                    .find(|ch| {
                        matches!(
                            get_general_category(ch),
                            GeneralCategory::OpenPunctuation | GeneralCategory::InitialPunctuation
                        )
                    })
                    .unwrap_or(gap.len());
                last.extend(marks(&gap[..split]));
                &gap[split..]
            }
        };
        word.text = marks(before).chain(token.chars()).collect();
        previous = Some(&mut word.text);
        text = tail;
    }
    if !text.trim().is_empty() {
        previous?.extend(marks(text));
    }
    Some(())
}

fn words(mut result: Transcript, hint: &str, samples: usize) -> Option<Vec<u8>> {
    let lang = result
        .language
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(hint);
    let limit = (samples * 1000).div_ceil(RATE) as i64;
    result.words.retain(|w| !w.text.trim().is_empty());
    restore_marks(&result.text, &mut result.words)?;
    let mut segments = Vec::with_capacity(result.words.len());
    for word in result.words {
        let t0 = word.t0_ms;
        let t1 = word.t1_ms.min(limit);
        if t0 < 0 || t0 > t1 {
            return None;
        }
        segments.push(json!({"t0": t0, "t1": t1, "text": word.text}));
    }
    serde_json::to_vec(&json!({"lang": lang, "text": result.text, "segments": segments})).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn transcript(text: &str, tokens: &[&str]) -> Transcript {
        let words = tokens
            .iter()
            .enumerate()
            .map(|(i, text)| Word {
                text: text.to_string(),
                t0_ms: 100 * i as i64,
                t1_ms: 100 * (i + 1) as i64,
                ..Default::default()
            })
            .collect();
        Transcript {
            text: text.to_owned(),
            words,
            ..Default::default()
        }
    }

    #[test]
    fn pcm_bounds_are_in_bytes() {
        for (timed, seconds) in [(true, 35), (false, 600)] {
            let max = seconds * 32000;
            assert!(!valid_size(0, timed));
            assert!(valid_size(2, timed));
            assert!(!valid_size(max - 1, timed));
            assert!(valid_size(max, timed));
            assert!(!valid_size(max + 2, timed));
        }
    }

    #[test]
    fn preserves_unaligned_japanese_marks_and_detected_language() {
        let mut result = transcript("「今日、明日。」『明日？』", &["今日", "明日", "明日"]);
        result.language = Some("ja".to_owned());
        let json: Value = serde_json::from_slice(&words(result, "auto", RATE).unwrap()).unwrap();
        assert_eq!(
            json,
            json!({"lang":"ja","text":"「今日、明日。」『明日？』","segments":[
                {"t0":0,"t1":100,"text":"「今日、"},
                {"t0":100,"t1":200,"text":"明日。」"},
                {"t0":200,"t1":300,"text":"『明日？』"}
            ]})
        );
    }

    #[test]
    fn keeps_existing_punctuation_and_clamps_to_audio() {
        let result = transcript("Hello, world!", &[" Hello,", " world!"]);
        let json: Value = serde_json::from_slice(&words(result, "en", 2400).unwrap()).unwrap();
        assert_eq!(
            json,
            json!({"lang":"en","text":"Hello, world!","segments":[
                {"t0":0,"t1":100,"text":"Hello,"},
                {"t0":100,"t1":150,"text":"world!"}
            ]})
        );
    }

    #[test]
    fn unaligned_speech_stays_in_the_transcript_only() {
        let text = "Intro「車椅子」、42 extra words! 終";
        let result = transcript(text, &["車", "子"]);
        let value: Value = serde_json::from_slice(&words(result, "ja", RATE).unwrap()).unwrap();
        assert_eq!(value["text"], text);
        assert_eq!(
            value["segments"],
            json!([
                {"t0":0,"t1":100,"text":"「車"},
                {"t0":100,"t1":200,"text":"子」、!"}
            ])
        );
    }

    #[test]
    fn silence_is_valid_but_missing_or_invalid_timing_fails() {
        assert!(words(Transcript::default(), "en", RATE).is_some());
        assert!(words(transcript("Hello", &[]), "en", RATE).is_none());
        assert!(words(transcript("Hello", &["Other"]), "en", RATE).is_none());
        let mut result = transcript("Hello", &["Hello"]);
        result.words[0].t0_ms = -10;
        assert!(words(result, "en", RATE).is_none());
        assert!(words(transcript("One two", &["One", "two"]), "en", 160).is_none());
    }
}
