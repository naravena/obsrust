//! Bounded, timestamp-addressed PCM buffer. No device or sleeping clock is needed in tests.
use std::collections::VecDeque;
pub const BUFFER_MS: u64 = 250;
pub const LATENCY_MS: u64 = 50;
pub const MAX_LAG_MS: u64 = 100;
pub struct Timeline {
    rate: u32,
    alignment: usize,
    silence: u8,
    capacity: usize,
    pub cursor: u64,
    bytes: VecDeque<u8>,
    present: VecDeque<bool>,
    pub late_frames: u64,
    pub overlaps: u64,
    pub inserted_silence: u64,
}
impl Timeline {
    pub fn new(rate: u32, alignment: usize, silence: u8) -> Result<Self, String> {
        if !(8000..=384000).contains(&rate) || alignment == 0 || alignment > 256 {
            return Err("Formato WASAPI fuera de los límites admitidos".into());
        }
        Ok(Self {
            rate,
            alignment,
            silence,
            capacity: (u64::from(rate) * BUFFER_MS / 1000) as usize,
            cursor: 0,
            bytes: VecDeque::new(),
            present: VecDeque::new(),
            late_frames: 0,
            overlaps: 0,
            inserted_silence: 0,
        })
    }
    pub fn push(&mut self, mut start: u64, data: &[u8]) -> Result<(), String> {
        if data.len() % self.alignment != 0 {
            return Err("Paquete de audio incompleto".into());
        }
        let mut data = data;
        if start < self.cursor {
            let late = (self.cursor - start).min((data.len() / self.alignment) as u64);
            self.late_frames += late;
            data = &data[late as usize * self.alignment..];
            start += late;
            if self.late_frames > u64::from(self.rate) * MAX_LAG_MS / 1000 {
                return Err("Audio tardío: se superaron 100 ms de muestras ya emitidas; captura detenida para evitar deriva silenciosa".into());
            }
        }
        if data.is_empty() {
            return Ok(());
        }
        let offset = start.saturating_sub(self.cursor) as usize;
        let frames = data.len() / self.alignment;
        if offset > self.capacity || frames > self.capacity.saturating_sub(offset) {
            return Err(
                "La cola WASAPI superó 250 ms; se detiene la captura, no se acumula audio atrasado"
                    .into(),
            );
        }
        let end = offset + frames;
        if self.present.len() < end {
            self.present.resize(end, false);
            self.bytes.resize(end * self.alignment, self.silence);
        }
        for (index, byte) in data.iter().enumerate() {
            self.bytes[offset * self.alignment + index] = *byte;
        }
        for index in offset..end {
            if self.present[index] {
                self.overlaps += 1;
            }
            self.present[index] = true;
        }
        Ok(())
    }
    pub fn render(&mut self, frames: usize) -> Vec<u8> {
        assert!(frames <= self.capacity);
        let mut output = vec![self.silence; frames * self.alignment];
        for frame in 0..frames {
            if !self.present.pop_front().unwrap_or(false) {
                self.inserted_silence += 1;
            }
            for byte in &mut output[frame * self.alignment..(frame + 1) * self.alignment] {
                *byte = self.bytes.pop_front().unwrap_or(self.silence);
            }
        }
        self.cursor += frames as u64;
        output
    }
    pub fn queued_frames(&self) -> usize {
        self.present.len()
    }
}
/// Absolute sample deadline, not `next += tick`: delayed wakes never change the sample clock.
pub fn deadline_ns(frames: u64, rate: u32) -> u64 {
    ((u128::from(frames) * 1_000_000_000 / u128::from(rate)) + u128::from(LATENCY_MS) * 1_000_000)
        .min(u128::from(u64::MAX)) as u64
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gaps_are_silence_and_packet_positions_survive_idle() {
        let mut t = Timeline::new(48000, 2, 0).unwrap();
        t.push(2, &[1, 2, 3, 4]).unwrap();
        assert_eq!(t.render(4), [0, 0, 0, 0, 1, 2, 3, 4]);
        assert_eq!(t.inserted_silence, 2);
        t.render(480);
        t.push(484, &[5, 6]).unwrap();
        assert_eq!(t.render(1), [5, 6]);
    }
    #[test]
    fn queue_is_bounded_and_overload_is_explicit() {
        let mut t = Timeline::new(48000, 2, 0).unwrap();
        t.push(0, &vec![1; 24000]).unwrap();
        assert_eq!(t.queued_frames(), 12000);
        assert!(t.push(12000, &[1, 2]).unwrap_err().contains("250 ms"));
        assert_eq!(t.queued_frames(), 12000);
    }
    #[test]
    fn late_packets_cannot_replay_or_shift_future_audio() {
        let mut t = Timeline::new(48000, 2, 0).unwrap();
        t.render(10);
        t.push(8, &[1, 1, 2, 2, 3, 3, 4, 4]).unwrap();
        assert_eq!(t.late_frames, 2);
        assert_eq!(t.render(2), [3, 3, 4, 4]);
    }
    #[test]
    fn excessive_lateness_stops_instead_of_hiding_loss() {
        let mut t = Timeline::new(48000, 2, 0).unwrap();
        t.render(6000);
        assert!(t.push(0, &vec![1; 12000]).is_err());
    }
    #[test]
    fn rational_clock_has_no_tick_accumulation_over_hours() {
        let frames = 44100_u64 * 3600 * 8;
        assert_eq!(frames_at(8 * 3600 * 10_000_000, 44100), frames);
        assert_eq!(
            deadline_ns(frames, 44100),
            8 * 3600 * 1_000_000_000 + 50_000_000
        );
    }
    #[test]
    fn pcm8_silence_and_partial_frames_are_handled() {
        let mut t = Timeline::new(44100, 1, 128).unwrap();
        assert_eq!(t.render(2), [128, 128]);
        let mut t = Timeline::new(48000, 4, 0).unwrap();
        assert!(t.push(0, &[1]).is_err());
    }
}
#[derive(Debug, PartialEq)]
pub enum Schedule {
    Wait(u64),
    Write,
    TooLate,
}
pub fn schedule(cursor: u64, block: u64, rate: u32, elapsed_ns: u64) -> Schedule {
    let deadline = deadline_ns(cursor.saturating_add(block), rate);
    if elapsed_ns < deadline {
        Schedule::Wait(deadline - elapsed_ns)
    } else if elapsed_ns - deadline > MAX_LAG_MS * 1_000_000 {
        Schedule::TooLate
    } else {
        Schedule::Write
    }
}
/// WASAPI device positions and QPC stamps are observations, not guessed callback counts.
pub struct CaptureClock {
    origin: u64,
    rate: u32,
    last_position: Option<u64>,
    last_stamp: Option<u64>,
}
impl CaptureClock {
    pub fn new(origin: u64, rate: u32) -> Self {
        Self {
            origin,
            rate,
            last_position: None,
            last_stamp: None,
        }
    }
    pub fn packet(
        &mut self,
        position: u64,
        stamp: u64,
        frames: u32,
        timestamp_error: bool,
    ) -> Result<(u64, usize), String> {
        if timestamp_error {
            return Err("WASAPI notificó una marca de tiempo no fiable; captura detenida".into());
        }
        if self.last_position.is_some_and(|last| position < last)
            || self.last_stamp.is_some_and(|last| stamp < last)
        {
            return Err("El reloj WASAPI retrocedió; captura detenida".into());
        }
        if stamp < self.origin && self.origin - stamp > 1_000_000 {
            return Err("Marca de tiempo WASAPI anterior al inicio de captura".into());
        }
        self.last_position = position.checked_add(u64::from(frames));
        self.last_stamp = Some(stamp);
        let start = frames_at(stamp.saturating_sub(self.origin), self.rate);
        let skipped = (u128::from(self.origin.saturating_sub(stamp)) * u128::from(self.rate))
            .div_ceil(10_000_000)
            .min(u128::from(frames)) as usize;
        Ok((start, skipped))
    }
}
#[cfg(test)]
mod clock_tests {
    use super::*;
    #[test]
    fn delayed_callback_keeps_hardware_time_not_arrival_time() {
        let mut clock = CaptureClock::new(1_000_000, 48000);
        assert_eq!(clock.packet(0, 1_000_000, 480, false).unwrap(), (0, 0));
        assert_eq!(clock.packet(480, 1_100_000, 480, false).unwrap(), (480, 0));
    }
    #[test]
    fn invalid_or_reversed_timestamps_never_get_a_synthetic_replacement() {
        let mut clock = CaptureClock::new(1_000_000, 48000);
        assert!(clock.packet(0, 1_000_000, 480, true).is_err());
        clock.packet(0, 1_000_000, 480, false).unwrap();
        assert!(clock.packet(0, 1_100_000, 480, false).is_err());
        let mut clock = CaptureClock::new(0, 48000);
        clock.packet(0, 1000, 1, false).unwrap();
        assert!(clock.packet(1, 999, 1, false).is_err());
    }
    #[test]
    fn pre_roll_is_trimmed_instead_of_shifted_after_start() {
        let mut clock = CaptureClock::new(1_000_000, 48000);
        assert_eq!(clock.packet(0, 950_000, 480, false).unwrap(), (0, 240));
    }
    #[test]
    fn delayed_wake_cannot_trigger_an_unbounded_catchup_burst() {
        assert_eq!(schedule(0, 480, 48000, 0), Schedule::Wait(60_000_000));
        assert_eq!(schedule(0, 480, 48000, 60_000_000), Schedule::Write);
        assert_eq!(schedule(0, 480, 48000, 2_000_000_000), Schedule::TooLate);
    }
}

pub fn frames_at(elapsed_100ns: u64, rate: u32) -> u64 {
    (u128::from(elapsed_100ns) * u128::from(rate) / 10_000_000).min(u128::from(u64::MAX)) as u64
}
#[cfg(test)]
mod overlap_tests {
    use super::*;
    #[test]
    fn overlapping_samples_are_counted_and_newest_packet_wins_without_queue_growth() {
        let mut timeline = Timeline::new(48000, 1, 128).unwrap();
        timeline.push(0, &[1, 2, 3]).unwrap();
        timeline.push(2, &[4, 5]).unwrap();
        assert_eq!(timeline.overlaps, 1);
        assert_eq!(timeline.queued_frames(), 4);
        assert_eq!(timeline.render(4), [1, 2, 4, 5]);
    }
}
