use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use airspace_proto::{
    MAX_LINE_BYTES, Message, Request, Response, read_line, server_hello, write_line,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::{SendFlags, send, sockopt::socket_peercred};

use crate::dispatch::{Caller, EngineHandle, error_message};
use crate::fds::recv_with_fds;

// Bounds how long a silent peer can hold a connection thread before its request arrives.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const HANGUP_CHECK: Duration = Duration::from_millis(50);
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

struct Conn {
    stream: UnixStream,
    pending: Vec<u8>,
    fds: Option<[OwnedFd; 3]>,
}

pub(crate) fn serve(stream: UnixStream, handle: &EngineHandle, peer_uid: u32) {
    let mut conn = Conn {
        stream,
        pending: Vec::new(),
        fds: None,
    };
    if !socket_peercred(&conn.stream).is_ok_and(|cred| cred.uid.as_raw() == peer_uid) {
        let _ = conn.send(&error_message(
            "forbidden",
            "peer uid differs from the daemon's",
        ));
        return;
    }
    if conn.stream.set_read_timeout(Some(REQUEST_TIMEOUT)).is_err() {
        return;
    }
    let Some(hello) = conn.read_or_refuse() else {
        return;
    };
    let Message::Request(Request::Hello { proto, .. }) = hello else {
        let _ = conn.send(&error_message("bad_request", "expected hello"));
        return;
    };
    let reply = server_hello(proto, SERVER_VERSION, std::process::id());
    let skew = matches!(reply, Message::Response(Response::Error { .. }));
    if conn.send(&reply).is_err() || skew {
        return;
    }
    let Some(request) = conn.read_or_refuse() else {
        return;
    };
    let submission =
        matches!(&request, Message::Request(request) if request.submission_token().is_some());
    let dispatched = match handle.dispatch_with(Caller::Local, request, conn.fds.take()) {
        Ok(dispatched) => dispatched,
        Err(error) => {
            let _ = conn.send(&error_message(
                if submission {
                    "outcome_unknown"
                } else {
                    "internal"
                },
                error.to_string(),
            ));
            return;
        }
    };
    let finished = conn.stream_events(&dispatched.events);
    if let Some(attachment) = dispatched.attachment {
        if finished {
            handle.done(attachment);
        } else {
            handle.detach(attachment);
        }
    }
}

impl Conn {
    fn read_or_refuse(&mut self) -> Option<Message> {
        match self.read_message() {
            Ok(message) => message,
            Err(error) if error.kind() == ErrorKind::InvalidData => {
                let _ = self.send(&error_message("bad_request", error.to_string()));
                None
            }
            Err(_) => None,
        }
    }

    fn read_message(&mut self) -> io::Result<Option<Message>> {
        loop {
            if let Some(end) = self.pending.iter().position(|&byte| byte == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=end).collect();
                return read_line(&mut line.as_slice());
            }
            if self.pending.len() >= MAX_LINE_BYTES {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "message exceeds the 1 MiB line limit",
                ));
            }
            let mut chunk = [0; 16 * 1024];
            let (read, fds) = recv_with_fds(self.stream.as_fd(), &mut chunk)?;
            if let Some(fds) = fds {
                if self.fds.is_some() {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "a connection carries one set of descriptors",
                    ));
                }
                self.fds = Some(fds);
            }
            if read == 0 {
                return if self.pending.is_empty() {
                    Ok(None)
                } else {
                    Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "unterminated message",
                    ))
                };
            }
            self.pending.extend_from_slice(&chunk[..read]);
        }
    }

    // True when the stream ended with its terminal or single reply, false when the client left.
    fn stream_events(&mut self, events: &Receiver<Message>) -> bool {
        loop {
            match events.recv_timeout(HANGUP_CHECK) {
                Ok(message) => {
                    let terminal = matches!(
                        message,
                        Message::Response(
                            Response::RunFinished { .. }
                                | Response::GateFinished { .. }
                                | Response::Error { .. }
                        )
                    );
                    if self.send(&message).is_err() {
                        return false;
                    }
                    if terminal {
                        return true;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if self.hung_up() {
                        return false;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return true,
            }
        }
    }

    // Only a full close counts: a client that shut down its writing half still reads events.
    fn hung_up(&self) -> bool {
        let mut fds = [PollFd::new(&self.stream, PollFlags::empty())];
        let now = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        poll(&mut fds, Some(&now)).is_ok()
            && fds[0].revents().intersects(PollFlags::HUP | PollFlags::ERR)
    }

    fn send(&mut self, message: &Message) -> io::Result<()> {
        let mut line = Vec::new();
        write_line(&mut line, message)?;
        let mut rest = line.as_slice();
        while !rest.is_empty() {
            match send(&self.stream, rest, SendFlags::NOSIGNAL) {
                Ok(sent) => rest = &rest[sent..],
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}
