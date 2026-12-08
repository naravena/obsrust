//! Ownership and shutdown of FFmpeg children. All waits and pipe I/O run off the UI thread.
use crate::pc_audio::Loopback;
use std::{
    io::{self, Write},
    process::{Child, ChildStderr, ChildStdout, Command, ExitStatus},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(20);

#[derive(Clone, Debug)]
pub struct ProcessOutcome {
    pub status: Option<ExitStatus>,
    pub forced: bool,
    pub cancelled: bool,
    pub error: Option<String>,
}

pub struct ProcessHandle {
    stop: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    pub result: async_channel::Receiver<ProcessOutcome>,
}

impl ProcessHandle {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }
    pub fn completion(&self) -> Arc<AtomicBool> {
        self.finished.clone()
    }
}

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct ProcessOptions {
    pub graceful: bool,
    pub stop_timeout: Duration,
    pub runtime_limit: Option<Duration>,
    pub predecessor: Option<Arc<AtomicBool>>,
    pub audio_monitor: Option<crate::audio_monitor::SharedMonitor>,
    pub output_evidence: Option<crate::output_state::SharedEvidence>,
}

impl ProcessOptions {
    pub fn new(graceful: bool, predecessor: Option<Arc<AtomicBool>>) -> Self {
        Self {
            graceful,
            stop_timeout: STOP_TIMEOUT,
            runtime_limit: None,
            predecessor,
            audio_monitor: None,
            output_evidence: None,
        }
    }
}

struct Worker {
    stop: Arc<AtomicBool>,
    join: JoinHandle<ProcessOutcome>,
}

#[derive(Default)]
struct Registry {
    closing: bool,
    workers: Vec<Worker>,
}

#[derive(Default)]
pub struct ProcessManager {
    registry: Mutex<Registry>,
    shutdown_lock: Mutex<()>,
}

impl ProcessManager {
    pub fn spawn(
        &self,
        options: ProcessOptions,
        launch: impl FnOnce() -> io::Result<(Command, Option<Loopback>)> + Send + 'static,
        stdout: impl FnOnce(ChildStdout) + Send + 'static,
        stderr: impl FnOnce(ChildStderr) + Send + 'static,
    ) -> io::Result<ProcessHandle> {
        let mut registry = self
            .registry
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if registry.closing {
            return Err(io::Error::other("La aplicación se está cerrando"));
        }
        // Retain supervisor handles until shutdown. Even join() after is_finished()
        // could wait briefly for thread-local destructors on the UI thread.
        let stop = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker_finished = finished.clone();
        let (sender, result) = async_channel::bounded(1);
        let join = thread::Builder::new()
            .name("FFmpeg supervisor".into())
            .spawn(move || {
                let _finished = CompletionGuard(worker_finished);
                let outcome = run_process(options, &worker_stop, launch, stdout, stderr);
                // Completion means the child was reaped AND its readers/audio thread joined.
                let _ = sender.try_send(outcome.clone());
                outcome
            })?;
        registry.workers.push(Worker {
            stop: stop.clone(),
            join,
        });
        Ok(ProcessHandle {
            stop,
            finished,
            result,
        })
    }

    pub fn request_shutdown(&self) {
        let mut registry = self
            .registry
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        registry.closing = true;
        for worker in &registry.workers {
            worker.stop.store(true, Ordering::Release);
        }
    }

    /// Call on a background executor, or after the GPUI event loop has returned.
    pub fn shutdown(&self) -> Vec<String> {
        // A platform quit can arrive while the window's async cleanup is running.
        // Both callers must wait for the same workers, not return after an empty take().
        let _shutdown = self
            .shutdown_lock
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.request_shutdown();
        let workers = {
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            std::mem::take(&mut registry.workers)
        };
        let mut warnings = Vec::new();
        for worker in workers {
            remember_outcome(&mut warnings, worker.join.join());
        }
        warnings
    }
}

impl Drop for ProcessManager {
    fn drop(&mut self) {
        // The root owner outlives GPUI's event loop, including unwinding.
        for warning in self.shutdown() {
            eprintln!("[cierre] {warning}");
        }
    }
}

struct CompletionGuard(Arc<AtomicBool>);
impl Drop for CompletionGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn remember_outcome(warnings: &mut Vec<String>, result: thread::Result<ProcessOutcome>) {
    match result {
        Ok(outcome) if outcome.forced => warnings
            .push("Se forzó el cierre de FFmpeg; el archivo puede haber quedado incompleto".into()),
        Ok(_) => {}
        Err(_) => {
            warnings.push("Falló el supervisor de FFmpeg; comprueba el archivo de captura".into())
        }
    }
}

// Even unwinding a supervisor must reap its child before joining pipe readers.
struct OwnedChild {
    process: Child,
    audio: Option<Loopback>,
    readers: Vec<JoinHandle<()>>,
}
impl Drop for OwnedChild {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        self.audio.take();
        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
    }
}
fn run_process(
    options: ProcessOptions,
    stop: &AtomicBool,
    launch: impl FnOnce() -> io::Result<(Command, Option<Loopback>)>,
    stdout: impl FnOnce(ChildStdout) + Send + 'static,
    stderr: impl FnOnce(ChildStderr) + Send + 'static,
) -> ProcessOutcome {
    let mut outcome = ProcessOutcome {
        status: None,
        forced: false,
        cancelled: false,
        error: None,
    };
    while options
        .predecessor
        .as_ref()
        .is_some_and(|done| !done.load(Ordering::Acquire))
    {
        // Preserve the barrier even for cancelled queued launches. Their successor
        // must not reopen a camera before its original owner has been collected.
        thread::sleep(POLL);
    }
    if stop.load(Ordering::Acquire) {
        outcome.cancelled = true;
        return outcome;
    }
    let (mut command, audio) = match launch() {
        Ok(launch) => launch,
        Err(error) => {
            outcome.error = Some(error.to_string());
            return outcome;
        }
    };
    if stop.load(Ordering::Acquire) {
        outcome.cancelled = true;
        return outcome;
    }
    let mut child = match command.spawn() {
        Ok(child) => OwnedChild {
            process: child,
            audio,
            readers: Vec::new(),
        },
        Err(error) => {
            outcome.error = Some(error.to_string());
            return outcome;
        }
    };
    if let Some(evidence) = &options.output_evidence {
        evidence.lock().unwrap_or_else(|e| e.into_inner()).started();
    }
    // Builder::spawn reports thread creation failures instead of panicking.
    let readers_started = (|| -> io::Result<()> {
        let pipe = child
            .process
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("FFmpeg no abrió stdout"))?;
        child.readers.push(
            thread::Builder::new()
                .name("FFmpeg stdout".into())
                .spawn(move || stdout(pipe))?,
        );
        let pipe = child
            .process
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("FFmpeg no abrió stderr"))?;
        child.readers.push(
            thread::Builder::new()
                .name("FFmpeg stderr".into())
                .spawn(move || stderr(pipe))?,
        );
        Ok(())
    })();
    if let Err(error) = readers_started {
        outcome.error = Some(error.to_string());
        outcome.forced = options.graceful;
        let _ = child.process.kill();
        outcome.status = child.process.wait().ok();
    } else {
        supervise(
            &mut child.process,
            &options,
            stop,
            child.audio.as_ref(),
            &mut outcome,
        );
    }
    // Kill/wait has closed the producer ends of both pipes before joining readers.
    if !outcome.cancelled && outcome.error.is_none() {
        outcome.error = options.audio_monitor.as_ref().and_then(|monitor| {
            let monitor = monitor.lock().unwrap_or_else(|e| e.into_inner());
            monitor.error.clone().or_else(|| monitor.pc.error.clone())
        });
        if outcome.error.is_none() {
            outcome.error = child
                .audio
                .as_ref()
                .and_then(|audio| audio.error.try_recv().ok())
                .map(|error| format!("Audio del PC interrumpido: {error}"));
        }
    }
    if let Some(mut audio) = child.audio.take() {
        if let Some(error) = audio.finish() {
            outcome.error.get_or_insert(error);
        }
    } // Both audio threads joined before completion.
    for reader in child.readers.drain(..) {
        if reader.join().is_err() {
            outcome.error = Some("Falló un lector de FFmpeg".into());
        }
    }
    if !outcome.cancelled && outcome.error.is_none() {
        outcome.error = options
            .output_evidence
            .as_ref()
            .and_then(|e| e.lock().unwrap_or_else(|e| e.into_inner()).error.clone());
    }
    outcome
}

fn supervise(
    child: &mut Child,
    options: &ProcessOptions,
    stop: &AtomicBool,
    audio: Option<&Loopback>,
    outcome: &mut ProcessOutcome,
) {
    let started = Instant::now();
    let mut stopping = None;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                outcome.status = Some(status);
                break;
            }
            Ok(None) => {}
            Err(error) => {
                outcome.error = Some(error.to_string());
                outcome.forced = options.graceful;
                let _ = child.kill();
                outcome.status = child.wait().ok();
                break;
            }
        }
        if stopping.is_none() {
            outcome.cancelled = stop.load(Ordering::Acquire);
            if !outcome.cancelled {
                if let Some(error) = audio.and_then(|audio| audio.error.try_recv().ok()) {
                    outcome.error = Some(format!("Audio del PC interrumpido: {error}"));
                }
                if options
                    .runtime_limit
                    .is_some_and(|limit| started.elapsed() >= limit)
                {
                    outcome.error = Some("FFmpeg superó el tiempo máximo de consulta".into());
                }
            }
            if !outcome.cancelled && outcome.error.is_none() {
                outcome.error = options.audio_monitor.as_ref().and_then(|monitor| {
                    monitor
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .stalled(Instant::now())
                });
            }
            if !outcome.cancelled && outcome.error.is_none() {
                outcome.error = options.output_evidence.as_ref().and_then(|evidence| {
                    evidence
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .fault(Instant::now())
                });
            }
            if outcome.cancelled || outcome.error.is_some() {
                // Closing our input unblocks FFmpeg even while it is opening/reading WAV.
                if let Some(audio) = audio {
                    audio.request_stop();
                }
                if options.graceful {
                    let sent = child
                        .stdin
                        .take()
                        .is_some_and(|mut stdin| stdin.write_all(b"q\n").is_ok());
                    if sent {
                        stopping = Some(Instant::now());
                    } else {
                        outcome.forced = true;
                    }
                }
                if !options.graceful || outcome.forced {
                    let _ = child.kill();
                    outcome.status = child.wait().ok();
                    break;
                }
            }
        }
        if stopping.is_some_and(|time: Instant| time.elapsed() >= options.stop_timeout) {
            outcome.forced = true;
            let _ = child.kill();
            outcome.status = child.wait().ok();
            break;
        }
        thread::sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read},
        process::Stdio,
        sync::mpsc,
    };

    // The test executable doubles as a controlled child, without FFmpeg or devices.
    #[test]
    fn child_fixture() {
        let Ok(mode) = std::env::var("CAPTURE_LIFECYCLE_CHILD") else {
            return;
        };
        io::stderr().write_all(&vec![b'x'; 128 * 1024]).unwrap();
        io::stdout().write_all(b"READY\n").unwrap();
        io::stdout().flush().unwrap();
        match mode.as_str() {
            "graceful" => {
                let mut quit = [0; 2];
                io::stdin().read_exact(&mut quit).unwrap();
                assert_eq!(&quit, b"q\n");
            }
            "ignore" => loop {
                thread::sleep(Duration::from_millis(50));
            },
            "exit" => {}
            _ => panic!("Unknown fixture mode"),
        }
    }

    fn fixture(mode: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "ffmpeg_process::tests::child_fixture",
                "--nocapture",
            ])
            .env("CAPTURE_LIFECYCLE_CHILD", mode)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn spawn_fixture(
        manager: &ProcessManager,
        mode: &'static str,
        options: ProcessOptions,
    ) -> (
        ProcessHandle,
        mpsc::Receiver<()>,
        Arc<AtomicBool>,
        Arc<AtomicBool>,
    ) {
        let (ready, receiver) = mpsc::channel();
        let out_done = Arc::new(AtomicBool::new(false));
        let err_done = Arc::new(AtomicBool::new(false));
        let out = out_done.clone();
        let err = err_done.clone();
        let handle = manager
            .spawn(
                options,
                move || Ok((fixture(mode), None)),
                move |stdout| {
                    let mut reader = BufReader::new(stdout);
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap() == 0 {
                            break;
                        }
                        if line.trim() == "READY" {
                            let _ = ready.send(());
                        }
                    }
                    out.store(true, Ordering::Release);
                },
                move |mut stderr| {
                    let bytes = io::copy(&mut stderr, &mut io::sink()).unwrap();
                    assert!(bytes >= 128 * 1024);
                    err.store(true, Ordering::Release);
                },
            )
            .unwrap();
        (handle, receiver, out_done, err_done)
    }

    fn outcome(handle: &ProcessHandle) -> ProcessOutcome {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Ok(result) = handle.result.try_recv() {
                return result;
            }
            assert!(Instant::now() < deadline, "supervisor did not finish");
            thread::sleep(POLL);
        }
    }

    #[test]
    fn graceful_stop_reaps_child_and_joins_both_pipe_readers() {
        let manager = ProcessManager::default();
        let (handle, ready, out, err) =
            spawn_fixture(&manager, "graceful", ProcessOptions::new(true, None));
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        handle.stop();
        handle.stop(); // Repeated clicks must be idempotent.
        let result = outcome(&handle);
        assert!(result.status.unwrap().success());
        assert!(!result.forced);
        assert!(result.error.is_none());
        assert!(out.load(Ordering::Acquire) && err.load(Ordering::Acquire));
        assert!(manager.shutdown().is_empty());
    }

    #[test]
    fn unresponsive_capture_is_killed_after_timeout_and_reports_incomplete_file() {
        let manager = ProcessManager::default();
        let mut options = ProcessOptions::new(true, None);
        options.stop_timeout = Duration::from_millis(120);
        let (handle, ready, out, err) = spawn_fixture(&manager, "ignore", options);
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        let started = Instant::now();
        handle.stop();
        let result = outcome(&handle);
        assert!(result.forced);
        assert!(!result.status.unwrap().success());
        assert!(started.elapsed() < Duration::from_secs(3));
        assert!(out.load(Ordering::Acquire) && err.load(Ordering::Acquire));
        assert!(
            manager
                .shutdown()
                .iter()
                .any(|message| message.contains("incompleto"))
        );
    }

    #[test]
    fn natural_exit_collects_readers_before_publishing_completion() {
        let manager = ProcessManager::default();
        let (handle, _, out, err) =
            spawn_fixture(&manager, "exit", ProcessOptions::new(false, None));
        assert!(outcome(&handle).status.unwrap().success());
        assert!(out.load(Ordering::Acquire) && err.load(Ordering::Acquire));
        assert!(manager.shutdown().is_empty());
    }

    #[test]
    fn dropping_handle_requests_stop_without_abandoning_the_child() {
        let manager = ProcessManager::default();
        let (handle, ready, out, err) =
            spawn_fixture(&manager, "graceful", ProcessOptions::new(true, None));
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(handle);
        assert!(manager.shutdown().is_empty());
        assert!(out.load(Ordering::Acquire) && err.load(Ordering::Acquire));
    }

    #[test]
    fn dropping_root_manager_reaps_a_process_even_if_its_handle_is_still_alive() {
        let manager = ProcessManager::default();
        let (handle, ready, out, err) =
            spawn_fixture(&manager, "ignore", ProcessOptions::new(false, None));
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(manager);
        assert!(outcome(&handle).status.is_some());
        assert!(handle.completion().load(Ordering::Acquire));
        assert!(out.load(Ordering::Acquire) && err.load(Ordering::Acquire));
    }

    #[test]
    fn query_has_a_runtime_limit_even_without_user_stop() {
        let manager = ProcessManager::default();
        let mut options = ProcessOptions::new(false, None);
        options.runtime_limit = Some(Duration::from_millis(300));
        let (handle, _, _, _) = spawn_fixture(&manager, "ignore", options);
        let result = outcome(&handle);
        assert!(result.status.is_some());
        assert!(result.error.unwrap().contains("tiempo máximo"));
        assert!(!result.forced); // No recording container was at risk.
        manager.shutdown();
    }

    #[test]
    fn cancelled_queued_launch_preserves_the_predecessor_barrier() {
        let manager = ProcessManager::default();
        let gate = Arc::new(AtomicBool::new(false));
        let first = manager
            .spawn(
                ProcessOptions::new(false, Some(gate.clone())),
                || panic!("cancelled launch must never run"),
                |_| {},
                |_| {},
            )
            .unwrap();
        first.stop();
        let second = manager
            .spawn(
                ProcessOptions::new(false, Some(first.completion())),
                || panic!("cancelled launch must never run"),
                |_| {},
                |_| {},
            )
            .unwrap();
        second.stop();
        thread::sleep(Duration::from_millis(80));
        assert!(!first.completion().load(Ordering::Acquire));
        assert!(!second.completion().load(Ordering::Acquire));
        gate.store(true, Ordering::Release);
        assert!(outcome(&first).cancelled);
        assert!(outcome(&second).cancelled);
        manager.shutdown();
    }

    #[test]
    fn shutdown_rejects_late_launches() {
        let manager = ProcessManager::default();
        manager.shutdown();
        assert!(
            manager
                .spawn(
                    ProcessOptions::new(false, None),
                    || panic!("must not launch after shutdown"),
                    |_| {},
                    |_| {}
                )
                .is_err()
        );
    }

    #[test]
    fn failed_spawn_publishes_an_error_and_completes() {
        let manager = ProcessManager::default();
        let handle = manager
            .spawn(
                ProcessOptions::new(false, None),
                || Ok((Command::new("capture-test-no-such-ffmpeg-81097.exe"), None)),
                |_| {},
                |_| {},
            )
            .unwrap();
        let result = outcome(&handle);
        assert!(result.error.is_some());
        assert!(result.status.is_none());
        manager.shutdown();
    }

    #[test]
    fn concurrent_shutdown_callers_both_wait_for_cleanup() {
        let manager = Arc::new(ProcessManager::default());
        let (handle, ready, out, err) =
            spawn_fixture(&manager, "graceful", ProcessOptions::new(true, None));
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        let second_manager = manager.clone();
        let second_out = out.clone();
        let second_err = err.clone();
        let second = thread::spawn(move || {
            second_manager.shutdown();
            assert!(second_out.load(Ordering::Acquire) && second_err.load(Ordering::Acquire));
        });
        manager.shutdown();
        assert!(out.load(Ordering::Acquire) && err.load(Ordering::Acquire));
        second.join().unwrap();
        assert!(outcome(&handle).status.unwrap().success());
    }
}
