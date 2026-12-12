use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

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

pub fn query(backend: &dyn Backend, request: Message) -> Result<Message, QueryError> {
    let reply = backend
        .dispatch(Caller::Remote { token: None }, request)
        .map_err(|_| QueryError::Unavailable)?;
    match reply.recv_timeout(Duration::from_secs(5)) {
        Ok(Message::Response(Response::Error { code, message })) => {
            Err(QueryError::Refused { code, message })
        }
        Ok(message) => Ok(message),
        Err(RecvTimeoutError::Timeout) => Err(QueryError::Timeout),
        Err(RecvTimeoutError::Disconnected) => Err(QueryError::Unavailable),
    }
}
