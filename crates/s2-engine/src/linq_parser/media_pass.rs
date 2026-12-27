//! Parse only pass operands. The normal track parser retains device and output options.
use super::*;
use crate::graph::{PipelinePass, Sidechain};

pub(super) fn error(message: &str) -> S2Error {
    S2Error::Parse {
        message: message.into(),
        hint: "Try `duck by recording.samples where rms_db gt -28 sustained 80ms floor -14db`, `gate by session.locked=false` or `preroll 5s when motion gt 0.15`.".into(),
    }
}

struct Tokens<'a> {
    words: &'a [String],
    index: usize,
}
impl<'a> Tokens<'a> {
    fn pop(&mut self) -> Result<&'a str, S2Error> {
        let word = self
            .words
            .get(self.index)
            .ok_or_else(|| error("missing pass operand"))?;
        self.index += 1;
        Ok(word)
    }
    fn eat(&mut self, word: &str) -> bool {
        if self
            .words
            .get(self.index)
            .is_some_and(|t| t.eq_ignore_ascii_case(word))
        {
            self.index += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, word: &str) -> Result<(), S2Error> {
        self.eat(word)
            .then_some(())
            .ok_or_else(|| error(&format!("expected `{word}` in media pass")))
    }
    fn duration(&mut self) -> Result<Duration, S2Error> {
        let value = parse_duration(self.pop()?)?;
        if value > Duration::from_secs(3600) {
            return Err(error("pass durations cannot exceed one hour"));
        }
        Ok(value)
    }
    fn number(&mut self, db: bool) -> Result<f32, S2Error> {
        let text = self.pop()?.to_ascii_lowercase();
        let value = if db {
            text.strip_suffix("db").unwrap_or(&text)
        } else {
            &text
        };
        value
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| error("expected a finite pass threshold or gain"))
    }
    fn duck(&mut self) -> Result<PipelinePass, S2Error> {
        self.expect("by")?;
        let input = self.pop()?;
        let by = if input.eq_ignore_ascii_case("recording.active=true")
            || input.eq_ignore_ascii_case("system.audio.recording.active=true")
        {
            Sidechain::RecordingActive
        } else {
            let (device_key, direction) = parse_audio_pipeline_source_token(input)
                .ok_or_else(|| error("expected audio samples or recording.active=true"))?;
            let threshold_db = if self.eat("where") {
                self.expect("rms_db")?;
                self.expect("gt")?;
                self.number(true)?
            } else {
                -28.0
            };
            let sustained = if self.eat("sustained") {
                self.duration()?
            } else {
                Duration::from_millis(80)
            };
            Sidechain::Samples {
                device_key,
                direction,
                threshold_db,
                sustained,
            }
        };
        let mut floor_db = None;
        let mut attack = None;
        let mut release = None;
        loop {
            if floor_db.is_none() && self.eat("floor") {
                floor_db = Some(self.number(true)?);
            } else if attack.is_none() && self.eat("attack") {
                attack = Some(self.duration()?);
            } else if release.is_none() && self.eat("release") {
                release = Some(self.duration()?);
            } else {
                break;
            }
        }
        Ok(PipelinePass::Duck {
            by,
            floor_db: floor_db.unwrap_or(-12.0),
            attack: attack.unwrap_or(Duration::from_millis(10)),
            release: release.unwrap_or(Duration::from_millis(250)),
        })
    }
}

pub(super) fn parse(words: &[String], index: &mut usize) -> Result<PipelinePass, S2Error> {
    let mut t = Tokens {
        words,
        index: *index,
    };
    let pass = match t.pop()?.to_ascii_lowercase().as_str() {
        "duck" => t.duck()?,
        "gate" => {
            t.expect("by")?;
            let state = t.pop()?.to_ascii_lowercase();
            let locked = match state.strip_prefix("system.").unwrap_or(&state) {
                "session.locked=false" => false,
                "session.locked=true" => true,
                _ => {
                    return Err(error(
                        "expected session.locked=true or session.locked=false",
                    ));
                }
            };
            PipelinePass::SessionGate { locked }
        }
        "preroll" => {
            let pre = t.duration()?;
            let early = if t.eat("postroll") {
                Some(t.duration()?)
            } else {
                None
            };
            t.expect("when")?;
            t.expect("motion")?;
            t.expect("gt")?;
            let threshold = t.number(false)?;
            let post = if early.is_none() && t.eat("postroll") {
                t.duration()?
            } else {
                early.unwrap_or(Duration::from_secs(2))
            };
            PipelinePass::Motion {
                threshold,
                pre,
                post,
            }
        }
        _ => return Err(error("unknown media pass")),
    };
    *index = t.index;
    Ok(pass)
}

pub(super) fn tracks(sources: &mut [PipelineSource], mode: Option<&str>) -> Result<(), S2Error> {
    if mode == Some("mix") {
        if sources.iter().filter(|s| s.signal_set().audio).count() < 2 {
            return Err(error("mix requires at least two audio tracks"));
        }
        return Ok(());
    }
    // Playback replaces a clip soundtrack. Recording still defaults to voiceover.
    if let [
        PipelineSource::FileMedia {
            audio_enabled,
            video_enabled: true,
            signals,
            ..
        },
        other,
    ] = sources
        && signals.visual
        && signals.audio
        && other.signal_set() == SignalSet::AUDIO
        && (mode == Some("override")
            || matches!(
                other,
                PipelineSource::Audio {
                    direction: AudioDirection::Playback,
                    ..
                }
            ))
    {
        *audio_enabled = false;
    } else if mode.is_some() {
        return Err(error(
            "override requires a video bundle followed by an audio track",
        ));
    }
    Ok(())
}
