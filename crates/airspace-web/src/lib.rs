#![deny(unsafe_code)]
#![cfg(target_os = "linux")]

mod api;
mod assets;
mod auth;
pub mod backend;
mod events;
pub mod html;
#[path = "http.rs"]
mod http_message;
pub mod pages;
mod routes;
mod server;

pub mod http {
    use std::net::TcpStream;
    use std::ops::Deref;

    pub use crate::http_message::{HttpError, Limits, Request, Response};

    #[derive(Debug)]
    pub struct IncomingRequest {
        pub(crate) request: Request,
        pub(crate) event_peer: Option<TcpStream>,
    }

    impl Deref for IncomingRequest {
        type Target = Request;

        fn deref(&self) -> &Request {
            &self.request
        }
    }

    impl From<IncomingRequest> for Request {
        fn from(incoming: IncomingRequest) -> Self {
            incoming.request
        }
    }

    pub fn read_request(
        stream: &mut TcpStream,
        limits: &Limits,
    ) -> Result<IncomingRequest, HttpError> {
        let request = crate::http_message::read_request(stream, limits)?;
        let event_peer = if request.method == "GET" && request.path == "/events" {
            stream.try_clone().ok()
        } else {
            None
        };
        Ok(IncomingRequest {
            request,
            event_peer,
        })
    }
}

pub use backend::{Backend, QueryError, query};
pub use server::{WebConfig, WebError, WebRunning, serve};
