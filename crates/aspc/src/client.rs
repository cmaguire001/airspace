use std::ffi::OsString;
use std::io::{self, BufReader, ErrorKind, IoSlice, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use airspace_proto::{
    ExitCode, MIN_PROTOCOL, Message, PROTOCOL, Request, Response, read_line, write_line,
};
use rustix::net::{
    AddressFamily, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketAddrUnix,
    SocketFlags, SocketType,
};

use crate::Failure;

pub const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn socket_path(explicit: Option<&Path>, get: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    if let Some(path) = explicit {
        return path.to_path_buf();
    }
    let set = |name| get(name).filter(|value| !value.is_empty());
    if let Some(path) = set("AIRSPACE_SOCKET") {
        return PathBuf::from(path);
    }
    let runtime = set("XDG_RUNTIME_DIR").map_or_else(
        || {
            let uid = std::fs::metadata("/proc/self").map_or(0, |metadata| metadata.uid());
            PathBuf::from(format!("/run/user/{uid}"))
        },
        PathBuf::from,
    );
    runtime.join("airspace/aspc.sock")
}

const EXCHANGE: Duration = Duration::from_secs(1);

pub struct DeadlineStream {
    stream: UnixStream,
    deadline: Option<Instant>,
    interruptible: bool,
}

impl DeadlineStream {
    pub fn connect(path: &Path, deadline: Instant) -> io::Result<Self> {
        // A Linux Unix socket with a full listen queue would block a normal connect.
        let socket = rustix::net::socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
            None,
        )?;
        rustix::net::connect(&socket, &SocketAddrUnix::new(path)?)?;
        let stream = UnixStream::from(socket);
        stream.set_nonblocking(false)?;
        Ok(Self {
            stream,
            deadline: Some(deadline),
            interruptible: false,
        })
    }

    fn remaining(&self) -> io::Result<Option<Duration>> {
        let Some(deadline) = self.deadline else {
            return Ok(None);
        };
        deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .map(Some)
            .ok_or_else(|| ErrorKind::TimedOut.into())
    }
}

impl Read for DeadlineStream {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        loop {
            let mut timeout = self.remaining()?;
            if self.interruptible {
                if crate::interrupt::pending().is_some() {
                    return Err(io::Error::other("interrupted"));
                }
                let poll = Duration::from_millis(50);
                timeout = Some(timeout.unwrap_or(poll).min(poll));
            }
            self.stream.set_read_timeout(timeout)?;
            match self.stream.read(bytes) {
                Err(error)
                    if self.interruptible
                        && matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                result => return result,
            }
        }
    }
}

impl Write for DeadlineStream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(self.remaining()?)?;
        self.stream.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

pub struct Conn {
    reader: BufReader<DeadlineStream>,
    pub server_version: String,
    pub pid: u32,
}

pub enum Connect {
    Ready(Conn),
    Unreachable,
}

/// Connects and completes the hello exchange; a protocol range that excludes this client
/// is a version-skew failure, any other refusal counts as no daemon.
pub fn connect(path: &Path) -> Result<Connect, Failure> {
    connect_until(path, Instant::now() + EXCHANGE, true)
}

fn connect_until(path: &Path, deadline: Instant, interruptible: bool) -> Result<Connect, Failure> {
    let Ok(mut stream) = DeadlineStream::connect(path, deadline) else {
        return Ok(Connect::Unreachable);
    };
    stream.interruptible = interruptible;
    let mut conn = Conn {
        reader: BufReader::new(stream),
        server_version: String::new(),
        pid: 0,
    };
    let hello = Message::Request(Request::Hello {
        proto: PROTOCOL,
        client: "aspc".into(),
        client_version: CLIENT_VERSION.into(),
    });
    if write_line(conn.reader.get_mut(), &hello).is_err() {
        return Ok(Connect::Unreachable);
    }
    match conn.recv() {
        Ok(Some(Message::Response(Response::Hello {
            proto,
            min_proto,
            server_version,
            pid,
        }))) => {
            if !(min_proto..=proto).contains(&PROTOCOL) {
                return Err(skew(&format!(
                    "daemon speaks protocol {min_proto}..={proto}; aspc speaks {PROTOCOL}"
                )));
            }
            conn.server_version = server_version;
            conn.pid = pid;
            Ok(Connect::Ready(conn))
        }
        Ok(Some(Message::Response(Response::Error { code, message })))
            if code == "version_skew" =>
        {
            Err(skew(&message))
        }
        _ => Ok(Connect::Unreachable),
    }
}

fn skew(message: &str) -> Failure {
    Failure::new(
        ExitCode::VersionSkew,
        format!("{message} (client protocol {MIN_PROTOCOL}..={PROTOCOL})"),
    )
}

impl Conn {
    pub fn warn_version(&self) {
        if self.server_version != CLIENT_VERSION {
            eprintln!(
                "aspc: daemon version {} differs from client version {CLIENT_VERSION}",
                self.server_version
            );
        }
    }

    pub fn send(&mut self, message: &Message) -> io::Result<()> {
        self.reader.get_mut().deadline = Some(Instant::now() + EXCHANGE);
        write_line(self.reader.get_mut(), message)
    }

    /// Sends one request with the three descriptors attached to the same `sendmsg`, as the
    /// server reads them from the message that carries the request's first byte.
    pub fn send_with_stdio(
        &mut self,
        message: &Message,
        stdio: [BorrowedFd<'_>; 3],
    ) -> io::Result<()> {
        let mut line = Vec::new();
        write_line(&mut line, message)?;
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(3))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !control.push(SendAncillaryMessage::ScmRights(&stdio)) {
            return Err(io::Error::other("descriptor buffer too small"));
        }
        let socket = self.reader.get_mut();
        socket.deadline = Some(Instant::now() + EXCHANGE);
        let sent = loop {
            socket.stream.set_write_timeout(socket.remaining()?)?;
            match rustix::net::sendmsg(
                socket.stream.as_fd(),
                &[IoSlice::new(&line)],
                &mut control,
                SendFlags::NOSIGNAL,
            ) {
                Ok(sent) => break sent,
                Err(rustix::io::Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        };
        socket.write_all(&line[sent..])
    }

    pub fn recv_event(&mut self, accepted: bool, observer: bool) -> io::Result<Option<Message>> {
        let socket = self.reader.get_mut();
        if accepted {
            socket.deadline = None;
        }
        socket.interruptible = accepted || observer;
        self.recv()
    }

    pub fn cancelled_gate(&mut self) -> Option<airspace_proto::GateResult> {
        let socket = self.reader.get_mut();
        socket.deadline = Some(Instant::now() + EXCHANGE);
        socket.interruptible = false;
        while let Ok(Some(message)) = self.recv() {
            if let Message::Response(Response::GateFinished { result, .. }) = message {
                return Some(*result);
            }
        }
        None
    }

    fn recv(&mut self) -> io::Result<Option<Message>> {
        read_line(&mut self.reader)
    }
}

/// Sends one non-streaming request and returns its single reply.
pub fn round_trip(conn: &mut Conn, request: Request) -> Result<Response, Failure> {
    conn.reader.get_mut().deadline = Some(Instant::now() + EXCHANGE);
    exchange(conn, request)
}

fn exchange(conn: &mut Conn, request: Request) -> Result<Response, Failure> {
    write_line(conn.reader.get_mut(), &Message::Request(request)).map_err(|error| lost(&error))?;
    match conn.recv() {
        Ok(Some(Message::Response(response))) => Ok(response),
        Ok(Some(Message::Request(_))) => Err(Failure::new(
            ExitCode::Internal,
            "daemon sent a request instead of a reply",
        )),
        Ok(None) => Err(Failure::new(
            ExitCode::DaemonUnreachable,
            "daemon closed the connection without a reply",
        )),
        Err(error) => Err(lost(&error)),
    }
}

pub fn lost(error: &io::Error) -> Failure {
    Failure::new(
        ExitCode::DaemonUnreachable,
        format!("daemon connection: {error}"),
    )
}

pub fn error_failure(code: &str, message: &str) -> Failure {
    Failure::new(ExitCode::for_error_code(code), message.to_owned())
}

/// Turns an `error` reply into a failure; every other reply passes through.
pub fn check(response: Response) -> Result<Response, Failure> {
    match response {
        Response::Error { code, message } => Err(error_failure(&code, &message)),
        other => Ok(other),
    }
}

pub fn cancel(path: &Path, id: &str, grace: Duration) -> Result<(), Failure> {
    let started = Instant::now();
    loop {
        let budget = if grace.is_zero() {
            EXCHANGE
        } else {
            grace.saturating_sub(started.elapsed()).min(EXCHANGE)
        };
        let deadline = Instant::now() + budget;
        if let Connect::Ready(mut conn) = connect_until(path, deadline, false)? {
            match exchange(&mut conn, Request::Cancel { id: id.into() }) {
                Ok(Response::Applied { .. }) => return Ok(()),
                Ok(Response::Error { code, message }) if code != "unknown_id" => {
                    return Err(error_failure(&code, &message));
                }
                _ => {}
            }
        }
        let remaining = grace.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err(Failure::new(
                ExitCode::DaemonUnreachable,
                "daemon did not confirm cancellation within client_grace",
            ));
        }
        std::thread::sleep(remaining.min(Duration::from_millis(100)));
    }
}

/// Reconnects and re-attaches to `id` after the daemon dropped a streaming connection,
/// retrying for at most `grace`.
pub fn reattach(
    path: &Path,
    id: &str,
    grace: Duration,
    stdio: Option<[BorrowedFd<'_>; 3]>,
) -> Result<Conn, Failure> {
    let started = Instant::now();
    loop {
        crate::interrupt::check()?;
        if let Connect::Ready(mut conn) = connect(path)? {
            crate::interrupt::check()?;
            let message = Message::Request(Request::Attach { id: id.to_owned() });
            let sent = match stdio {
                Some(stdio) => conn.send_with_stdio(&message, stdio),
                None => conn.send(&message),
            };
            if sent.is_ok() {
                return Ok(conn);
            }
        }
        if crate::interrupt::pending().is_some() || started.elapsed() >= grace {
            return Err(Failure::new(
                ExitCode::DaemonUnreachable,
                format!("lost the daemon while following {id}; reattach with `aspc attach {id}`"),
            ));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

pub fn is_disconnect(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::ConnectionReset
            | ErrorKind::BrokenPipe
            | ErrorKind::ConnectionAborted
            | ErrorKind::UnexpectedEof
    )
}
