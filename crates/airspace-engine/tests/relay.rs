mod sim_support;

use std::ffi::{c_char, c_int, c_void};
use std::fs::{self, File};
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use airspace_engine::{Engine, Stdio};
use airspace_host::fake::FakeSpawner;
use airspace_host::{ExitRecord, HostError, JobStdio, Signal, SpawnRequest, Spawned, Spawner};
use airspace_model::RequestId;
use airspace_proto::{Message, Outcome, Response};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::pipe::pipe;
use sim_support::Sim;

const TIMEOUT: Duration = Duration::from_secs(2);

struct RunPipes {
    spawner: Arc<FakeSpawner>,
    job: Mutex<Option<Stdio>>,
    polled: Option<Sender<()>>,
}

impl Spawner for RunPipes {
    fn spawn(&self, request: SpawnRequest) -> Result<Spawned, HostError> {
        if let JobStdio::Handed {
            stdin,
            stdout,
            stderr,
        } = &request.stdio
        {
            self.job.lock().unwrap().replace([
                stdin.try_clone().unwrap(),
                stdout.try_clone().unwrap(),
                stderr.try_clone().unwrap(),
            ]);
        }
        self.spawner.spawn(request)
    }

    fn signal_session(&self, sid: u32, signal: Signal) -> Result<usize, HostError> {
        self.spawner.signal_session(sid, signal)
    }

    fn read_exit(&self, path: &Path) -> Result<Option<ExitRecord>, HostError> {
        if let Some(polled) = &self.polled {
            let _ = polled.send(());
        }
        self.spawner.read_exit(path)
    }
}

impl RunPipes {
    fn launch(
        sim: &Sim,
        client: Stdio,
        polled: Option<Sender<()>>,
    ) -> (Engine, RequestId, [File; 3]) {
        let spawner = Arc::new(Self {
            spawner: sim.spawner.clone(),
            job: Mutex::new(None),
            polled,
        });
        let mut engine = sim.open_with_spawner(spawner.clone()).unwrap();
        let id = engine
            .submit_run(sim.run(1, 1, false, true), client)
            .unwrap();
        sim.tick(&mut engine, 1);
        let pipes = spawner.job.lock().unwrap().take().unwrap().map(File::from);
        (engine, id, pipes)
    }
}

#[test]
fn backpressured_terminal_does_not_hold_up_admission() {
    let sim = Sim::new("", None);
    let (mut terminal, slave) = terminal_pair();
    let mut slave = File::from(slave);
    assert!(fill_output(&mut slave) >= 4096);
    let mut room = [0; 1024];
    terminal.read_exact(&mut room).unwrap();
    assert!(
        ready(&slave, PollFlags::OUT),
        "terminal must report writable"
    );
    set_nonblocking(&slave, false);

    let [input, _, error] = sim.stdio();
    let (mut engine, _, [_job_in, mut job_out, _job_err]) =
        RunPipes::launch(&sim, [input, slave.into(), error], None);
    let (next, _events) = sim.submit_run(&mut engine, 1, 1);
    // Terminal newline expansion makes the write exceed the space left in the output queue.
    job_out.write_all(&[b'\n'; 4096]).unwrap();

    let (done, tick) = mpsc::channel();
    let worker = thread::spawn(move || {
        engine.tick().unwrap();
        done.send(engine.status().running).unwrap();
    });
    let running = tick.recv_timeout(TIMEOUT);
    // Closing the master releases a blocked writer so a regression cannot hang the suite.
    drop(terminal);
    worker.join().unwrap();
    let running = running.expect("engine tick blocked on a client's terminal");
    assert!(running.iter().any(|job| job.id == next.as_str()));
}

#[test]
fn run_loop_relays_new_input_and_output_before_the_next_sample() {
    let sim = Sim::new(
        "[memory]\nsample_interval = '10s'\nidle_sample_interval = '10s'\n",
        None,
    );
    let (client_in, input_writer) = pipe().unwrap();
    let (client_out, output_writer) = pipe().unwrap();
    let [_, _, error] = sim.stdio();
    let (notify, polled) = mpsc::channel();
    let (mut engine, _, [mut job_in, mut job_out, _job_err]) =
        RunPipes::launch(&sim, [client_in, output_writer, error], Some(notify));
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let worker = thread::spawn(move || engine.run_loop(&stopping));

    let first_poll = polled.recv_timeout(TIMEOUT);
    let mut got_input = false;
    let mut got_output = false;
    let mut output = File::from(client_out);
    if first_poll.is_ok() {
        // Both descriptors become ready after the loop has already polled the running job.
        File::from(input_writer).write_all(b"i").unwrap();
        job_out.write_all(b"o").unwrap();
        got_input = ready(&job_in, PollFlags::IN);
        got_output = ready(&output, PollFlags::IN);
    }
    stop.store(true, Ordering::Release);
    worker.thread().unpark();
    worker.join().unwrap().unwrap();

    first_poll.expect("engine loop did not poll the running job");
    assert_eq!(
        (got_input, got_output),
        (true, true),
        "stdin and stdout must both move before the next host sample"
    );
    let mut byte = [0];
    job_in.read_exact(&mut byte).unwrap();
    assert_eq!(&byte, b"i");
    output.read_exact(&mut byte).unwrap();
    assert_eq!(&byte, b"o");
}

#[test]
fn run_finished_preserves_pending_output_and_reattach_replay() {
    let sim = Sim::new("", None);
    let original = sim.dir.path().join("original-stdout");
    let [input, _, error] = sim.stdio();
    let (mut engine, id, [_job_in, mut job_out, mut job_err]) = RunPipes::launch(
        &sim,
        [input, File::create(&original).unwrap().into(), error],
        None,
    );
    let block = [b'h'; 4096];
    let history = block.repeat(8);
    for _ in 0..8 {
        assert!(ready(&job_out, PollFlags::OUT), "job output pipe stalled");
        job_out.write_all(&block).unwrap();
        sim.tick(&mut engine, 1);
    }
    let history_len = u64::try_from(history.len()).unwrap();
    let deadline = Instant::now() + TIMEOUT;
    while fs::metadata(&original).unwrap().len() < history_len {
        assert!(
            Instant::now() < deadline,
            "history did not reach the first client"
        );
        sim.tick(&mut engine, 1);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(fs::read(original).unwrap(), history);
    engine.detach(id.clone()).unwrap();

    let replay = sim.dir.path().join("replay");
    let (reader, writer) = pipe().unwrap();
    let mut writer = File::from(writer);
    let filler_len = fill_output(&mut writer);
    set_nonblocking(&writer, false);
    let [input, _, _] = sim.stdio();
    let events = engine
        .attach(
            id,
            Some([input, File::create(&replay).unwrap().into(), writer.into()]),
        )
        .unwrap();

    job_out.write_all(b"stdout tail").unwrap();
    job_err.write_all(b"stderr tail").unwrap();
    drop((job_out, job_err));
    sim.finish(sim.spawner.spawns()[0].pid, 0);
    sim.tick(&mut engine, 1);

    let mut reader = File::from(reader);
    let mut filler = vec![0; filler_len];
    reader.read_exact(&mut filler).unwrap();
    assert_eq!(filler, vec![b'x'; filler_len]);
    set_nonblocking(&reader, true);
    let deadline = Instant::now() + TIMEOUT;
    let mut stderr = Vec::new();
    let result = loop {
        let result = events.try_iter().find_map(|message| match message {
            Message::Response(Response::RunFinished {
                outcome, exit_code, ..
            }) => Some((outcome, exit_code)),
            _ => None,
        });
        match reader.read_to_end(&mut stderr) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => panic!("reading client stderr: {error}"),
        }
        if let Some(result) = result {
            break result;
        }
        assert!(
            Instant::now() < deadline,
            "run did not finish after draining"
        );
        sim.tick(&mut engine, 1);
        thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(result, (Outcome::Passed, 0));
    let mut expected_stdout = history;
    expected_stdout.extend_from_slice(b"stdout tail");
    let stdout = fs::read(replay).unwrap();
    assert_eq!(
        (stdout.len(), stderr.len()),
        (expected_stdout.len(), b"stderr tail".len()),
        "finishing discarded stdout replay or buffered stderr"
    );
    assert_eq!(stdout, expected_stdout);
    assert_eq!(stderr, b"stderr tail");
}

fn set_nonblocking(fd: &impl AsFd, enabled: bool) {
    let mut flags = fcntl_getfl(fd).unwrap();
    flags.set(OFlags::NONBLOCK, enabled);
    fcntl_setfl(fd, flags).unwrap();
}

fn fill_output(writer: &mut File) -> usize {
    set_nonblocking(writer, true);
    let mut written = 0;
    loop {
        match writer.write(&[b'x'; 4096]) {
            Ok(n) => written += n,
            Err(error) if error.kind() == ErrorKind::WouldBlock => return written,
            Err(error) => panic!("filling client output: {error}"),
        }
    }
}

fn ready(fd: &impl AsFd, events: PollFlags) -> bool {
    let mut fds = [PollFd::new(fd, events)];
    let timeout = Timespec {
        tv_sec: TIMEOUT.as_secs().try_into().unwrap(),
        tv_nsec: 0,
    };
    poll(&mut fds, Some(&timeout)).unwrap();
    fds[0].revents().contains(events)
}

fn terminal_pair() -> (File, OwnedFd) {
    #[link(name = "util")]
    unsafe extern "C" {
        fn openpty(
            master: *mut c_int,
            slave: *mut c_int,
            name: *mut c_char,
            termios: *const c_void,
            winsize: *const c_void,
        ) -> c_int;
    }

    let mut master = -1;
    let mut slave = -1;
    // SAFETY: The outputs are writable and a successful call transfers both descriptors.
    let (master, slave) = unsafe {
        assert_eq!(
            openpty(
                &raw mut master,
                &raw mut slave,
                ptr::null_mut(),
                ptr::null(),
                ptr::null()
            ),
            0,
            "opening the test PTY: {}",
            std::io::Error::last_os_error()
        );
        (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave))
    };
    for fd in [&master, &slave] {
        fcntl_setfd(fd, FdFlags::CLOEXEC).unwrap();
    }
    (File::from(master), slave)
}
