use std::fmt;
use std::io;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use crate::backend::Backend;
use crate::http::{Limits, Response, read_request};
use crate::pages::Reach;
use crate::routes::route;

pub struct WebConfig {
    pub listen: SocketAddr,
    pub lan: Option<SocketAddr>,
    pub config_path: PathBuf,
    pub zone: jiff::tz::TimeZone,
}

#[derive(Debug)]
pub struct WebRunning {
    pub bound: Vec<SocketAddr>,
}

#[derive(Debug)]
pub enum WebError {
    Bind { addr: SocketAddr, source: io::Error },
}

impl fmt::Display for WebError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bind { addr, source } => write!(formatter, "bind dashboard on {addr}: {source}"),
        }
    }
}

impl std::error::Error for WebError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Bind { source, .. } => Some(source),
        }
    }
}

struct Server<B> {
    backend: B,
    config: WebConfig,
    reach: Reach,
    limits: Limits,
    connections: AtomicUsize,
}

pub fn serve(config: WebConfig, backend: impl Backend) -> Result<WebRunning, WebError> {
    let mut listeners = Vec::new();
    let mut bound = Vec::new();
    for addr in std::iter::once(config.listen).chain(config.lan) {
        let bind_error = |source| WebError::Bind { addr, source };
        let listener = TcpListener::bind(addr).map_err(bind_error)?;
        bound.push(listener.local_addr().map_err(bind_error)?);
        listeners.push(listener);
    }

    let server = Arc::new(Server {
        backend,
        reach: Reach {
            bound: bound.clone(),
            lan_on: config.lan.is_some(),
        },
        config,
        limits: Limits::default(),
        connections: AtomicUsize::new(0),
    });
    for listener in listeners {
        let server = server.clone();
        thread::spawn(move || accept_loop(&listener, &server));
    }
    Ok(WebRunning { bound })
}

struct Connection<B>(Arc<Server<B>>);

impl<B> Drop for Connection<B> {
    fn drop(&mut self) {
        self.0.connections.fetch_sub(1, Ordering::Relaxed);
    }
}

fn accept_loop<B: Backend>(listener: &TcpListener, server: &Arc<Server<B>>) {
    for result in listener.incoming() {
        let mut stream = match result {
            Ok(stream) => stream,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                ) =>
            {
                continue;
            }
            Err(_) => break,
        };
        if stream
            .set_write_timeout(Some(server.limits.write_timeout))
            .is_err()
        {
            continue;
        }

        #[allow(
            deprecated,
            reason = "try_update requires newer Rust than the workspace minimum"
        )]
        let admission =
            server
                .connections
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                    (count < server.limits.connections).then_some(count + 1)
                });
        if admission.is_err() {
            let _ = Response::text(503, "Too many open connections").write_to(&mut stream);
            let _ = stream.shutdown(Shutdown::Write);
            continue;
        }

        let connection = Connection(server.clone());
        let _ = thread::Builder::new()
            .name("airspace-http".into())
            .spawn(move || {
                let server = &connection.0;
                handle(stream, server);
            });
    }
}

fn handle(mut stream: TcpStream, server: &Server<impl Backend>) {
    let response = match read_request(&mut stream, &server.limits) {
        Ok(request) => route(request, &server.backend, &server.config, &server.reach),
        Err(error) => Response::text(error.status(), error.to_string()),
    };
    let _ = response.write_to(&mut stream);
    let _ = stream.shutdown(Shutdown::Write);
}
