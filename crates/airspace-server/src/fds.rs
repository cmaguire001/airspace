use std::io::{self, ErrorKind, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{BorrowedFd, OwnedFd};

use rustix::io::Errno;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};

const STDIO_FDS: usize = 3;

/// Sends `bytes` with exactly three descriptors (stdin, stdout, stderr) attached to the same
/// `sendmsg`; returns how many bytes that call sent.
pub fn send_with_fds(
    socket: BorrowedFd<'_>,
    bytes: &[u8],
    fds: &[BorrowedFd<'_>],
) -> io::Result<usize> {
    if fds.len() != STDIO_FDS || bytes.is_empty() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "descriptors travel as exactly three beside at least one byte",
        ));
    }
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(STDIO_FDS))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !control.push(SendAncillaryMessage::ScmRights(fds)) {
        return Err(io::Error::other("descriptor buffer too small"));
    }
    loop {
        match sendmsg(
            socket,
            &[IoSlice::new(bytes)],
            &mut control,
            SendFlags::NOSIGNAL,
        ) {
            Err(Errno::INTR) => {}
            result => return result.map_err(io::Error::from),
        }
    }
}

/// Reads into `buf`, returning the byte count and the descriptors that arrived with them.
/// Any count other than none or three is refused and every received descriptor is closed.
pub fn recv_with_fds(
    socket: BorrowedFd<'_>,
    buf: &mut [u8],
) -> io::Result<(usize, Option<[OwnedFd; 3]>)> {
    // One slot of slack lets a four-descriptor set be refused by its count; larger sets set CTRUNC.
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(STDIO_FDS + 1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let received = loop {
        match recvmsg(
            socket,
            &mut [IoSliceMut::new(buf)],
            &mut control,
            RecvFlags::CMSG_CLOEXEC,
        ) {
            Err(Errno::INTR) => {}
            result => break result?,
        }
    };
    let mut fds = Vec::new();
    for message in control.drain() {
        if let RecvAncillaryMessage::ScmRights(rights) = message {
            fds.extend(rights);
        }
    }
    if received.flags.contains(ReturnFlags::CTRUNC) {
        return Err(refused("descriptor set was truncated"));
    }
    match <[OwnedFd; STDIO_FDS]>::try_from(fds) {
        Ok(fds) => Ok((received.bytes, Some(fds))),
        Err(fds) if fds.is_empty() => Ok((received.bytes, None)),
        Err(_) => Err(refused("expected exactly three descriptors")),
    }
}

fn refused(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}
