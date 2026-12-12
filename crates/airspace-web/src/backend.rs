use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use airspace_proto::{Message, Response};
use airspace_server::{Caller, EngineHandle, ServeError};

pub trait Backend: Send + Sync + 'static {
    fn dispatch(&self, caller: Caller, request: Message) -> Result<Receiver<Message>, ServeError>;
}

impl Backend for EngineHandle {
    fn dispatch(&self, caller: Caller, request: Message) -> Result<Receiver<Message>, ServeError> {
        EngineHandle::dispatch(self, caller, request)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum QueryError {
    Unavailable,
    Timeout,
    Refused { code: String, message: String },
}

pub fn query(backend: &Arc<dyn Backend>, request: Message) -> Result<Message, QueryError> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let backend = Arc::clone(backend);
    let (send, dispatched) = mpsc::channel();
    thread::Builder::new()
        .name("airspace-http-dispatch".into())
        .spawn(move || {
            let _ = send.send(backend.dispatch(Caller::Remote { token: None }, request));
        })
        .map_err(|_| QueryError::Unavailable)?;

    let reply = receive(&dispatched, deadline)?.map_err(|_| QueryError::Unavailable)?;
    match receive(&reply, deadline)? {
        Message::Response(Response::Error { code, message }) => {
            Err(QueryError::Refused { code, message })
        }
        message => Ok(message),
    }
}

fn receive<T>(receiver: &Receiver<T>, deadline: Instant) -> Result<T, QueryError> {
    match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(message) => Ok(message),
        Err(RecvTimeoutError::Timeout) => Err(QueryError::Timeout),
        Err(RecvTimeoutError::Disconnected) => Err(QueryError::Unavailable),
    }
}
