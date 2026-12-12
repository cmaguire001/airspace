#![deny(unsafe_code)]

mod api;
mod assets;
pub mod backend;
mod events;
pub mod html;
pub mod http;
pub mod pages;
mod routes;
mod server;

pub use backend::{Backend, QueryError, query};
pub use server::{WebConfig, WebError, WebRunning, serve};
