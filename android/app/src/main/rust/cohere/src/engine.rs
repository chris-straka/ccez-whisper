use serde_json::{Value, json};
use std::{path::Path, sync::Once};
use transcribe_cpp::{
    Backend, Model, ModelOptions, RunOptions, Session, SessionOptions, TimestampKind, Transcript,
    TranscriptStyle, Word,
};
use unicode_general_category::{GeneralCategory, get_general_category};

use crate::speech::{Detector, RATE};

pub fn valid_size(bytes: usize, timed: bool) -> bool {
    let seconds = if timed { 35 } else { 600 };
    bytes > 0 && bytes.is_multiple_of(2) && bytes <= RATE * 2 * seconds
}

pub struct Recognizer {
    session: Session,
    detector: Detector,
    languages: Vec<String>,
}

impl Recognizer {
    pub fn open(path: &Path, vad_path: &Path) -> Option<Self> {
        if !path.is_absolute() || !path.is_file() {
            return None;
        }
        static QUIET: Once = Once::new();
        QUIET.call_once(transcribe_cpp::disable_logging);
        let model = Model::load_with(
            path,
            &ModelOptions {
                backend: if cfg!(feature = "metal") {
                    Backend::Auto
                } else {
                    Backend::Cpu
                },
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
                n_threads: if cfg!(feature = "metal") { 3 } else { 4 },
                ..Default::default()
            })
            .ok()?;
        Some(Self {
            detector: Detector::open(vad_path)?,
            session,
            languages: caps.languages,
        })
    }

    pub fn decode(&mut self, pcm: &[u8], lang: &str, timed: bool) -> Option<Vec<u8>> {
        if !valid_size(pcm.len(), timed) {
            return None;
        }
        let samples: Vec<f32> = pcm
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| f32::from(i16::from_le_bytes(pair)) / 32768.0)
            .collect();
        if timed {
            serde_json::to_vec(&self.timed(&samples, lang)?).ok()
        } else {
            Some(self.recognize(&samples, lang, false)?.text.into_bytes())
        }
    }

    pub fn timed(&mut self, samples: &[f32], lang: &str) -> Option<Value> {
        let hint = if lang.is_empty() { "auto" } else { lang };
        words(self.recognize(samples, hint, true)?, hint, samples.len())
    }

    fn recognize(&mut self, samples: &[f32], lang: &str, timed: bool) -> Option<Transcript> {
        if !valid_size(samples.len().checked_mul(2)?, timed) {
            return None;
        }
        let language = match lang {
            "" | "auto" => None,
            code if self.languages.iter().any(|s| s == code) => Some(code.to_owned()),
            _ => return None,
        };
        let mut options = RunOptions {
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
        let mut result = Transcript::default();
        for range in self.detector.regions(samples)? {
            let part = self.session.run(&samples[range.clone()], &options).ok()?;
            if self.session.was_truncated() {
                return None;
            }
            if options.language.is_none() && !part.text.trim().is_empty() {
                options.language = part.language.clone().filter(|s| !s.is_empty());
            }
            append(&mut result, part, range, timed)?;
        }
        Some(result)
    }
}

fn append(
    result: &mut Transcript,
    mut part: Transcript,
    range: std::ops::Range<usize>,
    timed: bool,
) -> Option<()> {
    if part.text.trim().is_empty() {
        return Some(());
    }
    if timed {
        let offset = (range.start * 1000 / RATE) as i64;
        let end = (range.end * 1000).div_ceil(RATE) as i64;
        if part.words.is_empty() {
            return None;
        }
        for word in &mut part.words {
            if word.t0_ms < 0 || word.t1_ms < word.t0_ms {
                return None;
            }
            word.t0_ms = word.t0_ms.checked_add(offset)?;
            word.t1_ms = word.t1_ms.checked_add(offset)?.min(end);
            if word.t0_ms > word.t1_ms {
                return None;
            }
        }
        result.words.append(&mut part.words);
    }
    if result.language.is_none() {
        result.language = part.language;
    }
    if !result.text.is_empty() {
        result.text.push(' ');
    }
    result.text.push_str(part.text.trim());
    Some(())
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

fn words(mut result: Transcript, hint: &str, samples: usize) -> Option<Value> {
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
    Some(json!({"lang": lang, "text": result.text, "segments": segments}))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn removed_silence_never_compresses_the_timeline() {
        let mut result = Transcript::default();
        append(
            &mut result,
            transcript("Bonjour", &["Bonjour"]),
            0..RATE,
            true,
        )
        .unwrap();
        append(
            &mut result,
            transcript("encore", &["encore"]),
            8 * RATE..9 * RATE,
            true,
        )
        .unwrap();
        assert_eq!(result.text, "Bonjour encore");
        assert_eq!(result.words[1].t0_ms, 8_000);
        assert_eq!(result.words[1].t1_ms, 8_100);
        assert!(append(&mut result, transcript("missing", &[]), 0..RATE, true).is_none());
    }

    #[test]
    #[ignore = "requires COHERE_GGUF and SILERO_GGUF"]
    fn silence_with_one_tick_has_no_words() {
        let model = std::env::var_os("COHERE_GGUF").unwrap();
        let vad = std::env::var_os("SILERO_GGUF").unwrap();
        let mut engine = Recognizer::open(Path::new(&model), Path::new(&vad)).unwrap();
        let mut pcm = vec![0; RATE * 2 * 10];
        for tick in [0, 1, 127] {
            pcm[RATE * 10] = tick;
            let reply = engine.decode(&pcm, "en", true).unwrap();
            let timed: Value = serde_json::from_slice(&reply).unwrap();
            assert_eq!(timed, json!({"lang":"en", "text":"", "segments":[]}));
            assert!(engine.decode(&pcm, "en", false).unwrap().is_empty());
        }
        assert!(engine.decode(&pcm, "unsupported", true).is_none());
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
        let json: Value = words(result, "auto", RATE).unwrap();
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
        let json: Value = words(result, "en", 2400).unwrap();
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
        let value: Value = words(result, "ja", RATE).unwrap();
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
