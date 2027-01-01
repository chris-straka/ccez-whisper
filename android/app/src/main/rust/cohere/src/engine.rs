use serde_json::{Value, json};
use std::{ops::Range, path::Path, sync::Once};
use transcribe_cpp::{
    Backend, Error, Model, ModelOptions, RunOptions, Session, SessionOptions, TimestampKind,
    Transcript, TranscriptStyle, Word,
};
use unicode_general_category::{GeneralCategory, get_general_category};

use crate::speech::{Detector, RATE};

/// Why a clip has no transcript. Fixed words, safe to log.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Failure {
    Size,
    Language,
    Truncated,
    Timing,
    Engine,
}

impl Failure {
    #[cfg(feature = "android-jni")]
    pub fn reason(self) -> &'static str {
        match self {
            Self::Size => "bad size",
            Self::Language => "unsupported language",
            Self::Truncated => "truncated",
            Self::Timing => "no word times",
            Self::Engine => "engine error",
        }
    }
}

pub fn valid_size(bytes: usize, timed: bool) -> bool {
    let seconds = if timed { 35 } else { 600 };
    bytes > 0 && bytes.is_multiple_of(2) && bytes <= RATE * 2 * seconds
}

pub struct Recognizer {
    session: Session,
    detector: Detector,
    languages: Vec<String>,
    batch_phrases: bool,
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
                n_threads: if cfg!(feature = "metal") {
                    3
                } else if cfg!(target_os = "android")
                    && std::thread::available_parallelism().is_ok_and(|n| n.get() >= 8)
                {
                    // Using every core slowed down the parallel matrix operations.
                    6
                } else {
                    4
                },
                ..Default::default()
            })
            .ok()?;
        Some(Self {
            detector: Detector::open(vad_path)?,
            session,
            languages: caps.languages,
            batch_phrases: cfg!(target_os = "android")
                && model.variant() == "cohere-transcribe-2.0-nano",
        })
    }

    pub fn decode(&mut self, pcm: &[u8], lang: &str, timed: bool) -> Option<Vec<u8>> {
        self.try_decode(pcm, lang, timed).ok()
    }

    pub(crate) fn try_decode(
        &mut self,
        pcm: &[u8],
        lang: &str,
        timed: bool,
    ) -> Result<Vec<u8>, Failure> {
        if !valid_size(pcm.len(), timed) {
            return Err(Failure::Size);
        }
        let samples: Vec<f32> = pcm
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| f32::from(i16::from_le_bytes(pair)) / 32768.0)
            .collect();
        if timed {
            serde_json::to_vec(&self.try_timed(&samples, lang)?).map_err(|_| Failure::Engine)
        } else {
            Ok(self.recognize(&samples, lang, false)?.text.into_bytes())
        }
    }

    pub fn timed(&mut self, samples: &[f32], lang: &str) -> Option<Value> {
        self.try_timed(samples, lang).ok()
    }

    fn try_timed(&mut self, samples: &[f32], lang: &str) -> Result<Value, Failure> {
        let hint = if lang.is_empty() { "auto" } else { lang };
        words(self.recognize(samples, hint, true)?, hint, samples.len()).ok_or(Failure::Timing)
    }

    fn recognize(
        &mut self,
        samples: &[f32],
        lang: &str,
        timed: bool,
    ) -> Result<Transcript, Failure> {
        if !valid_size(samples.len().saturating_mul(2), timed) {
            return Err(Failure::Size);
        }
        let language = match lang {
            "" | "auto" => None,
            code if self.languages.iter().any(|s| s == code) => Some(code.to_owned()),
            _ => return Err(Failure::Language),
        };
        let mut options = RunOptions {
            language,
            timestamps: if timed {
                TimestampKind::Word
            } else {
                TimestampKind::None
            },
            // Keep every word. Clean drops fillers and false starts.
            transcript_style: TranscriptStyle::Verbatim,
            ..Default::default()
        };
        let Self {
            session, detector, ..
        } = self;
        let regions = detector.regions(samples).ok_or(Failure::Engine)?;
        let mut result = Transcript::default();
        in_parts(samples, regions.into_iter(), |range, retry| {
            let audio = &samples[range.clone()];
            // A cut can leave a pause alone, where the model invents words.
            if retry && detector.regions(audio).ok_or(Failure::Engine)?.is_empty() {
                return Ok(());
            }
            let (part, whole) = if timed {
                run(session, audio, &options)?
            } else {
                // A rejected switch still needs word timings. Both checks use
                // exactly the same high-confidence spans of this region.
                let mut speech = None;
                let split = phrases(audio).and_then(|parts| {
                    speech = detector.clear_speech(audio);
                    switched(
                        session,
                        audio,
                        &options,
                        parts,
                        speech.as_deref()?,
                        self.batch_phrases,
                    )
                });
                match split {
                    Some(part) => (part, true),
                    None => complete(session, detector, audio, &options, 2, speech)?,
                }
            };
            if options.language.is_none() && !part.text.trim().is_empty() {
                options.language = part.language.clone().filter(|s| !s.is_empty());
            }
            if !whole {
                return Err(Failure::Truncated);
            }
            append(&mut result, part, range, timed).ok_or(Failure::Timing)
        })?;
        Ok(result)
    }
}

/// A single language hint can turn an entire sentence into plausible words
/// in the wrong language. Try the phrases separately, retaining the ordinary
/// contextual decode as the fallback for any ambiguity.
fn switched(
    session: &mut Session,
    audio: &[f32],
    options: &RunOptions,
    parts: Vec<Range<usize>>,
    speech: &[Range<usize>],
    batch: bool,
) -> Option<Transcript> {
    for range in &parts {
        if speech_in(speech, range.start, range.end) < UNHEARD || !has_detail(&audio[range.clone()])
        {
            return None;
        }
    }

    let auto = RunOptions {
        language: None,
        ..options.clone()
    };
    // Android Nano checks the languages together before generating text.
    // Bound the number of simultaneous decoder caches. Longer sequences
    // and models with larger caches keep the one-at-a-time path.
    let mut readings = Vec::with_capacity(parts.len());
    if batch && parts.len() <= 4 {
        let clips: Vec<_> = parts.into_iter().map(|r| &audio[r]).collect();
        let results = session.run_batch(&clips, &auto).ok()?;
        if results.len() != clips.len() {
            return None;
        }
        for (samples, result) in clips.into_iter().zip(results) {
            let part = result.ok()?;
            if !single_sentence(&part.text) {
                return None;
            }
            readings.push((samples, part));
        }
    } else {
        for range in parts {
            let samples = &audio[range];
            let (part, intact) = run(session, samples, &auto).ok()?;
            if !intact || !single_sentence(&part.text) {
                return None;
            }
            readings.push((samples, part));
        }
    }
    let first = readings.first()?.1.language.as_ref()?;
    if readings
        .iter()
        .all(|(_, part)| part.language.as_ref() == Some(first))
    {
        return None;
    }

    let mut text = String::new();
    for (samples, part) in &readings {
        let language = part.language.as_ref()?;
        if Some(language) != options.language.as_ref()
            && !confident(part.language_allowed_mass, || {
                let check = RunOptions {
                    allowed_languages: Some(vec![language.clone()]),
                    ..auto.clone()
                };
                let (evidence, intact) = run(session, samples, &check).ok()?;
                intact.then_some(evidence.language_allowed_mass?)
            })
        {
            return None;
        }
        join(&mut text, part.text.trim());
    }
    Some(Transcript {
        text,
        language: Some(first.clone()),
        ..Default::default()
    })
}

/// Android returns the winning language's probability during auto detection.
/// Unpatched builds need a second pass restricted to that one language.
fn confident(mass: Option<f32>, probe: impl FnOnce() -> Option<f32>) -> bool {
    mass.or_else(probe)
        .is_some_and(|p| (0.90..=1.0).contains(&p))
}

fn single_sentence(text: &str) -> bool {
    let body = text.trim_end_matches(|c: char| !c.is_alphanumeric());
    sentence(text) && !body.contains(STOPS)
}

/// Look for at least 200 ms at 20 dB below the mean, leaving enough
/// speech on each side. Divide the pause without discarding any samples.
fn phrases(audio: &[f32]) -> Option<Vec<Range<usize>>> {
    const STEP: usize = RATE / 100;
    const MIN: usize = RATE * 8 / 10;
    if !(2 * MIN..=ONE_PASS).contains(&audio.len()) {
        return None;
    }
    let power = audio
        .as_chunks::<STEP>()
        .0
        .iter()
        .map(|frame| frame.iter().map(|x| x * x).sum::<f32>());
    let floor = power.clone().sum::<f32>() / power.len() as f32 / 100.0;
    let mut start = 0;
    let mut ranges = vec![];
    let mut quiet = 0;
    for (i, level) in power.enumerate() {
        if level < floor {
            quiet += 1;
            continue;
        }
        if quiet >= 20 {
            let cut = (i - quiet / 2) * STEP;
            if cut >= start + MIN && audio.len() - cut >= MIN {
                ranges.push(start..cut);
                start = cut;
            }
        }
        quiet = 0;
    }
    if ranges.is_empty() {
        return None;
    }
    ranges.push(start..audio.len());
    Some(ranges)
}

fn speech_in(speech: &[Range<usize>], from: usize, to: usize) -> usize {
    speech
        .iter()
        .map(|s| s.end.min(to).saturating_sub(s.start.max(from)))
        .sum()
}

fn run(
    session: &mut Session,
    audio: &[f32],
    options: &RunOptions,
) -> Result<(Transcript, bool), Failure> {
    match session.run(audio, options) {
        Ok(part) => Ok((part, !session.was_truncated())),
        Err(Error::OutputTruncated { partial, .. } | Error::OutputRepetition { partial, .. }) => {
            Ok((partial.map(|p| *p).unwrap_or_default(), false))
        }
        Err(_) => Err(Failure::Engine),
    }
}

// A switch of language can leave a sentence out. Count speech in the gap,
// not the pauses around it or the decoder's ordinary slack between words.
const UNHEARD: usize = RATE * 55 / 100;
const ONE_PASS: usize = 30 * RATE;

/// Hear a region, then any speech in it that got no words, each on its own.
fn complete(
    session: &mut Session,
    detector: &mut Detector,
    audio: &[f32],
    options: &RunOptions,
    depth: usize,
    speech: Option<Vec<Range<usize>>>,
) -> Result<(Transcript, bool), Failure> {
    if depth == 0 || audio.len() > ONE_PASS {
        return run(session, audio, options);
    }
    let timed = RunOptions {
        timestamps: TimestampKind::Word,
        ..options.clone()
    };
    let (mut part, whole) = match run(session, audio, &timed) {
        Err(_) => return run(session, audio, options),
        Ok(heard) => heard,
    };
    if !whole || part.words.is_empty() {
        return Ok((part, whole));
    }
    let Some(at) = places(&part.text, &part.words) else {
        return Ok((part, whole));
    };
    let speech = speech
        .or_else(|| detector.clear_speech(audio))
        .ok_or(Failure::Engine)?;
    let times: Vec<_> = part
        .words
        .iter()
        .map(|w| {
            // Probe the tail of a long timestamp for a missing sentence.
            let end = if w.t1_ms - w.t0_ms >= 1800 {
                w.t0_ms + 700
            } else {
                w.t1_ms
            };
            samples(w.t0_ms, audio.len())..samples(end, audio.len())
        })
        .collect();
    let anywhere = RunOptions {
        language: None,
        ..options.clone()
    };
    for (next, gap) in unheard(&speech, &times, audio.len()).into_iter().rev() {
        let place = at.get(next).copied().unwrap_or(part.text.len());
        let missing = &audio[gap.clone()];
        if !between(&part.text, place) || !has_detail(missing) {
            continue;
        }
        let (found, whole) = complete(session, detector, missing, &anywhere, depth - 1, None)?;
        if !whole {
            continue;
        }
        let recovered = if next == 0 {
            &found.text
        } else {
            let previous = &part.words[next - 1];
            let end = samples(previous.t1_ms, audio.len());
            after_overlap(&previous.text, end.saturating_sub(gap.start), &found)
        };
        if sentence(recovered) {
            part.text = insert(&part.text, place, recovered);
        }
    }
    Ok((part, whole))
}

const STOPS: [char; 8] = ['.', '?', '!', '…', '。', '？', '！', '؟'];

/// A single timestamp can cover a whole unspaced sentence. Probing its
/// tail can repeat the ending before picking up genuinely missing speech.
fn after_overlap<'a>(previous: &str, overlap: usize, found: &'a Transcript) -> &'a str {
    let text = &found.text;
    if overlap == 0 || !previous.chars().any(unspaced) {
        return text;
    }
    // A repetition that starts beyond the original timestamp is deliberate.
    if let Some(first) = found.words.first()
        && samples(first.t0_ms, overlap) == overlap
    {
        return text;
    }
    // Only trim a complete phrase at the start of the reread. Never remove
    // a later repetition or a few letters from the middle of a sentence.
    let first = text.split_inclusive(STOPS).next().unwrap_or_default();
    let tail = first.trim_matches(|c: char| !c.is_alphanumeric());
    let signs = tail.chars().filter(|&c| unspaced(c) && c.is_alphanumeric());
    if signs.count() >= 3 && previous.split(STOPS).any(|s| s.trim_end().ends_with(tail)) {
        text[first.len()..].trim_start()
    } else {
        text
    }
}

/// A low rumble or muffled voice can score as speech for a whole second.
/// Before adding words, require 100 ms with some higher frequencies. The
/// second difference attenuates low tones (gain 1/8 near 900 Hz at 16 kHz).
/// Ignore quiet frames so that hiss in a pause cannot qualify the gap.
fn has_detail(audio: &[f32]) -> bool {
    const FRAME: usize = RATE / 50;
    let peak = audio.iter().map(|v| v.abs()).fold(0.0_f32, f32::max);
    let floor = FRAME as f32 * (peak * 0.03).powi(2);
    audio
        .as_chunks::<FRAME>()
        .0
        .iter()
        .filter(|frame| {
            let energy: f32 = frame.iter().map(|v| v * v).sum();
            if energy <= floor {
                return false;
            }
            let high: f32 = frame
                .windows(3)
                .map(|v| (v[0] - 2.0 * v[1] + v[2]).powi(2))
                .sum();
            high * 64.0 > energy
        })
        .nth(4)
        .is_some()
}

/// Only for rereads. Hums, laughs and breaths often decode as one or two
/// words, sometimes repeated. Chinese and Japanese need no spaces.
fn sentence(text: &str) -> bool {
    let mut words: Vec<String> = vec![];
    let mut signs = 0;
    for word in text.split_whitespace() {
        signs += word
            .chars()
            .filter(|&c| unspaced(c) && c.is_alphanumeric())
            .count();
        let word: String = word
            .chars()
            .filter(|&c| c.is_alphanumeric() && !unspaced(c))
            .flat_map(char::to_lowercase)
            .collect();
        if !word.is_empty() && !words.contains(&word) {
            words.push(word);
        }
        if words.len() >= 3 || signs >= 5 {
            return true;
        }
    }
    false
}

/// Allow a missing sentence at either edge or after a sentence ending,
/// including one inside closing quotes.
fn between(text: &str, at: usize) -> bool {
    let (before, after) = text.split_at(at);
    if before.trim().is_empty() || after.trim().is_empty() {
        return true;
    }
    for c in before.chars().rev() {
        if STOPS.contains(&c) {
            return true;
        }
        if c.is_alphanumeric() {
            return false;
        }
    }
    false
}

fn samples(ms: i64, len: usize) -> usize {
    (ms.max(0) as usize * (RATE / 1000)).min(len)
}

/// Stretches without words that hold speech, and the word each one precedes.
fn unheard(
    speech: &[Range<usize>],
    words: &[Range<usize>],
    len: usize,
) -> Vec<(usize, Range<usize>)> {
    let mut output = vec![];
    let mut from = 0;
    for next in 0..=words.len() {
        let to = words.get(next).map_or(len, |w| w.start);
        if speech_in(speech, from, to) >= UNHEARD {
            output.push((next, from..to));
        }
        from = from.max(words.get(next).map_or(len, |w| w.end));
    }
    output
}

/// Where each timed word starts in the text. None if they don't line up.
fn places(text: &str, words: &[Word]) -> Option<Vec<usize>> {
    let mut from = 0;
    words
        .iter()
        .map(|w| {
            let word = w.text.trim();
            let at = from + text[from..].find(word)?;
            from = at + word.len();
            // Its opening marks belong to it: ¿ or a quote.
            let before = text[..at].trim_end_matches(|c: char| {
                !c.is_whitespace()
                    && matches!(
                        get_general_category(c),
                        GeneralCategory::OpenPunctuation | GeneralCategory::InitialPunctuation
                    )
                    || matches!(c, '¿' | '¡')
            });
            Some(before.len())
        })
        .collect()
}

fn insert(text: &str, at: usize, found: &str) -> String {
    let mut output = String::new();
    for piece in [&text[..at], found, &text[at..]] {
        join(&mut output, piece.trim());
    }
    output
}

fn join(text: &mut String, next: &str) {
    let beside = [text.chars().last(), next.chars().next()];
    if beside.iter().all(Option::is_some) && !beside.into_iter().flatten().any(unspaced) {
        text.push(' ');
    }
    text.push_str(next);
}

// The decoder can repeat itself to its length limit ("no" forty times), which
// leaves the rest of the region unheard. Shorter parts give it less to loop on.
// Every loop runs to the limit, so their number per clip bounds the time.
const LOOPS: usize = 8;
const SHORTEST: usize = 3 * RATE;

/// Hear each region whole, or else in parts. One unheard part fails the clip.
fn in_parts(
    audio: &[f32],
    regions: impl DoubleEndedIterator<Item = Range<usize>>,
    mut hear: impl FnMut(Range<usize>, bool) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let mut loops = 0;
    let mut todo: Vec<_> = regions.rev().map(|r| (r, false)).collect();
    while let Some((range, retry)) = todo.pop() {
        match hear(range.clone(), retry) {
            Err(Failure::Truncated) if loops < LOOPS && range.len() >= SHORTEST => {
                loops += 1;
                todo.extend(cut(audio, range).into_iter().rev().map(|r| (r, true)));
            }
            other => other?,
        }
    }
    Ok(())
}

// Two parts, or as many as bring a long region down to single passes at once:
// halving ten minutes step by step would decode all of it again each time.
fn cut(audio: &[f32], range: Range<usize>) -> Vec<Range<usize>> {
    let count = range.len().div_ceil(18 * RATE).max(2);
    let size = range.len() / count;
    let mut start = range.start;
    let mut parts = Vec::with_capacity(count);
    for k in 1..count {
        let end = quietest(audio, range.start + k * size, size / 3);
        parts.push(start..end);
        start = end;
    }
    parts.push(start..range.end);
    parts
}

/// The middle of the quietest tenth of a second within `reach` of `near`.
fn quietest(audio: &[f32], near: usize, reach: usize) -> usize {
    const HALF: usize = RATE / 20;
    const STEP: usize = RATE / 100;
    let energy = |at: usize| -> f32 { audio[at - HALF..at + HALF].iter().map(|v| v * v).sum() };
    let steps = reach.saturating_sub(HALF) / STEP;
    // From the middle outwards: equal silence cuts nearest to it.
    (0..=steps)
        .flat_map(|k| [near - k * STEP, near + k * STEP])
        .map(|at| (at, energy(at)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map_or(near, |(at, _)| at)
}

fn append(
    result: &mut Transcript,
    mut part: Transcript,
    range: Range<usize>,
    timed: bool,
) -> Option<()> {
    let text = part.text.trim();
    if text.is_empty() {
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
    join(&mut result.text, text);
    Some(())
}

// Chinese and Japanese, with their punctuation and wide forms, take no spaces.
// The characters tell, whether the language was given, detected or unknown.
fn unspaced(c: char) -> bool {
    matches!(c, '\u{3000}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' | '\u{3400}'..='\u{4dbf}'
        | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff01}'..='\u{ff9f}'
        | '\u{20000}'..='\u{3ffff}')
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
    use std::iter::once;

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
    fn chinese_and_japanese_regions_join_without_a_space() {
        for (lang, parts, text) in [
            (Some("ja"), ["今日は。", "明日も。"], "今日は。明日も。"),
            (Some("zh"), ["你好", "Anna来了"], "你好Anna来了"),
            (None, ["テスト", "です"], "テストです"),
            (Some("ja"), ["はい?", "カメラ"], "はい?カメラ"),
            (Some("ko"), ["안녕하세요.", "네."], "안녕하세요. 네."),
            (Some("en"), ["Yes.", "No."], "Yes. No."),
        ] {
            let mut result = Transcript::default();
            for (i, part) in parts.into_iter().enumerate() {
                let mut part = transcript(part, &[]);
                part.language = lang.map(str::to_owned);
                append(&mut result, part, i * RATE..(i + 1) * RATE, false).unwrap();
            }
            assert_eq!(result.text, text);
        }
    }

    #[test]
    fn only_internal_pauses_separate_phrases() {
        let mut audio = vec![0.25; 3 * RATE];
        audio[..RATE / 4].fill(0.);
        audio[2 * RATE..2 * RATE + RATE / 8].fill(0.);
        audio[3 * RATE - RATE / 4..].fill(0.);
        assert!(phrases(&audio).is_none());
        audio[RATE..RATE + RATE / 5].fill(0.);
        let cut = RATE + RATE / 10;
        assert_eq!(phrases(&audio).unwrap(), [0..cut, cut..audio.len()]);
        assert!(phrases(&[]).is_none());
    }

    #[test]
    fn use_the_original_language_scores_if_available() {
        let unexpected = || panic!("unnecessary second decode");
        assert!(confident(Some(0.90), unexpected));
        for p in [0.89, f32::NAN, 1.01] {
            assert!(!confident(Some(p), unexpected));
        }
        assert!(confident(None, || Some(0.95)));
        assert!(!confident(None, || Some(0.65)));
        assert!(!confident(None, || None));
    }

    #[test]
    fn a_phrase_needs_one_substantial_sentence() {
        for text in [
            "When do we leave?",
            "« Il arrive demain ! »",
            "今天晚上给我打电话。",
        ] {
            assert!(single_sentence(text));
        }
        for text in [
            "Hmm.",
            "Yes yes yes.",
            "Where is it? It's here.",
            "我们明天见。今天太晚了。",
        ] {
            assert!(!single_sentence(text));
        }
    }

    #[test]
    fn an_overlapping_ending_leaves_new_speech_intact() {
        let previous = "我找不到我的眼镜了。";
        let found = Transcript {
            text: "我的眼镜了。 Il nous faut encore deux chaises.".to_owned(),
            ..Default::default()
        };
        assert_eq!(
            after_overlap(previous, RATE, &found),
            "Il nous faut encore deux chaises."
        );
        assert_eq!(after_overlap(previous, 0, &found), found.text);
        assert_eq!(
            after_overlap("我找不到我的眼镜了怎么办？", RATE, &found),
            found.text
        );
        assert_eq!(
            after_overlap("I lost my glasses.", RATE, &found),
            found.text
        );
    }

    #[test]
    fn a_separate_repetition_survives() {
        let previous = "明日は海に行きます。";
        let mut found = Transcript {
            text: previous.repeat(2),
            words: vec![Word {
                t0_ms: 200,
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(after_overlap(previous, RATE / 5, &found), found.text);
        assert_eq!(after_overlap(previous, RATE, &found), previous);
        found.text = "行きますか？".to_owned();
        assert_eq!(after_overlap(previous, RATE, &found), found.text);
    }

    #[test]
    fn a_low_tone_and_one_click_cannot_justify_new_words() {
        let mut low = hum(RATE, &[]);
        low[RATE / 2] = 0.5;
        low.extend(noise(1, -60.0));
        assert!(!has_detail(&low));
        for gain in [0.1, 0.001] {
            let high: Vec<_> = (0..RATE / 10)
                .map(|i| gain * (i as f32 * 0.6).sin())
                .collect();
            assert!(!has_detail(&high[1..]));
            assert!(has_detail(&high));
        }
    }

    #[test]
    fn a_reread_needs_three_distinct_words_or_five_unspaced_characters() {
        for noise in [
            "",
            "…",
            "Yeah.",
            "Thank you.",
            "Hmm, hmm! HMM.",
            "Oui oui non.",
            "うん。",
            "「好、好、好、好！」",
        ] {
            assert!(!sentence(noise));
        }
        assert!(sentence("Ça va bien."));
        assert!(sentence("Non, non, pas maintenant !"));
        assert!(sentence("你吃饭了吗？"));
        assert!(sentence("「また明日ね！」"));
    }

    #[test]
    fn rereads_belong_at_the_edges_or_between_sentences() {
        let text = "  Vite, viens ici ! » ¿Vamos ya?  ";
        let heard = transcript(text, &["Vite", "viens", "ici", "Vamos", "ya"]);
        let at = places(text, &heard.words).unwrap();
        assert!(between(text, at[0]));
        assert!(!between(text, at[1]));
        assert!(!between(text, at[2]));
        assert!(between(text, at[3]));
        assert!(!between(text, at[4]));
        assert!(between("sans point", 0));
        assert!(between("sans point  ", "sans point".len()));
        assert!(between("sans point", "sans point".len()));
        assert!(between("「今日。」明日も。", "「今日。」".len()));
        assert!(!between("今日、明日。", "今日、".len()));
    }

    #[test]
    fn only_speech_counts_towards_the_reread_threshold() {
        let words = [0..RATE, 3 * RATE..4 * RATE];
        let mut speech = [RATE..RATE + UNHEARD / 2, 2 * RATE..2 * RATE + UNHEARD / 2];
        assert_eq!(unheard(&speech, &words, 4 * RATE), [(1, RATE..3 * RATE)]);
        speech[1].end -= 1;
        assert!(unheard(&speech, &words, 4 * RATE).is_empty());
    }

    #[test]
    fn speech_without_words_is_found_and_goes_back_in_place() {
        let s = |ms: usize| ms * RATE / 1000;
        let speech = [s(200)..s(2000), s(2100)..s(4000), s(4500)..s(6000)];
        let words = [s(200)..s(900), s(1000)..s(1900), s(4500)..s(5400)];
        // The second sentence, and the trailing 600 ms.
        assert_eq!(
            unheard(&speech, &words, s(6200)),
            [(2, s(1900)..s(4500)), (3, s(5400)..s(6200))]
        );
        // Ordinary slack around words is nothing.
        assert!(unheard(&speech[..1], &words[..2], s(2400)).is_empty());

        let text = "Hola Anna. ¿Vienes hoy?";
        let heard = transcript(text, &["Hola", "Anna", "Vienes", "hoy"]);
        let at = places(text, &heard.words).unwrap();
        assert_eq!(
            insert(text, at[2], "See you."),
            "Hola Anna. See you. ¿Vienes hoy?"
        );
        assert_eq!(insert(text, 0, "Hi!"), "Hi! Hola Anna. ¿Vienes hoy?");
        assert_eq!(insert("你好。", 9, "你吃饭了吗？"), "你好。你吃饭了吗？");
        assert_eq!(insert(text, text.len(), ""), text);
        assert!(places("Hola", &heard.words).is_none());
    }

    // Hum with a silent tenth of a second around each of `pauses`.
    fn hum(len: usize, pauses: &[usize]) -> Vec<f32> {
        let mut audio: Vec<f32> = (0..len).map(|i| (i as f32 * 0.1).sin() * 0.1).collect();
        for &at in pauses {
            audio[at - RATE / 20..at + RATE / 20].fill(0.0);
        }
        audio
    }

    #[test]
    fn a_looping_region_is_heard_in_order_in_parts() {
        let audio = hum(20 * RATE, &[5 * RATE, 9 * RATE, 15 * RATE]);
        let mut heard = vec![];
        in_parts(
            &audio,
            [0..18 * RATE, 19 * RATE..20 * RATE].into_iter(),
            |r, retry| {
                assert_eq!(retry, r.len() < 18 * RATE && r.start < 18 * RATE);
                if r.len() > 6 * RATE {
                    return Err(Failure::Truncated);
                }
                heard.push(r);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            heard,
            [
                0..5 * RATE,
                5 * RATE..9 * RATE,
                9 * RATE..heard[2].end,
                heard[2].end..18 * RATE,
                19 * RATE..20 * RATE
            ]
        );
    }

    #[test]
    fn endless_loops_fail_in_bounded_time() {
        for seconds in [2, 30, 600] {
            let audio = hum(seconds * RATE, &[]);
            let mut runs = 0;
            let result = in_parts(&audio, once(0..audio.len()), |_, _| {
                runs += 1;
                Err(Failure::Truncated)
            });
            assert_eq!(result, Err(Failure::Truncated));
            assert!(runs <= LOOPS + 1);
        }
        // Other failures are not retried.
        let mut runs = 0;
        let result = in_parts(&hum(10 * RATE, &[]), once(0..10 * RATE), |_, _| {
            runs += 1;
            Err(Failure::Engine)
        });
        assert_eq!((result, runs), (Err(Failure::Engine), 1));
    }

    #[test]
    fn cuts_cover_the_region_and_fit_one_pass() {
        let audio = hum(600 * RATE, &[]);
        for range in [
            0..3 * RATE,
            7..30 * RATE,
            0..36 * RATE + 1,
            5 * RATE..600 * RATE,
        ] {
            let parts = cut(&audio, range.clone());
            assert_eq!(parts[0].start, range.start);
            assert_eq!(parts.last().unwrap().end, range.end);
            assert!(parts.windows(2).all(|w| w[0].end == w[1].start));
            assert!(parts.iter().all(|p| (RATE..=30 * RATE).contains(&p.len())));
        }
    }

    #[test]
    #[ignore = "requires COHERE_GGUF and SILERO_GGUF"]
    fn silence_with_one_tick_has_no_words() {
        let mut engine = engine();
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

    // Speech from macOS, trimmed, at a peak in dBFS. Written to a file, never played.
    fn say(text: &str, peak: f32) -> Vec<f32> {
        say_as("Ava (Premium)", text, peak)
    }

    fn say_as(voice: &str, text: &str, peak: f32) -> Vec<f32> {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let file = std::env::temp_dir().join(format!("cohere-{}-{n}.wav", std::process::id()));
        let status = std::process::Command::new("say")
            .args(["-v", voice, "--file-format=WAVE"])
            .args(["--data-format=LEI16@16000", "-o"])
            .args([file.as_os_str(), text.as_ref()])
            .status();
        assert!(status.unwrap().success());
        let wav = std::fs::read(&file).unwrap();
        std::fs::remove_file(file).unwrap();
        let data = wav.windows(4).position(|w| w == b"data").unwrap() + 8;
        let audio: Vec<f32> = wav[data..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| f32::from(i16::from_le_bytes(pair)) / 32768.0)
            .collect();
        let start = audio.iter().position(|v| v.abs() > 0.01).unwrap();
        let end = audio.iter().rposition(|v| v.abs() > 0.01).unwrap();
        let audio = &audio[start.saturating_sub(800)..(end + 1600).min(audio.len())];
        let gain = 10f32.powf(peak / 20.0) / audio.iter().fold(0.0f32, |p, x| p.max(x.abs()));
        audio.iter().map(|v| v * gain).collect()
    }

    // White noise with its peak in dBFS.
    fn noise(seconds: usize, peak: f32) -> Vec<f32> {
        let mut seed = 1u32;
        let gain = 10f32.powf(peak / 20.0);
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 23) as f32 - 1.0
        };
        (0..seconds * RATE).map(|_| next() * gain).collect()
    }

    fn engine() -> Recognizer {
        let model = std::env::var_os("COHERE_GGUF").unwrap();
        let vad = std::env::var_os("SILERO_GGUF").unwrap();
        Recognizer::open(Path::new(&model), Path::new(&vad)).unwrap()
    }

    #[test]
    #[ignore = "requires COHERE_GGUF, SILERO_GGUF and macOS speech"]
    fn phrase_batch_preserves_context_and_switches() {
        let mut engine = engine();
        let first = say("My nephew lent me his bicycle.", -9.0);
        for (second, mixed) in [
            (say("The brakes work very well.", -9.0), false),
            (
                say_as("Petra (Premium)", "Wir brauchen noch zwei Stühle.", -9.0),
                true,
            ),
        ] {
            let audio = [first.clone(), vec![0.0; RATE / 2], second].concat();
            let parts = phrases(&audio).unwrap();
            assert_eq!(parts.len(), 2);
            let speech = engine.detector.clear_speech(&audio).unwrap();
            let options = RunOptions {
                language: Some("en".into()),
                transcript_style: TranscriptStyle::Verbatim,
                ..Default::default()
            };
            let mut read = |batch| {
                switched(
                    &mut engine.session,
                    &audio,
                    &options,
                    parts.clone(),
                    &speech,
                    batch,
                )
                .map(|part| (part.language, part.text))
            };
            let independent = read(false);
            assert_eq!(independent.is_some(), mixed);
            assert!(read(true) == independent);
            engine.batch_phrases = false;
            let contextual = engine.recognize(&audio, "en", false).unwrap();
            engine.batch_phrases = true;
            assert!(engine.recognize(&audio, "en", false).unwrap().text == contextual.text);
        }
    }

    #[test]
    #[ignore = "requires COHERE_GGUF, SILERO_GGUF and macOS speech"]
    fn quiet_speech_after_a_long_pause_is_kept() {
        let mut engine = engine();
        let loud = say("The train leaves from platform nine.", -3.0);
        let pause = || noise(4, -70.0);
        for peak in [-40.0, -45.0] {
            let quiet = say("Please send the blue folder to my brother tomorrow.", peak);
            let sentence = "Please send the blue folder to my brother tomorrow.";
            let after = [loud.clone(), pause(), quiet.clone(), pause()].concat();
            let text = engine.recognize(&after, "en", false).unwrap().text;
            assert!(
                text.starts_with("The train") && text.ends_with(sentence),
                "{text}"
            );
            let timed = engine.timed(&after, "en").unwrap();
            let please = timed["segments"]
                .as_array()
                .unwrap()
                .iter()
                .find(|w| w["text"] == "Please")
                .unwrap();
            let start = (loud.len() * 1000 / RATE + 4000) as i64;
            assert!((please["t0"].as_i64().unwrap() - start).abs() < 400);
            let before = [pause(), quiet, pause(), loud.clone()].concat();
            let text = engine.recognize(&before, "en", false).unwrap().text;
            assert!(
                text.starts_with(sentence) && text.contains("The train"),
                "{text}"
            );
        }
        // Nothing is heard in the noise of a gap, or in a tap.
        for peak in [-70.0, -50.0, -30.0] {
            let mut audio = [noise(5, peak), loud.clone(), noise(5, peak)].concat();
            audio[RATE..RATE + 16].fill(0.4);
            let text = engine.recognize(&audio, "en", false).unwrap().text;
            assert!(text.starts_with("The train") && text.len() < 40, "{text}");
            assert!(
                engine
                    .recognize(&noise(10, peak), "en", false)
                    .unwrap()
                    .text
                    .is_empty()
            );
        }
    }

    #[test]
    #[ignore = "requires COHERE_GGUF, SILERO_GGUF and macOS speech"]
    fn a_french_hint_does_not_rewrite_italian_and_german() {
        let mut engine = engine();
        let pause = || noise(1, -70.0)[..RATE / 3].to_vec();
        let audio = [
            say("We need two more chairs.", -9.0),
            pause(),
            say_as("Federica (Premium)", "Non ricordo il suo nome.", -9.0),
            pause(),
            say_as("Petra (Premium)", "Wir brauchen noch zwei Stühle.", -9.0),
        ]
        .concat();
        let text = engine
            .recognize(&audio, "fr", false)
            .unwrap()
            .text
            .to_lowercase();
        assert!(text.starts_with("we need"));
        assert!(text.contains("non ricordo il suo nome"));
        assert!(text.contains("wir brauchen noch zwei stühle"));
    }

    #[test]
    #[ignore = "requires COHERE_GGUF, SILERO_GGUF and macOS speech"]
    fn mixed_dictation_does_not_repeat_the_japanese_ending() {
        let mut engine = engine();
        let audio = [
            say("We ran out of coffee again.", -9.0),
            noise(1, -70.0)[..RATE / 4].to_vec(),
            say_as("Kyoko (Enhanced)", "姉が来月引っ越します。", -9.0),
        ]
        .concat();
        let text = engine.recognize(&audio, "en", false).unwrap().text;
        assert!(text.starts_with("We ran out of coffee again"));
        assert!(text.contains("姉が来月"));
        assert_eq!(text.matches("引っ越します").count(), 1);
    }

    #[test]
    #[ignore = "requires COHERE_GGUF, SILERO_GGUF and macOS speech"]
    fn both_languages_in_one_breath_are_kept() {
        let mut engine = engine();
        let (en, fr) = (
            "Please send the blue folder to my brother tomorrow.",
            "Je voudrais réserver une table pour quatre personnes ce soir.",
        );
        let parts = [
            say(en, -6.0),
            noise(1, -70.0)[..RATE / 4].to_vec(),
            say_as("Audrey (Premium)", fr, -6.0),
        ];
        let text = engine.recognize(&parts.concat(), "fr", false).unwrap().text;
        assert_eq!(text, format!("{en} {fr}"));
        // One language stays as it was heard in one pass.
        let alone = engine.recognize(&parts[2], "fr", false).unwrap().text;
        assert_eq!(alone, fr);
    }

    #[test]
    #[ignore = "requires COHERE_GGUF, SILERO_GGUF and macOS speech"]
    fn a_looping_clip_is_heard_to_its_end() {
        let mut engine = engine();
        let mut no = say("No.", -6.0);
        no.truncate(RATE * 35 / 100);
        no.resize(RATE * 43 / 100, 0.0);
        let audio = [
            no.repeat(50),
            say("The train leaves from platform nine.", -6.0),
        ]
        .concat();
        let options = RunOptions {
            language: Some("en".to_owned()),
            transcript_style: TranscriptStyle::Verbatim,
            ..Default::default()
        };
        // Still the clip that needs it.
        assert!(matches!(
            engine.session.run(&audio, &options),
            Err(Error::OutputTruncated { .. })
        ));
        let timed = engine.timed(&audio, "en").unwrap();
        let words = timed["segments"].as_array().unwrap();
        let count = |text: &str| text.to_lowercase().matches("no").count();
        for text in [
            timed["text"].as_str().unwrap(),
            &engine.recognize(&audio, "en", false).unwrap().text,
        ] {
            assert!(
                (47..=53).contains(&count(text)) && text.contains("train leaves"),
                "{text}"
            );
        }
        let time = |w: &Value, key: &str| w[key].as_i64().unwrap();
        assert!(
            words
                .windows(2)
                .all(|w| time(&w[0], "t0") <= time(&w[1], "t0"))
        );
        let train = words.iter().find(|w| w["text"] == "train").unwrap();
        assert!((time(train, "t0") - 21_500).abs() < 600, "{train}");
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
