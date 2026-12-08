//! Real observations only: timestamps from FFmpeg and packet counters from WASAPI.
use crate::config::Settings;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
pub type SharedMonitor = Arc<Mutex<AudioMonitor>>;
#[derive(Clone)]
pub struct Track {
    pub index: usize,
    pub name: String,
    pub last_frame: Option<Instant>,
    pub silent: Option<bool>,
    resume_pending: bool,
}
#[derive(Default, Clone)]
pub struct PcStatus {
    pub last_packet: Option<Instant>,
    pub peak: Option<f32>,
    pub late: u64,
    pub overlaps: u64,
    pub gaps: u64,
    pub discontinuities: u64,
    pub queued: usize,
    pub error: Option<String>,
}
pub struct AudioMonitor {
    pub error: Option<String>,
    pub tracks: Vec<Track>,
    pub pc: PcStatus,
    started: Instant,
}
impl AudioMonitor {
    pub fn new(settings: &Settings) -> SharedMonitor {
        let mut tracks = vec![];
        let mut index = 1;
        if settings.pc_audio_enabled {
            tracks.push(Track {
                index,
                name: "Audio del PC".into(),
                last_frame: None,
                silent: None,
                resume_pending: false,
            });
            index += 1;
        }
        if settings.audio_enabled {
            for name in &settings.audio_devices {
                tracks.push(Track {
                    index,
                    name: name.clone(),
                    last_frame: None,
                    silent: None,
                    resume_pending: false,
                });
                index += 1;
            }
        }
        Arc::new(Mutex::new(Self {
            error: None,
            tracks,
            pc: PcStatus::default(),
            started: Instant::now(),
        }))
    }
    pub fn observe(&mut self, line: &str, now: Instant) -> bool {
        if line.contains("real-time buffer")
            && line.contains("too full")
            && (line.contains("frame dropped") || line.contains("packet dropped"))
        {
            self.error = Some(
                "FFmpeg descartó datos por saturación del búfer de captura; captura detenida"
                    .into(),
            );
            return true;
        }
        let Some((kind, rest)) = line.split_once("@audio_") else {
            return false;
        };
        let digits = rest
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>();
        let Ok(index) = digits.parse::<usize>() else {
            return false;
        };
        let Some(track) = self.tracks.iter_mut().find(|t| t.index == index) else {
            return false;
        };
        if kind.contains("ashowinfo") && line.contains("nb_samples:") {
            track.last_frame = Some(now);
            if track.resume_pending {
                track.silent = Some(false);
                track.resume_pending = false;
            }
            return true;
        }
        if kind.contains("silencedetect") {
            if line.contains("silence_start:") {
                track.silent = Some(true);
                track.resume_pending = false;
            } else if line.contains("silence_end:") {
                // FFmpeg also emits silence_end on EOF: only a following audio frame proves resumed input.
                track.resume_pending = true;
            }
            return true;
        }
        false
    }
    pub fn stalled(&self, now: Instant) -> Option<String> {
        if let Some(error) = &self.error {
            return Some(error.clone());
        }
        if let Some(error) = &self.pc.error {
            return Some(error.clone());
        }
        self.tracks.iter().find_map(|track| {
            let age = now.saturating_duration_since(track.last_frame.unwrap_or(self.started));
            let limit = if track.last_frame.is_some() {
                Duration::from_secs(3)
            } else {
                Duration::from_secs(10)
            };
            (age > limit).then(|| {
                format!(
                    "Sin muestras de {} recibidas por FFmpeg durante {} s; se detiene la captura",
                    track.name,
                    age.as_secs()
                )
            })
        })
    }
    pub fn labels(&self, now: Instant) -> Vec<String> {
        self.tracks
            .iter()
            .map(|track| {
                let state = match track.last_frame {
                    None => "Esperando muestras",
                    Some(time) if now.saturating_duration_since(time) > Duration::from_secs(1) => {
                        "Sin muestras recientes"
                    }
                    Some(_) if track.silent == Some(true) => "Silencio medido (< −60 dBFS)",
                    Some(_) => "Recibiendo muestras",
                };
                format!("{} · {state}", track.name)
            })
            .collect()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn named_filters_never_update_another_track() {
        let mut s = Settings::default();
        s.audio_enabled = true;
        s.audio_devices = vec!["A".into(), "B".into()];
        let m = AudioMonitor::new(&s);
        let mut m = m.lock().unwrap();
        let now = Instant::now();
        assert!(m.observe("[ashowinfo@audio_2 @ 0x123] n:1 nb_samples:480", now));
        assert!(m.tracks[0].last_frame.is_none());
        assert_eq!(m.tracks[1].last_frame, Some(now));
        m.observe("[silencedetect@audio_2 @ 0x123] silence_start: 0", now);
        assert_eq!(m.tracks[1].silent, Some(true));
        assert_eq!(m.tracks[0].silent, None);
    }
    #[test]
    fn missing_samples_and_silence_are_different() {
        let mut s = Settings::default();
        s.pc_audio_enabled = true;
        let m = AudioMonitor::new(&s);
        let mut m = m.lock().unwrap();
        let now = m.started;
        assert!(m.stalled(now + Duration::from_secs(11)).is_some());
        m.observe("[ashowinfo@audio_1 @ x] nb_samples:480", now);
        m.observe("[silencedetect@audio_1 @ x] silence_start: 0", now);
        assert!(m.labels(now)[0].contains("Silencio medido"));
        assert!(m.stalled(now + Duration::from_secs(4)).is_some());
    }
}
#[cfg(test)]
mod regression_tests {
    use super::*;
    #[test]
    fn eof_does_not_invent_resumed_sound() {
        let mut settings = Settings::default();
        settings.audio_enabled = true;
        settings.audio_devices = vec!["A".into()];
        let m = AudioMonitor::new(&settings);
        let mut m = m.lock().unwrap();
        let now = Instant::now();
        m.observe("[ashowinfo@audio_1 @ x] nb_samples:480", now);
        m.observe("[silencedetect@audio_1 @ x] silence_start:0", now);
        m.observe("[silencedetect@audio_1 @ x] silence_end:1", now);
        assert_eq!(m.tracks[0].silent, Some(true));
        m.observe("[ashowinfo@audio_1 @ x] nb_samples:480", now);
        assert_eq!(m.tracks[0].silent, Some(false));
    }
}
