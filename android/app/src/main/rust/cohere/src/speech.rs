//! Quiet input gets a gain boost for detection only. Recognition uses original samples.
use std::{borrow::Cow, ops::Range, path::Path};
use transcribe_cpp::{Backend, Model, ModelOptions, VadOptions, VadSession, VadSessionOptions};

pub const RATE: usize = 16_000;
const LONG_PAUSE: usize = 3 * RATE;
const MARGIN: usize = RATE * 3 / 4;

pub struct Detector(VadSession);

impl Detector {
    pub fn open(path: &Path) -> Option<Self> {
        let model = Model::load_with(
            path,
            &ModelOptions {
                backend: Backend::Cpu,
                ..Default::default()
            },
        )
        .ok()?;
        if model.arch() != "silero_vad" || model.vad_info().ok()?.sample_rate != RATE as i32 {
            return None;
        }
        Some(Self(
            model
                .vad_session_with(&VadSessionOptions { n_threads: 1 })
                .ok()?,
        ))
    }

    pub fn regions(&mut self, audio: &[f32]) -> Option<Vec<Range<usize>>> {
        if audio.is_empty() || !audio.iter().all(|v| v.is_finite()) {
            return None;
        }
        let peak = audio.iter().fold(0.0f32, |p, x| p.max(x.abs()));
        let mut spans = self.spans(audio, peak)?;
        // Loud speech sets the gain for the whole clip and hides quiet speech
        // after a pause. Listen to each gap again at its own level before
        // leaving it out.
        let mut gaps = gaps(&regions(&spans, audio.len()), audio.len());
        while let Some(gap) = gaps.pop() {
            let part = &audio[gap.clone()];
            let found = self.spans(part, level(part))?;
            if found.is_empty() {
                continue;
            }
            let shift = |r: Range<usize>| gap.start + r.start..gap.start + r.end;
            let rest = self::gaps(&regions(&found, part.len()), part.len());
            gaps.extend(rest.into_iter().map(shift));
            spans.extend(found.into_iter().map(shift));
        }
        spans.sort_by_key(|s| s.start);
        Some(regions(&spans, audio.len()))
    }

    /// Count only confident frames towards a missing sentence. Bridging short
    /// pauses here can turn a few peaks in a mumble into a long speech span.
    pub fn clear_speech(&mut self, audio: &[f32]) -> Option<Vec<Range<usize>>> {
        const CLEAR: f64 = 0.99;
        self.detect(
            audio,
            level(audio),
            &VadOptions {
                threshold: CLEAR,
                neg_threshold: CLEAR,
                min_speech_ms: 0,
                min_silence_ms: 0,
                speech_pad_ms: 0,
                ..Default::default()
            },
        )
    }

    fn spans(&mut self, audio: &[f32], peak: f32) -> Option<Vec<Range<usize>>> {
        // Keep short acknowledgments as well as soft speech on the first pass.
        self.detect(
            audio,
            peak,
            &VadOptions {
                threshold: 0.30,
                min_speech_ms: 64,
                min_silence_ms: 200,
                speech_pad_ms: 0,
                ..Default::default()
            },
        )
    }

    fn detect(
        &mut self,
        audio: &[f32],
        peak: f32,
        options: &VadOptions,
    ) -> Option<Vec<Range<usize>>> {
        // Fast path for zeroes and isolated quantization ticks. No broad
        // volume cutoff: a soft spoken answer can still be legitimate.
        if peak <= 1.0 / 32768.0 {
            return Some(Vec::new());
        }
        let gain = (0.08 / peak).min(32.0);
        let input: Cow<'_, [f32]> = if gain > 1.0 {
            // Only a tap left out of the level can pass full scale here.
            Cow::Owned(audio.iter().map(|v| (v * gain).clamp(-1.0, 1.0)).collect())
        } else {
            Cow::Borrowed(audio)
        };
        let result = self.0.run(&input, options).ok()?;
        let mut spans = Vec::new();
        for s in result.segments {
            let start = usize::try_from(s.start_sample).ok()?;
            let end = usize::try_from(s.end_sample).ok()?.min(audio.len());
            if start >= end {
                return None;
            }
            spans.push(start..end);
        }
        Some(spans)
    }
}

// The third loudest tenth of a second, so a tap on the phone does not set the
// level of the quiet words beside it.
fn level(audio: &[f32]) -> f32 {
    let mut top = [0.0f32; 3];
    for block in audio.chunks(RATE / 10) {
        let peak = block.iter().fold(0.0f32, |p, x| p.max(x.abs()));
        if peak > top[2] {
            top[2] = peak;
            top.sort_by(|a, b| b.total_cmp(a));
        }
    }
    top[2]
}

// What the regions leave out, before, between and after them.
fn gaps(regions: &[Range<usize>], len: usize) -> Vec<Range<usize>> {
    let starts = std::iter::once(0).chain(regions.iter().map(|r| r.end));
    let ends = regions.iter().map(|r| r.start).chain([len]);
    starts
        .zip(ends)
        .map(|(a, b)| a..b)
        .filter(|g| !g.is_empty())
        .collect()
}

// Keep natural pauses and context. Never concatenate disjoint PCM: every
// retained region carries its exact position on the source timeline.
fn regions(spans: &[Range<usize>], len: usize) -> Vec<Range<usize>> {
    let mut output: Vec<Range<usize>> = Vec::new();
    for span in spans {
        if let Some(last) = output.last_mut()
            && span.start.saturating_sub(last.end) < LONG_PAUSE
        {
            last.end = last.end.max(span.end);
            continue;
        }
        output.push(span.clone());
    }
    for r in &mut output {
        r.start = if r.start < LONG_PAUSE {
            0
        } else {
            r.start - MARGIN
        };
        r.end = if len - r.end < LONG_PAUSE {
            len
        } else {
            r.end + MARGIN
        };
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_context_including_short_pauses() {
        assert!(regions(&[], 100).is_empty());
        assert_eq!(regions(&[2000..6000, 19000..22000], 32000), vec![0..32000]);
        assert_eq!(
            regions(&[64000..80000, 160000..176000], 240000),
            vec![52000..92000, 148000..188000]
        );
    }

    #[test]
    fn keep_margins_at_long_pause_boundary() {
        let len = 9 * RATE;
        assert_eq!(
            regions(&[0..RATE, RATE + LONG_PAUSE..len], len),
            vec![0..RATE + MARGIN, RATE + LONG_PAUSE - MARGIN..len]
        );
        assert_eq!(
            regions(&[0..RATE, RATE + LONG_PAUSE - 1..len], len),
            vec![0..len]
        );
    }
}
