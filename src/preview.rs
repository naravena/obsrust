//! One latest BGRA frame, one wakeup, no UI backpressure on FFmpeg stdout.
use gpui::RenderImage;
use std::{
    io::Read,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
pub(crate) const PREVIEW_WIDTH: u32 = 1280;
pub(crate) const PREVIEW_HEIGHT: u32 = 720;
pub(crate) const PREVIEW_FPS: u32 = 30;
pub(crate) const FRAME_BYTES: usize = PREVIEW_WIDTH as usize * PREVIEW_HEIGHT as usize * 4;
#[derive(Default)]
struct Pending {
    pixels: Option<Vec<u8>>,
    error: Option<String>,
}
#[derive(Default)]
pub struct Counters {
    pub frames: AtomicU64,
    pub allocations: AtomicU64,
    pub replaced: AtomicU64,
}
pub struct Producer {
    pending: Arc<Mutex<Pending>>,
    wake: async_channel::Sender<()>,
    pub counters: Arc<Counters>,
    pub evidence: Option<crate::output_state::SharedEvidence>,
}
pub struct Consumer {
    pending: Arc<Mutex<Pending>>,
    wake: async_channel::Receiver<()>,
}
pub fn channel() -> (Producer, Consumer) {
    let (wake, receive) = async_channel::bounded(1);
    let pending = Arc::new(Mutex::new(Pending::default()));
    (
        Producer {
            pending: pending.clone(),
            wake,
            counters: Arc::new(Counters::default()),
            evidence: None,
        },
        Consumer {
            pending,
            wake: receive,
        },
    )
}
impl Producer {
    fn buffer(&self) -> Vec<u8> {
        self.counters.allocations.fetch_add(1, Ordering::Relaxed);
        vec![0; FRAME_BYTES]
    }
    fn publish(&self, pixels: Vec<u8>) -> Option<Vec<u8>> {
        self.counters.frames.fetch_add(1, Ordering::Relaxed);
        if let Some(evidence) = &self.evidence {
            evidence
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .preview_frame();
        }
        if self.wake.is_closed() {
            return Some(pixels);
        }
        let previous = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pixels
            .replace(pixels);
        if previous.is_some() {
            self.counters.replaced.fetch_add(1, Ordering::Relaxed);
        }
        let _ = self.wake.try_send(());
        previous
    }
    fn error(&self, message: String) {
        if let Some(evidence) = &self.evidence {
            evidence.lock().unwrap_or_else(|e| e.into_inner()).error = Some(message.clone());
        }
        if !self.wake.is_closed() {
            self.pending.lock().unwrap_or_else(|e| e.into_inner()).error = Some(message);
            let _ = self.wake.try_send(());
        }
    }
}
impl Consumer {
    pub async fn next(&self) -> Option<Result<Vec<u8>, String>> {
        loop {
            let closed = self.wake.recv().await.is_err();
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pixels) = pending.pixels.take() {
                return Some(Ok(pixels));
            }
            if let Some(error) = pending.error.take() {
                return Some(Err(error));
            }
            if closed {
                return None;
            }
        }
    }
}
impl Drop for Consumer {
    fn drop(&mut self) {
        self.wake.close();
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.pixels.take();
        pending.error.take();
    }
}
/// RenderImage consumes BGRA unchanged. GPUI explicitly expects BGRA, despite image's RgbaImage type.
pub fn render_image(pixels: Vec<u8>) -> Option<Arc<RenderImage>> {
    let image = image::RgbaImage::from_raw(PREVIEW_WIDTH, PREVIEW_HEIGHT, pixels)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(image)])))
}
pub(crate) fn read_preview_frames(mut stdout: impl Read, producer: Producer) {
    let mut reuse = None;
    loop {
        let mut pixels = reuse.take().unwrap_or_else(|| producer.buffer());
        let mut used = 0;
        while used < FRAME_BYTES {
            match stdout.read(&mut pixels[used..]) {
                Ok(0) => {
                    if used != 0 {
                        producer.error(format!(
                            "Fotograma BGRA incompleto: {used} de {FRAME_BYTES} bytes"
                        ));
                    }
                    return;
                }
                Ok(count) => used += count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    producer.error(format!("Error leyendo la previsualización: {error}"));
                    return;
                }
            }
        }
        reuse = producer.publish(pixels);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closed_consumer_still_drains_all_stdout_with_one_buffer() {
        let (producer, consumer) = channel();
        let counters = producer.counters.clone();
        drop(consumer);
        let mut pipe = std::io::Cursor::new(vec![0; FRAME_BYTES * 2 + 17]);
        read_preview_frames(&mut pipe, producer);
        assert_eq!(pipe.position() as usize, FRAME_BYTES * 2 + 17);
        assert_eq!(counters.allocations.load(Ordering::Relaxed), 1);
    }
    #[test]
    fn slow_consumer_gets_latest_frame_and_eof_never_blocks() {
        let (producer, consumer) = channel();
        let mut bytes = vec![1; FRAME_BYTES];
        bytes.extend(vec![2; FRAME_BYTES]);
        bytes.extend(vec![3; FRAME_BYTES]);
        let counters = producer.counters.clone();
        read_preview_frames(std::io::Cursor::new(bytes), producer);
        let pending = consumer.pending.lock().unwrap();
        assert_eq!(pending.pixels.as_ref().unwrap()[0], 3);
        assert_eq!(counters.replaced.load(Ordering::Relaxed), 2);
        assert_eq!(counters.allocations.load(Ordering::Relaxed), 2);
    }
    #[test]
    fn bgra_values_are_not_swapped_or_copied() {
        let mut pixels = vec![0; FRAME_BYTES];
        pixels[..4].copy_from_slice(&[11, 22, 33, 255]);
        let address = pixels.as_ptr();
        let image = render_image(pixels).unwrap();
        assert_eq!(&image.as_bytes(0).unwrap()[..4], &[11, 22, 33, 255]);
        assert_eq!(image.as_bytes(0).unwrap().as_ptr(), address);
    }
    #[test]
    fn partial_frame_is_distinct_from_clean_eof() {
        let (producer, consumer) = channel();
        read_preview_frames(std::io::Cursor::new(vec![0; 17]), producer);
        assert!(
            consumer
                .pending
                .lock()
                .unwrap()
                .error
                .as_ref()
                .unwrap()
                .contains("incompleto")
        );
    }
    struct Source {
        left: usize,
        source: Vec<u8>,
    }
    impl Read for Source {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let count = out.len().min(self.left).min(self.source.len());
            out[..count].copy_from_slice(&self.source[..count]);
            self.left -= count;
            Ok(count)
        }
    }
    #[test]
    #[ignore = "Medición de lectura/buzón; sin hardware ni GPU"]
    fn preview_benchmark() {
        for mode in ["consumer_full", "consumer_closed", "consumer_fast"] {
            let (producer, consumer) = channel();
            let counters = producer.counters.clone();
            let source = Source {
                left: 600 * FRAME_BYTES,
                source: vec![127; FRAME_BYTES],
            };
            let mut held = None;
            let thread = if mode == "consumer_fast" {
                Some(std::thread::spawn(move || {
                    let mut count = 0;
                    while consumer.wake.recv_blocking().is_ok() {
                        if let Some(pixels) = consumer.pending.lock().unwrap().pixels.take() {
                            std::hint::black_box(render_image(pixels));
                            count += 1;
                        }
                    }
                    count
                }))
            } else {
                if mode == "consumer_closed" {
                    drop(consumer);
                } else {
                    held = Some(consumer);
                }
                None
            };
            let started = std::time::Instant::now();
            read_preview_frames(source, producer);
            let elapsed = started.elapsed();
            let delivered = thread.map(|t| t.join().unwrap());
            eprintln!(
                "OPTIMIZED {mode} frames=600 bytes={} elapsed_ms={:.3} buffers={} replaced={} delivered={delivered:?}",
                600_u64 * FRAME_BYTES as u64,
                elapsed.as_secs_f64() * 1000.,
                counters.allocations.load(Ordering::Relaxed),
                counters.replaced.load(Ordering::Relaxed)
            );
            drop(held);
        }
    }
}
