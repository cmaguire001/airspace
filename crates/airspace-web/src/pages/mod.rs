use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use airspace_proto::{ProfilesDoc, StatusDoc};

use crate::backend::{Backend, QueryError};
use crate::html::Html;

pub mod fmt;
pub mod gate;
pub mod history;
pub mod now;
pub mod profiles;
pub mod shell;
pub mod states;
pub mod svg;

pub struct Ctx {
    pub now: jiff::Timestamp,
    pub zone: jiff::tz::TimeZone,
    pub reach: Reach,
    pub config_path: PathBuf,
    pub host: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reach {
    pub bound: Vec<SocketAddr>,
    pub lan_on: bool,
}

pub struct Snapshot {
    pub status: StatusDoc,
    pub profiles: ProfilesDoc,
}

pub struct PageRequest<'a> {
    pub backend: &'a Arc<dyn Backend>,
    pub snapshot: &'a Snapshot,
    pub ctx: &'a Ctx,
    pub params: Vec<String>,
    pub query: Vec<(String, String)>,
}

pub struct Page {
    pub title: String,
    pub tab: Tab,
    pub regions: Vec<Region>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tab {
    Now,
    Gates,
    Profiles,
    History,
}

pub struct Region {
    pub id: String,
    pub html: Html,
}

#[derive(Debug, Eq, PartialEq)]
pub enum PageError {
    NotFound,
    Backend(QueryError),
}

impl From<QueryError> for PageError {
    fn from(error: QueryError) -> Self {
        Self::Backend(error)
    }
}

fn section(id: &str, text: &str) -> Region {
    Region {
        id: id.into(),
        html: Html::raw(format!(
            "<section data-region=\"{}\">{}</section>",
            crate::html::attr(id),
            Html::text(text),
        )),
    }
}
