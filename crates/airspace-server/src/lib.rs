#![deny(unsafe_code)]
#![cfg(target_os = "linux")]

mod conn;
mod dispatch;
mod fds;
mod listen;

use std::fmt;
use std::io;
use std::path::PathBuf;

use airspace_engine::EngineError;

pub use dispatch::{Caller, EngineHandle};
pub use fds::{recv_with_fds, send_with_fds};
pub use listen::{Running, ServerConfig, socket_path, start};

#[derive(Debug)]
pub enum ServeError {
    Io {
        action: String,
        source: io::Error,
    },
    /// The socket directory belongs to another user, so its socket could be swapped under us.
    ForeignDirectory {
        path: PathBuf,
        owner: u32,
    },
    NotADirectory(PathBuf),
    /// Something other than a socket sits at the socket path; it is left in place.
    NotASocket(PathBuf),
    SocketInUse(PathBuf),
    Engine(EngineError),
    EngineStopped,
}

impl ServeError {
    pub(crate) fn io(action: impl Into<String>, source: io::Error) -> Self {
        Self::Io {
            action: action.into(),
            source,
        }
    }
}

impl fmt::Display for ServeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { action, source } => write!(f, "{action}: {source}"),
            Self::ForeignDirectory { path, owner } => write!(
                f,
                "socket directory {} is owned by uid {owner}, not this user",
                path.display()
            ),
            Self::NotADirectory(path) => {
                write!(f, "socket directory {} is not a directory", path.display())
            }
            Self::NotASocket(path) => {
                write!(f, "{} exists and is not a socket", path.display())
            }
            Self::SocketInUse(path) => write!(f, "another daemon answers on {}", path.display()),
            Self::Engine(error) => write!(f, "engine stopped: {error}"),
            Self::EngineStopped => f.write_str("engine thread stopped"),
        }
    }
}

impl std::error::Error for ServeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Engine(error) => Some(error),
            _ => None,
        }
    }
}
