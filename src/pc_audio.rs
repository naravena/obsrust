use std::{
    io::{self, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

pub struct Loopback {
    pub url: String,
    pub error: mpsc::Receiver<String>,
    cancelled: Arc<AtomicBool>,
}

impl Loopback {
    pub fn open() -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let url = format!("tcp://{}", listener.local_addr()?);
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let (sender, error) = mpsc::channel();
        thread::Builder::new()
            .name("Audio del PC".into())
            .spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((socket, _)) => {
                            drop(listener);
                            if let Err(error) = record(socket, &stop) {
                                let _ = sender.send(error.to_string());
                            }
                            break;
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(10))
                        }
                        Err(error) => {
                            let _ = sender.send(error.to_string());
                            break;
                        }
                    }
                }
            })?;
        Ok(Self {
            url,
            cancelled,
            error,
        })
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

#[cfg(windows)]
fn record(mut socket: TcpStream, stop: &AtomicBool) -> Result<(), Box<dyn std::error::Error>> {
    use std::collections::VecDeque;
    use windows::Win32::{
        Media::Audio::*,
        System::Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
            CoUninitialize,
        },
    };

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let _apartment = Apartment;
    let devices: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
    let endpoint = unsafe { devices.GetDefaultAudioEndpoint(eRender, eConsole)? };
    let client: IAudioClient = unsafe { endpoint.Activate(CLSCTX_ALL, None)? };
    // Loopback endpoints always support their own shared-mode mix format.
    // Send its complete WAVEFORMATEXTENSIBLE descriptor to FFmpeg rather
    // than assuming that the output device accepts 48 kHz stereo PCM16.
    let format = unsafe { client.GetMixFormat()? };
    let sample_rate = unsafe { (*format).nSamplesPerSec } as usize;
    let alignment = unsafe { (*format).nBlockAlign } as usize;
    let silence = if unsafe { (*format).wBitsPerSample } == 8 {
        128
    } else {
        0
    };
    let descriptor_len = size_of::<WAVEFORMATEX>() + unsafe { (*format).cbSize } as usize;
    let descriptor =
        unsafe { std::slice::from_raw_parts(format.cast::<u8>(), descriptor_len) }.to_vec();
    let initialized = unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK,
            1_000_000,
            0,
            format,
            None,
        )
    };
    unsafe { CoTaskMemFree(Some(format.cast())) };
    initialized?;
    socket.set_nonblocking(false)?;
    socket.set_write_timeout(Some(Duration::from_secs(2)))?;
    socket.write_all(b"RIFF\xff\xff\xff\xffWAVEfmt ")?;
    socket.write_all(&(descriptor.len() as u32).to_le_bytes())?;
    socket.write_all(&descriptor)?;
    if descriptor.len() % 2 != 0 {
        socket.write_all(&[0])?;
    }
    socket.write_all(b"data\xff\xff\xff\xff")?;
    let capture: IAudioCaptureClient = unsafe { client.GetService()? };

    unsafe { client.Start()? };

    // WASAPI can stop delivering packets while the speakers are idle. Keep a
    // continuous timeline so video and microphones never wait for sound.
    let tick = Duration::from_millis(10);
    let mut next = Instant::now() + tick;
    let mut queue = VecDeque::new();
    let mut block = Vec::new();
    let mut remainder = 0;
    while !stop.load(Ordering::Acquire) {
        thread::sleep(next.saturating_duration_since(Instant::now()));
        while unsafe { capture.GetNextPacketSize()? } != 0 {
            let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
            unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)? };
            let bytes = frames as usize * alignment;
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                queue.resize(queue.len() + bytes, silence);
            } else {
                queue.extend(unsafe { std::slice::from_raw_parts(data, bytes) });
            }
            unsafe { capture.ReleaseBuffer(frames)? };
        }
        remainder += sample_rate;
        block.resize((remainder / 100) * alignment, silence);
        remainder %= 100;
        let count = queue.len().min(block.len());
        for (byte, sample) in block.iter_mut().zip(queue.drain(..count)) {
            *byte = sample;
        }
        block[count..].fill(silence);
        socket.write_all(&block)?;
        next += tick;
    }
    unsafe { client.Stop()? };
    Ok(())
}

#[cfg(not(windows))]
fn record(_: TcpStream, _: &AtomicBool) -> Result<(), Box<dyn std::error::Error>> {
    Err("La captura del audio del PC requiere Windows".into())
}
