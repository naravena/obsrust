use crate::{
    audio_monitor::SharedMonitor,
    audio_timeline::{CaptureClock, Schedule, Timeline, schedule},
};
use std::{
    io::{self, Write},
    net::{Shutdown, TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
const WRITE_DEADLINE: Duration = Duration::from_millis(200);
pub struct Loopback {
    pub url: String,
    pub error: mpsc::Receiver<String>,
    cancelled: Arc<AtomicBool>,
    socket: Arc<Mutex<Option<TcpStream>>>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Loopback {
    #[cfg(test)]
    pub fn open() -> io::Result<Self> {
        Self::open_monitored(crate::audio_monitor::AudioMonitor::new(
            &crate::config::Settings::default(),
        ))
    }
    pub fn open_monitored(monitor: SharedMonitor) -> io::Result<Self> {
        Self::open_with(move |socket, stop| record(socket, stop, monitor))
    }
    fn open_with(
        capture: impl FnOnce(TcpStream, &AtomicBool) -> Result<(), String> + Send + 'static,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let url = format!("tcp://{}", listener.local_addr()?);
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let socket = Arc::new(Mutex::new(None));
        let worker_socket = socket.clone();
        let (sender, error) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("WASAPI captura".into())
            .spawn(move || {
                let waiting = Instant::now();
                let mut capture = Some(capture);
                while !stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((socket, _)) => {
                            drop(listener);
                            if stop.load(Ordering::Acquire) {
                                break;
                            }
                            let result =
                                socket
                                    .try_clone()
                                    .map_err(|e| e.to_string())
                                    .and_then(|copy| {
                                        *worker_socket.lock().unwrap_or_else(|e| e.into_inner()) =
                                            Some(copy);
                                        if stop.load(Ordering::Acquire) {
                                            let _ = socket.shutdown(Shutdown::Both);
                                            return Ok(());
                                        }
                                        capture.take().unwrap()(socket, &stop)
                                    });
                            if !stop.load(Ordering::Acquire)
                                && let Err(error) = result
                            {
                                let _ = sender.try_send(error);
                            }
                            break;
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            if waiting.elapsed() > Duration::from_secs(10) {
                                let _ = sender.try_send(
                                    "FFmpeg no conectó con el audio del PC en 10 segundos".into(),
                                );
                                break;
                            }
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(error) => {
                            if !stop.load(Ordering::Acquire) {
                                let _ = sender.try_send(error.to_string());
                            }
                            break;
                        }
                    }
                }
            })?;
        Ok(Self {
            url,
            error,
            cancelled,
            socket,
            worker: Some(worker),
        })
    }
    pub fn request_stop(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(socket) = self.socket.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}
impl Loopback {
    pub fn finish(&mut self) -> Option<String> {
        self.request_stop();
        self.worker
            .take()
            .and_then(|worker| worker.join().err())
            .map(|_| "Falló el hilo de captura WASAPI; comprueba el audio de la grabación".into())
    }
}
impl Drop for Loopback {
    fn drop(&mut self) {
        if let Some(error) = self.finish() {
            eprintln!("[audio] {error}");
        }
    }
}
fn write_deadline(
    socket: &mut impl Write,
    mut bytes: &[u8],
    stop: &AtomicBool,
    abort: &AtomicBool,
) -> io::Result<()> {
    let started = Instant::now();
    while !bytes.is_empty() {
        if stop.load(Ordering::Acquire) || abort.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Audio cancelado",
            ));
        }
        if started.elapsed() >= WRITE_DEADLINE {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "FFmpeg no consumió el audio TCP en 200 ms",
            ));
        }
        match socket.write(bytes) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "TCP de audio cerrado",
                ));
            }
            Ok(count) => bytes = &bytes[count..],
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(2))
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
fn wav_header(descriptor: &[u8]) -> Vec<u8> {
    let mut header = b"RIFF\xff\xff\xff\xffWAVEfmt ".to_vec();
    header.extend((descriptor.len() as u32).to_le_bytes());
    header.extend(descriptor);
    if descriptor.len() % 2 != 0 {
        header.push(0);
    }
    header.extend(b"data\xff\xff\xff\xff");
    header
}
/// Peak before mixing/mute, only for formats we can decode; unsupported is not zero.
fn packet_peak(bytes: &[u8], tag: u16, bits: u16) -> Option<f32> {
    let size = usize::from(bits / 8);
    if size == 0 || bytes.len() % size != 0 {
        return None;
    }
    let mut peak = 0f32;
    for sample in bytes.chunks_exact(size) {
        let value = match (tag, bits) {
            (3, 32) => f32::from_le_bytes(sample.try_into().ok()?),
            (3, 64) => f64::from_le_bytes(sample.try_into().ok()?) as f32,
            (1, 8) => (f32::from(sample[0]) - 128.) / 128.,
            (1, 16) => f32::from(i16::from_le_bytes(sample.try_into().ok()?)) / 32768.,
            (1, 24) => {
                let value = i32::from_le_bytes([0, sample[0], sample[1], sample[2]]);
                value as f32 / 2147483648.
            }
            (1, 32) => i32::from_le_bytes(sample.try_into().ok()?) as f32 / 2147483648.,
            _ => return None,
        };
        if !value.is_finite() {
            return None;
        }
        peak = peak.max(value.abs());
    }
    Some(peak)
}
struct Writer {
    abort: Arc<AtomicBool>,
    socket: TcpStream,
    join: Option<thread::JoinHandle<()>>,
}
impl Drop for Writer {
    fn drop(&mut self) {
        self.abort.store(true, Ordering::Release);
        let _ = self.socket.shutdown(Shutdown::Both);
        if let Some(join) = self.join.take() {
            if join.join().is_err() {
                eprintln!("[audio] Falló el escritor TCP de audio");
            }
        }
    }
}
fn spawn_writer(
    mut socket: TcpStream,
    descriptor: Vec<u8>,
    timeline: Arc<Mutex<Timeline>>,
    rate: u32,
    started: Instant,
    stop: Arc<AtomicBool>,
    monitor: SharedMonitor,
) -> io::Result<(Writer, mpsc::Receiver<String>)> {
    socket.set_nonblocking(true)?;
    let owner = socket.try_clone()?;
    let abort = Arc::new(AtomicBool::new(false));
    let cancelled = abort.clone();
    let (errors, receiver) = mpsc::sync_channel(1);
    let join=thread::Builder::new().name("Audio TCP envío".into()).spawn(move||{
        struct Finished(Arc<AtomicBool>);impl Drop for Finished {fn drop(&mut self){self.0.store(true,Ordering::Release);}}
        let _finished=Finished(cancelled.clone());
        let result=(||->Result<(),String>{
            write_deadline(&mut socket,&wav_header(&descriptor),&stop,&cancelled).map_err(|e|e.to_string())?;
            let frames=(rate/100).max(1) as usize;
            loop {
                if stop.load(Ordering::Acquire)||cancelled.load(Ordering::Acquire){return Ok(());}
                let cursor=timeline.lock().unwrap_or_else(|e|e.into_inner()).cursor;
                match schedule(cursor,frames as u64,rate,started.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64) {
                    Schedule::Wait(ns)=>{thread::sleep(Duration::from_nanos(ns).min(Duration::from_millis(2)));continue;}
                    Schedule::TooLate=>return Err("El envío de audio perdió su plazo en más de 100 ms; no se reproduce una ráfaga atrasada".into()),
                    Schedule::Write=>{}
                }
                let block={let mut timeline=timeline.lock().unwrap_or_else(|e|e.into_inner());let block=timeline.render(frames);let mut m=monitor.lock().unwrap_or_else(|e|e.into_inner());m.pc.late=timeline.late_frames;m.pc.overlaps=timeline.overlaps;m.pc.gaps=timeline.inserted_silence;m.pc.queued=timeline.queued_frames();block};
                write_deadline(&mut socket,&block,&stop,&cancelled).map_err(|e|e.to_string())?;
            }
        })();
        if !stop.load(Ordering::Acquire)&&!cancelled.load(Ordering::Acquire)&&let Err(error)=result {monitor.lock().unwrap_or_else(|e|e.into_inner()).pc.error=Some(error.clone());let _=errors.try_send(error);}
        cancelled.store(true,Ordering::Release);let _=socket.shutdown(Shutdown::Both);
    })?;
    Ok((
        Writer {
            abort,
            socket: owner,
            join: Some(join),
        },
        receiver,
    ))
}
#[cfg(windows)]
fn record(socket: TcpStream, stop: &AtomicBool, monitor: SharedMonitor) -> Result<(), String> {
    use windows::Win32::{
        Media::Audio::*,
        System::{
            Com::{
                CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
                CoUninitialize,
            },
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        },
    };
    fn qpc() -> Result<u64, String> {
        let (mut count, mut frequency) = (0, 0);
        unsafe {
            QueryPerformanceCounter(&mut count).map_err(|e| e.to_string())?;
            QueryPerformanceFrequency(&mut frequency).map_err(|e| e.to_string())?;
        }
        if count < 0 || frequency <= 0 {
            return Err("QPC no disponible".into());
        }
        Ok((count as u128 * 10_000_000 / frequency as u128) as u64)
    }
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    struct Format(*mut WAVEFORMATEX);
    impl Drop for Format {
        fn drop(&mut self) {
            unsafe { CoTaskMemFree(Some(self.0.cast())) };
        }
    }
    struct Started(IAudioClient);
    impl Drop for Started {
        fn drop(&mut self) {
            let _ = unsafe { self.0.Stop() };
        }
    }
    fn endpoint_id(endpoint: &IMMDevice) -> Result<String, String> {
        let id = unsafe { endpoint.GetId() }.map_err(|e| e.to_string())?;
        let result = unsafe { id.to_string() }.map_err(|e| e.to_string());
        unsafe { CoTaskMemFree(Some(id.0.cast())) };
        result
    }
    let result = (|| -> Result<(), String> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok() }.map_err(|e| e.to_string())?;
        let _apartment = Apartment;
        let devices: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|e| e.to_string())?;
        let endpoint = unsafe { devices.GetDefaultAudioEndpoint(eRender, eConsole) }
            .map_err(|e| e.to_string())?;
        let pinned_id = endpoint_id(&endpoint)?;
        let client: IAudioClient =
            unsafe { endpoint.Activate(CLSCTX_ALL, None) }.map_err(|e| e.to_string())?;
        let format = Format(unsafe { client.GetMixFormat() }.map_err(|e| e.to_string())?);
        if format.0.is_null() {
            return Err("WASAPI no proporcionó un formato compartido".into());
        }
        let (rate, alignment, bits, mut tag, length) = unsafe {
            (
                (*format.0).nSamplesPerSec,
                usize::from((*format.0).nBlockAlign),
                (*format.0).wBitsPerSample,
                (*format.0).wFormatTag,
                size_of::<WAVEFORMATEX>() + usize::from((*format.0).cbSize),
            )
        };
        let descriptor =
            unsafe { std::slice::from_raw_parts(format.0.cast::<u8>(), length) }.to_vec();
        if tag == 0xfffe
            && descriptor.len() >= 40
            && descriptor[26..40] == [0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]
        {
            tag = u16::from_le_bytes([descriptor[24], descriptor[25]]);
        }
        if !matches!((tag, bits), (1, 8 | 16 | 24 | 32) | (3, 32 | 64)) {
            return Err("El formato compartido WASAPI no es PCM/float compatible; no se inventa una señal de silencio para ese formato".into());
        }
        let channels = usize::from(unsafe { (*format.0).nChannels });
        if channels == 0 || alignment != channels * usize::from(bits / 8) {
            return Err("Alineación de muestras WASAPI incompatible".into());
        }
        let silence = if tag == 1 && bits == 8 { 128 } else { 0 };
        let timeline = Arc::new(Mutex::new(Timeline::new(rate, alignment, silence)?));
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                1_000_000,
                0,
                format.0,
                None,
            )
        }
        .map_err(|e| e.to_string())?;
        let capture: IAudioCaptureClient =
            unsafe { client.GetService() }.map_err(|e| e.to_string())?;
        let origin = qpc()?;
        let started = Instant::now();
        unsafe { client.Start() }.map_err(|e| e.to_string())?;
        let _started = Started(client);
        // The socket cancellation handle is shared, but COM stays exclusively on this capture thread.
        let writer_stop = Arc::new(AtomicBool::new(false));
        let (writer, writer_errors) = spawn_writer(
            socket,
            descriptor,
            timeline.clone(),
            rate,
            started,
            writer_stop.clone(),
            monitor.clone(),
        )
        .map_err(|e| e.to_string())?;
        let mut clock = CaptureClock::new(origin, rate);
        let mut last_position = None;
        let mut device_check = Instant::now();
        while !stop.load(Ordering::Acquire) {
            if writer.abort.load(Ordering::Acquire) {
                return Err(writer_errors.try_recv().unwrap_or_else(|_| {
                    "Finalizó inesperadamente el envío del audio del PC".into()
                }));
            }
            if device_check.elapsed() >= Duration::from_millis(500) {
                let current = unsafe { devices.GetDefaultAudioEndpoint(eRender, eConsole) }
                    .map_err(|e| e.to_string())?;
                if endpoint_id(&current)? != pinned_id {
                    return Err("Cambió el dispositivo de salida predeterminado; detén y vuelve a iniciar para capturar el nuevo dispositivo".into());
                }
                device_check = Instant::now();
            }
            while !stop.load(Ordering::Acquire)
                && unsafe { capture.GetNextPacketSize() }.map_err(|e| e.to_string())? != 0
            {
                let (mut data, mut frames, mut flags, mut position, mut stamp) =
                    (std::ptr::null_mut(), 0, 0, 0, 0);
                unsafe {
                    capture.GetBuffer(
                        &mut data,
                        &mut frames,
                        &mut flags,
                        Some(&mut position),
                        Some(&mut stamp),
                    )
                }
                .map_err(|e| e.to_string())?;
                if frames == 0 {
                    break;
                }
                let packet = (|| -> Result<(Vec<u8>, u64, usize), String> {
                    let (start, skipped) = clock.packet(
                        position,
                        stamp,
                        frames,
                        flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0,
                    )?;
                    if u64::from(frames) > u64::from(rate) / 4 {
                        return Err("Paquete WASAPI mayor de 250 ms".into());
                    }
                    let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                    let bytes = if silent {
                        vec![silence; frames as usize * alignment]
                    } else {
                        if data.is_null() {
                            return Err("WASAPI entregó muestras sin memoria válida".into());
                        }
                        unsafe { std::slice::from_raw_parts(data, frames as usize * alignment) }
                            .to_vec()
                    };
                    Ok((bytes, start, skipped))
                })();
                let released = unsafe { capture.ReleaseBuffer(frames) }.map_err(|e| e.to_string());
                let (bytes, start, skipped) = packet?;
                released?;
                let peak = packet_peak(&bytes, tag, bits);
                {
                    let mut queue = timeline.lock().unwrap_or_else(|e| e.into_inner());
                    queue.push(start, &bytes[skipped * alignment..])?;
                }
                let mut m = monitor.lock().unwrap_or_else(|e| e.into_inner());
                m.pc.last_packet = Some(Instant::now());
                m.pc.peak = peak;
                if last_position.is_some()
                    && flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0
                {
                    m.pc.discontinuities += 1;
                }
                last_position = Some(position + u64::from(frames));
            }
            thread::sleep(Duration::from_millis(2));
        }
        writer_stop.store(true, Ordering::Release);
        drop(writer);
        Ok(())
    })();
    if !stop.load(Ordering::Acquire)
        && let Err(error) = &result
    {
        monitor.lock().unwrap_or_else(|e| e.into_inner()).pc.error = Some(error.clone());
    }
    result
}
#[cfg(not(windows))]
fn record(_: TcpStream, _: &AtomicBool, _: SharedMonitor) -> Result<(), String> {
    Err("La captura del audio del PC requiere Windows".into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unused_listener_is_cancelled_joined_and_rebindable() {
        let audio = Loopback::open().unwrap();
        let address = audio.url.strip_prefix("tcp://").unwrap().to_owned();
        let owner = audio.socket.clone();
        drop(audio);
        assert_eq!(Arc::strong_count(&owner), 1);
        let _listener = TcpListener::bind(address).unwrap();
    }
    #[test]
    fn connected_writer_cancels_without_opening_a_device() {
        let audio = Loopback::open_with(|mut socket, stop| {
            socket.set_nonblocking(true).unwrap();
            while !stop.load(Ordering::Acquire) {
                write_deadline(&mut socket, &vec![1; 65536], stop, &AtomicBool::new(false))
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .unwrap();
        let _reader = TcpStream::connect(audio.url.strip_prefix("tcp://").unwrap()).unwrap();
        thread::sleep(Duration::from_millis(30));
        let started = Instant::now();
        drop(audio);
        assert!(started.elapsed() < Duration::from_secs(1));
    }
    #[test]
    fn non_reading_peer_hits_a_total_write_deadline() {
        struct Stalled;
        impl Write for Stalled {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::WouldBlock.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let stop = AtomicBool::new(false);
        let started = Instant::now();
        let error = write_deadline(&mut Stalled, &[1; 8], &stop, &stop).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));
    }
    #[test]
    fn known_pcm_peaks_are_real_and_unsupported_is_not_silence() {
        assert_eq!(packet_peak(&[0, 64, 0, 192], 1, 16), Some(0.5));
        assert_eq!(packet_peak(&[128, 128], 1, 8), Some(0.));
        assert_eq!(packet_peak(&0.25f32.to_le_bytes(), 3, 32), Some(0.25));
        assert_eq!(packet_peak(&[0; 4], 99, 32), None);
        assert_eq!(packet_peak(&f32::NAN.to_le_bytes(), 3, 32), None);
    }
    #[test]
    fn wav_header_keeps_descriptor_and_even_padding() {
        let header = wav_header(&[1, 2, 3]);
        assert_eq!(&header[16..20], &3u32.to_le_bytes());
        assert_eq!(&header[20..24], &[1, 2, 3, 0]);
        assert_eq!(&header[24..], b"data\xff\xff\xff\xff");
    }
}
#[cfg(test)]
mod transport_tests {
    use super::*;
    use std::io::Read;
    #[test]
    fn writer_sends_native_descriptor_and_timestamped_pcm_then_joins() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut reader = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        reader
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let (socket, _) = listener.accept().unwrap();
        let mut descriptor = vec![];
        descriptor.extend(3u16.to_le_bytes());
        descriptor.extend(2u16.to_le_bytes());
        descriptor.extend(48000u32.to_le_bytes());
        descriptor.extend(384000u32.to_le_bytes());
        descriptor.extend(8u16.to_le_bytes());
        descriptor.extend(32u16.to_le_bytes());
        descriptor.extend(0u16.to_le_bytes());
        let header = wav_header(&descriptor);
        let timeline = Arc::new(Mutex::new(Timeline::new(48000, 8, 0).unwrap()));
        let sample = [0.25f32.to_le_bytes(), (-0.5f32).to_le_bytes()].concat();
        let pcm = sample.repeat(480);
        timeline.lock().unwrap().push(0, &pcm).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let monitor = crate::audio_monitor::AudioMonitor::new(&crate::config::Settings::default());
        let (writer, errors) = spawn_writer(
            socket,
            descriptor,
            timeline,
            48000,
            Instant::now(),
            stop.clone(),
            monitor,
        )
        .unwrap();
        let mut actual = vec![0; header.len() + pcm.len()];
        reader.read_exact(&mut actual).unwrap();
        assert_eq!(&actual[..header.len()], header);
        assert_eq!(&actual[header.len()..], pcm);
        stop.store(true, Ordering::Release);
        let started = Instant::now();
        drop(writer);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(errors.try_recv().is_err());
    }
    #[test]
    fn a_panicked_capture_thread_is_reported_to_the_supervisor() {
        let (ready, received) = mpsc::sync_channel(1);
        let mut audio = Loopback::open_with(move |_, _| {
            let _ = ready.try_send(());
            panic!("fixture de pánico")
        })
        .unwrap();
        let _socket = TcpStream::connect(audio.url.strip_prefix("tcp://").unwrap()).unwrap();
        received.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(audio.finish().unwrap().contains("WASAPI"));
        assert!(audio.worker.is_none());
    }
    #[test]
    fn cancelling_a_partial_write_never_restarts_its_deadline() {
        struct Partial {
            writes: usize,
        }
        impl Write for Partial {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.writes += 1;
                thread::sleep(Duration::from_millis(30));
                Ok(bytes.len().min(1))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let stop = AtomicBool::new(false);
        let mut writer = Partial { writes: 0 };
        let time = Instant::now();
        assert_eq!(
            write_deadline(&mut writer, &[1; 100], &stop, &stop)
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        assert!(time.elapsed() < Duration::from_secs(1));
        assert!(writer.writes < 10);
    }
}
