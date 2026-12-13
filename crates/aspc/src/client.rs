use std::ffi::OsString;
use std::io::{self, BufReader, ErrorKind, IoSlice, Write as _};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use airspace_proto::{
    ExitCode, MIN_PROTOCOL, Message, PROTOCOL, Request, Response, read_line, write_line,
};
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags};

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

struct Reader {
    stream: UnixStream,
    interruptible: bool,
}

impl io::Read for Reader {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if !self.interruptible {
            return self.stream.read(bytes);
        }
        loop {
            if crate::interrupt::pending().is_some() {
                return Err(io::Error::other("interrupted"));
            }
            let timeout = rustix::event::Timespec {
                tv_sec: 0,
                tv_nsec: 50_000_000,
            };
            let mut fds = [rustix::event::PollFd::new(
                &self.stream,
                rustix::event::PollFlags::IN,
            )];
            match rustix::event::poll(&mut fds, Some(&timeout)) {
                Ok(0) | Err(rustix::io::Errno::INTR) => {}
                Ok(_) => break,
                Err(error) => return Err(error.into()),
            }
        }
        self.stream.read(bytes)
    }
}

pub struct Conn {
    stream: UnixStream,
    reader: BufReader<Reader>,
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
    let Ok(stream) = UnixStream::connect(path) else {
        return Ok(Connect::Unreachable);
    };
    let reader = match stream.try_clone() {
        Ok(stream) => BufReader::new(Reader {
            stream,
            interruptible: false,
        }),
        Err(_) => return Ok(Connect::Unreachable),
    };
    let mut conn = Conn {
        stream,
        reader,
        server_version: String::new(),
        pid: 0,
    };
    let hello = Message::Request(Request::Hello {
        proto: PROTOCOL,
        client: "aspc".into(),
        client_version: CLIENT_VERSION.into(),
    });
    if conn.send(&hello).is_err() {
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
        write_line(&mut self.stream, message)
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
        let sent = loop {
            match rustix::net::sendmsg(
                self.stream.as_fd(),
                &[IoSlice::new(&line)],
                &mut control,
                SendFlags::NOSIGNAL,
            ) {
                Ok(sent) => break sent,
                Err(rustix::io::Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        };
        self.stream.write_all(&line[sent..])
    }

    pub fn recv_event(&mut self, interruptible: bool) -> io::Result<Option<Message>> {
        self.reader.get_mut().interruptible = interruptible;
        self.recv()
    }

    pub fn recv(&mut self) -> io::Result<Option<Message>> {
        read_line(&mut self.reader)
    }
}

/// Sends one non-streaming request and returns its single reply.
pub fn round_trip(conn: &mut Conn, request: Request) -> Result<Response, Failure> {
    conn.send(&Message::Request(request))
        .map_err(|error| lost(&error))?;
    match conn.recv() {
        Ok(Some(Message::Response(response))) => Ok(response),
        Ok(Some(Message::Request(_))) => Err(Failure::new(
            ExitCode::Internal,
            "daemon sent a request instead of a reply",
        )),
        Ok(None) => Err(Failure::new(
            ExitCode::Internal,
            "daemon closed the connection without a reply",
        )),
        Err(error) => Err(lost(&error)),
    }
}

fn lost(error: &io::Error) -> Failure {
    Failure::new(ExitCode::Internal, format!("daemon connection: {error}"))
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
        if let Connect::Ready(mut conn) = connect(path)? {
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
