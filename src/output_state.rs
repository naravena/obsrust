//! Output state follows observations, never a successful process launch alone.
use crate::{config, ffmpeg_process::ProcessOutcome};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Preview,
    Recording,
    Streaming,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session {
    id: u64,
    pub kind: Kind,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Starting,
    Active,
    Stopping,
    Finished,
    Failed,
}
#[derive(Clone, Copy)]
struct Entry {
    session: Session,
    phase: Phase,
    confirmed: bool,
}
#[derive(Default)]
pub struct OutputState {
    sequence: u64,
    preview: Option<Entry>,
    capture: Option<Entry>,
    pub error: Option<String>,
}
impl OutputState {
    pub fn begin(&mut self, kind: Kind) -> Session {
        self.sequence += 1;
        let session = Session {
            id: self.sequence,
            kind,
        };
        let entry = Some(Entry {
            session,
            phase: Phase::Starting,
            confirmed: false,
        });
        if kind == Kind::Preview {
            self.preview = entry;
        } else {
            self.capture = entry;
        }
        session
    }
    fn entry(&mut self, session: Session) -> Option<&mut Entry> {
        let entry = if session.kind == Kind::Preview {
            self.preview.as_mut()
        } else {
            self.capture.as_mut()
        };
        entry.filter(|entry| entry.session == session)
    }
    pub fn active(&mut self, session: Session) {
        if let Some(entry) = self.entry(session)
            && matches!(entry.phase, Phase::Starting | Phase::Active)
        {
            entry.phase = Phase::Active;
            entry.confirmed = true;
        }
    }
    pub fn stop(&mut self, session: Session) {
        if let Some(entry) = self.entry(session) {
            entry.phase = Phase::Stopping;
        }
    }
    pub fn clear_preview(&mut self) {
        self.preview = None;
    }
    pub fn fail(&mut self, session: Session, message: String) {
        if let Some(entry) = self.entry(session) {
            entry.phase = Phase::Failed;
            self.error = Some(message);
        }
    }
    pub fn finish(
        &mut self,
        session: Session,
        outcome: &ProcessOutcome,
        log: &str,
        secret: &str,
    ) -> String {
        let Some(entry) = self.entry(session) else {
            return String::new();
        };
        let confirmed = entry.confirmed;
        let success = outcome.status.is_some_and(|s| s.success())
            && !outcome.forced
            && outcome.error.is_none();
        if success && outcome.cancelled {
            entry.phase = Phase::Finished;
            return if confirmed {
                format!("{} finalizada · código de salida 0", noun(session.kind))
            } else {
                "Cancelado antes de confirmar el inicio · código de salida 0".into()
            };
        }
        let message = failure(session.kind, outcome, log, secret);
        self.fail(session, message.clone());
        message
    }
    pub fn dismiss(&mut self) {
        self.error = None;
    }
    pub fn label(&self) -> &'static str {
        if self.error.is_some() {
            return "Error de salida · ver aviso";
        }
        if let Some(entry) = self.capture {
            match (entry.session.kind, entry.phase) {
                (_, Phase::Starting) => return "Preparando salida…",
                (_, Phase::Stopping) => return "Finalizando captura…",
                (Kind::Recording, Phase::Active) => return "● Grabando",
                (Kind::Streaming, Phase::Active) => {
                    return "● Emisión activa (FFmpeg)";
                }
                _ => {}
            }
        }
        match self.preview.map(|entry| entry.phase) {
            Some(Phase::Starting) => "Iniciando previsualización…",
            Some(Phase::Active) => "● Previsualización activa",
            _ => "Sin previsualización activa",
        }
    }
    pub fn phase(&self, session: Session) -> Option<Phase> {
        let entry = if session.kind == Kind::Preview {
            self.preview
        } else {
            self.capture
        };
        entry
            .filter(|entry| entry.session == session)
            .map(|entry| entry.phase)
    }
}
fn noun(kind: Kind) -> &'static str {
    match kind {
        Kind::Preview => "Previsualización",
        Kind::Recording => "Grabación",
        Kind::Streaming => "Emisión",
    }
}
pub fn failure(kind: Kind, outcome: &ProcessOutcome, log: &str, secret: &str) -> String {
    let combined = format!("{}\n{log}", outcome.error.as_deref().unwrap_or(""));
    let lower = combined.to_lowercase();
    let category = if [
        "no space left",
        "disk full",
        "not enough space",
        "permission denied",
        "access is denied",
        "error writing",
        "error closing",
        "could not write header",
    ]
    .iter()
    .any(|term| lower.contains(term))
    {
        "Fallo de escritura: comprueba disco, permisos y archivo"
    } else if [
        "unknown encoder",
        "error opening encoder",
        "encoder not found",
        "cannot load nvcuda",
        "error initializing output stream",
    ]
    .iter()
    .any(|term| lower.contains(term))
    {
        "Fallo del encoder: revisa formato, tamaño y codificador"
    } else if [
        "connection refused",
        "connection reset",
        "broken pipe",
        "network is unreachable",
        "server error",
        "failed to connect",
        "cannot open connection",
        "i/o error",
        "timed out",
    ]
    .iter()
    .any(|term| lower.contains(term))
    {
        "Fallo de conexión o E/S: comprueba destino y red"
    } else if kind == Kind::Preview {
        "FFmpeg interrumpió la previsualización"
    } else {
        "FFmpeg interrumpió la salida"
    };
    let detail = outcome
        .error
        .clone()
        .or_else(|| {
            combined
                .lines()
                .rev()
                .find(|line| {
                    let s = line.to_lowercase();
                    [
                        "error",
                        "failed",
                        "invalid",
                        "denied",
                        "no space",
                        "refused",
                        "broken pipe",
                    ]
                    .iter()
                    .any(|t| s.contains(t))
                        && !s.contains("conversion failed")
                })
                .map(str::to_owned)
        })
        .unwrap_or_else(|| {
            "Terminó sin una parada solicitada o sin confirmar una salida válida".into()
        });
    let code = outcome
        .status
        .map(|status| {
            status
                .code()
                .map(|code| format!("{code} (0x{:08x})", code as u32))
                .unwrap_or_else(|| status.to_string())
        })
        .unwrap_or_else(|| "no disponible; el proceso puede no haberse iniciado".into());
    let tail = if outcome.forced {
        " Se forzó el cierre; el archivo puede haber quedado incompleto."
    } else if kind == Kind::Recording {
        " Comprueba el archivo antes de utilizarlo."
    } else {
        ""
    };
    config::redact(
        &format!(
            "{} · {category}. {detail}. Código de salida: {code}.{tail}",
            noun(kind)
        ),
        secret,
    )
}
pub type SharedEvidence = Arc<Mutex<Evidence>>;
pub struct Evidence {
    pub kind: Kind,
    pub active: bool,
    pub frames: u64,
    started: Instant,
    last_advance: Option<Instant>,
    pending_frame: Option<u64>,
    pub error: Option<String>,
}
impl Evidence {
    pub fn new(kind: Kind) -> SharedEvidence {
        Arc::new(Mutex::new(Self {
            kind,
            active: false,
            frames: 0,
            started: Instant::now(),
            last_advance: None,
            pending_frame: None,
            error: None,
        }))
    }
    pub fn started(&mut self) {
        self.started = Instant::now();
    }
    pub fn preview_frame(&mut self) {
        if self.kind == Kind::Preview {
            self.active = true;
            self.frames += 1;
            self.last_advance = Some(Instant::now());
        }
    }
    pub fn observe(&mut self, line: &str, now: Instant) -> bool {
        let Some((key, value)) = line.trim().split_once('=') else {
            return false;
        };
        match key {
            "frame" => {
                let Ok(frame) = value.trim().parse::<u64>() else {
                    return false;
                };
                self.pending_frame = Some(frame);
                true
            }
            "progress" if matches!(value, "continue" | "end") => {
                if let Some(frame) = self.pending_frame.take()
                    && frame > self.frames
                {
                    self.frames = frame;
                    self.active = frame > 0;
                    self.last_advance = Some(now);
                }
                true
            }
            "fps" | "total_size" | "out_time_us" | "out_time_ms" | "out_time" | "bitrate"
            | "dup_frames" | "drop_frames" | "speed" => true,
            _ if key.starts_with("stream_") && key.ends_with("_q") => true,
            _ => false,
        }
    }
    pub fn fault(&self, now: Instant) -> Option<String> {
        if let Some(error) = &self.error {
            return Some(error.clone());
        }
        if !self.active && now.saturating_duration_since(self.started) > Duration::from_secs(15) {
            return Some(format!(
                "No se confirmó el inicio de {} en 15 segundos",
                noun(self.kind)
            ));
        }
        if self.active
            && self
                .last_advance
                .is_some_and(|time| now.saturating_duration_since(time) > Duration::from_secs(5))
        {
            return Some(format!(
                "FFmpeg no confirma avance de {} desde hace más de 5 segundos",
                noun(self.kind)
            ));
        }
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stalled_packets_time_out_and_new_packets_reset_the_deadline() {
        let evidence = Evidence::new(Kind::Streaming);
        let mut e = evidence.lock().unwrap();
        let now = Instant::now();
        e.observe("frame=1", now);
        e.observe("progress=continue", now);
        assert!(e.fault(now + Duration::from_secs(5)).is_none());
        assert!(e.fault(now + Duration::from_secs(6)).is_some());
        e.observe("frame=2", now + Duration::from_secs(6));
        e.observe("progress=continue", now + Duration::from_secs(6));
        assert!(e.fault(now + Duration::from_secs(7)).is_none());
    }
    fn outcome(code: u32, cancelled: bool) -> ProcessOutcome {
        #[cfg(unix)]
        use std::os::unix::process::ExitStatusExt;
        #[cfg(windows)]
        use std::os::windows::process::ExitStatusExt;
        ProcessOutcome {
            status: Some(std::process::ExitStatus::from_raw(code as _)),
            cancelled,
            forced: false,
            error: None,
        }
    }
    #[test]
    fn launching_a_process_does_not_confirm_output() {
        let mut state = OutputState::default();
        for kind in [Kind::Preview, Kind::Recording, Kind::Streaming] {
            let session = state.begin(kind);
            assert_eq!(state.phase(session), Some(Phase::Starting));
            assert!(!state.label().contains("●"));
        }
    }
    #[test]
    fn preview_data_cannot_confirm_encoded_or_rtmp_output() {
        for kind in [Kind::Recording, Kind::Streaming] {
            let evidence = Evidence::new(kind);
            let mut e = evidence.lock().unwrap();
            e.preview_frame();
            assert!(!e.active);
            e.observe("frame=0", Instant::now());
            e.observe("progress=continue", Instant::now());
            assert!(!e.active);
            e.observe("frame=12", Instant::now());
            assert!(!e.active);
            e.observe("progress=continue", Instant::now());
            assert!(e.active);
        }
    }
    #[test]
    fn only_complete_progress_blocks_and_increasing_packet_counts_advance_the_clock() {
        let monitor = Evidence::new(Kind::Recording);
        let mut e = monitor.lock().unwrap();
        let now = Instant::now();
        assert!(!e.observe("frame= 3 fps=30", now));
        e.observe("frame=N/A", now);
        e.observe("progress=continue", now);
        assert!(!e.active);
        e.observe("frame=1", now);
        e.observe("progress=continue", now);
        assert!(e.active);
        for sec in 1..=6 {
            e.observe("frame=1", now + Duration::from_secs(sec));
            e.observe("progress=continue", now + Duration::from_secs(sec));
        }
        assert!(e.fault(now + Duration::from_secs(6)).is_some());
    }
    #[test]
    fn stale_sessions_and_late_frames_cannot_revive_a_stopped_output() {
        let mut state = OutputState::default();
        let old = state.begin(Kind::Preview);
        state.clear_preview();
        let current = state.begin(Kind::Preview);
        state.active(old);
        assert_eq!(state.phase(current), Some(Phase::Starting));
        state.active(current);
        state.stop(current);
        state.active(current);
        assert_eq!(state.phase(current), Some(Phase::Stopping));
    }
    #[test]
    fn capture_failure_survives_preview_restart_and_other_status_updates() {
        let mut state = OutputState::default();
        let capture = state.begin(Kind::Recording);
        let error = state.finish(capture, &outcome(22, false), "No space left on device", "");
        assert!(error.contains("disco"));
        assert!(error.contains("Código de salida"));
        let preview = state.begin(Kind::Preview);
        state.active(preview);
        assert_eq!(state.error.as_deref(), Some(error.as_str()));
        assert!(state.label().contains("Error"));
        state.dismiss();
        assert!(state.error.is_none());
        assert!(state.label().contains("Previsualización activa"));
    }
    #[test]
    fn unexpected_success_exit_is_not_a_successful_user_stop() {
        let mut state = OutputState::default();
        let session = state.begin(Kind::Streaming);
        state.active(session);
        state.finish(session, &outcome(0, false), "", "");
        assert_eq!(state.phase(session), Some(Phase::Failed));
        assert!(state.error.as_ref().unwrap().contains("0 (0x00000000)"));
    }
    #[test]
    fn stopping_before_start_confirmation_is_not_called_recorded() {
        let mut state = OutputState::default();
        let session = state.begin(Kind::Recording);
        state.stop(session);
        let message = state.finish(session, &outcome(0, true), "", "");
        assert!(message.contains("antes de confirmar"));
        assert!(state.error.is_none());
    }
    #[test]
    fn error_categories_codes_and_keys_are_preserved_safely() {
        for (log, expected) in [
            ("Unknown encoder x", "encoder"),
            ("Connection refused", "conexión"),
            ("Permission denied", "escritura"),
        ] {
            let value = failure(Kind::Streaming, &outcome(22, false), log, "");
            assert!(value.contains(expected));
            assert!(value.contains("Código de salida"));
        }
        let secret = "rtmp://host/live/PRIVATE-KEY";
        let message = failure(
            Kind::Streaming,
            &outcome(1, false),
            &format!("Error opening {secret}: Connection refused"),
            secret,
        );
        assert!(!message.contains("PRIVATE-KEY"));
    }
    #[test]
    fn forced_stop_stays_visible_with_its_underlying_cause() {
        let mut result = outcome(1, true);
        result.forced = true;
        result.error = Some("Sin muestras de Mic A".into());
        let error = failure(Kind::Recording, &result, "", "");
        assert!(error.contains("incompleto"));
        assert!(error.contains("Mic A"));
    }
    #[test]
    fn startup_timeout_uses_the_existing_supervisor_failure_path() {
        let evidence = Evidence::new(Kind::Streaming);
        let e = evidence.lock().unwrap();
        assert!(
            e.fault(e.started + Duration::from_secs(16))
                .unwrap()
                .contains("15 segundos")
        );
    }
}
