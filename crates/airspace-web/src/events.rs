use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use airspace_proto::{GateState, Message, Request, Response as DaemonResponse};
use rustix::io::Errno;
use rustix::net::{RecvFlags, recv};
use serde_json::json;

use crate::backend::{Backend, query};
use crate::html::Html;
use crate::http::{Limits, Response};
use crate::pages::{Ctx, PageRequest, Region, shell, states};
use crate::routes::{Render, read_snapshot};

const POLL: Duration = Duration::from_secs(1);
const KEEP_ALIVE: Duration = Duration::from_secs(3);
static STREAMS: Mutex<BTreeMap<SocketAddr, usize>> = Mutex::new(BTreeMap::new());

struct Slot(SocketAddr);

impl Slot {
    fn acquire(listener: SocketAddr) -> Option<Self> {
        let mut streams = STREAMS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count = streams.entry(listener).or_default();
        if *count == Limits::default().event_streams {
            return None;
        }
        *count += 1;
        Some(Self(listener))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut streams = STREAMS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let std::collections::btree_map::Entry::Occupied(mut entry) = streams.entry(self.0) {
            *entry.get_mut() -= 1;
            if *entry.get() == 0 {
                entry.remove();
            }
        }
    }
}

pub(crate) fn response(
    backend: &Arc<dyn Backend>,
    ctx: Ctx,
    render: Render,
    params: Vec<String>,
    query: Vec<(String, String)>,
    (peer, token): (TcpStream, String),
) -> Response<'_> {
    let Some(slot) = Slot::acquire(ctx.reach.bound[0]) else {
        return Response::text(503, "Too many open event streams");
    };
    Response::stream("text/event-stream", move |writer| {
        let _slot = slot;
        stream(
            writer,
            backend,
            ctx,
            render,
            &params,
            &query,
            (&peer, &token),
        )
    })
}

fn stream(
    writer: &mut dyn Write,
    backend: &Arc<dyn Backend>,
    mut ctx: Ctx,
    render: Render,
    params: &[String],
    query: &[(String, String)],
    (peer, token): (&TcpStream, &str),
) -> io::Result<()> {
    let mut feed = Feed {
        writer,
        keep_alive_at: Instant::now(),
    };
    feed.write(format_args!("retry: 2000\n\n"))?;
    let mut last = Reading::default();
    let mut poll_at = Instant::now();
    loop {
        thread::sleep(
            poll_at
                .min(feed.keep_alive_at)
                .saturating_duration_since(Instant::now()),
        );
        if !peer_open(peer) {
            return Ok(());
        }
        if !backend.dashboard_token_matches(token) {
            return feed.send("signed-out", &json!({}));
        }
        let now = Instant::now();
        if now >= feed.keep_alive_at {
            feed.write(format_args!(": keep-alive\n\n"))?;
        }
        if now < poll_at {
            continue;
        }
        ctx.now = jiff::Timestamp::now();
        if let Ok(snapshot) = read_snapshot(backend) {
            last.record_contact(&mut feed, &snapshot.status.sampled_at)?;
            let page = render(&PageRequest {
                backend,
                snapshot: &snapshot,
                ctx: &ctx,
                params: params.to_vec(),
                query: query.to_vec(),
            });
            if !backend.dashboard_token_matches(token) {
                return feed.send("signed-out", &json!({}));
            }
            if let Ok(page) = page {
                let regions = std::iter::once(shell::header(&snapshot, &ctx))
                    .chain(page.regions)
                    .collect::<Vec<_>>();
                last.update_regions(&mut feed, &snapshot.status.sampled_at, regions)?;
            }
            last.update_gates(
                &mut feed,
                backend,
                &ctx,
                snapshot
                    .status
                    .gates
                    .into_iter()
                    .map(|gate| gate.id)
                    .collect(),
            )?;
        } else {
            last.lose_contact(&mut feed, ctx.now)?;
        }
        poll_at = Instant::now() + POLL;
    }
}

fn peer_open(peer: &TcpStream) -> bool {
    // Check for FIN even when the stream has no data to send.
    let mut byte = [0];
    loop {
        match recv(peer, &mut byte[..], RecvFlags::PEEK | RecvFlags::DONTWAIT) {
            Err(Errno::INTR) => {}
            result => return matches!(result, Err(Errno::AGAIN)),
        }
    }
}

#[derive(Default)]
struct Reading {
    sampled_at: Option<String>,
    regions: BTreeMap<String, Html>,
    gates: BTreeSet<String>,
    lost: bool,
}

impl Reading {
    fn lose_contact(&mut self, feed: &mut Feed<'_>, now: jiff::Timestamp) -> io::Result<()> {
        if !self.lost {
            let since = self.sampled_at.clone().unwrap_or_else(|| now.to_string());
            feed.send("contact", &json!({ "state": "lost", "since": since }))?;
            self.lost = true;
        }
        Ok(())
    }

    fn record_contact(&mut self, feed: &mut Feed<'_>, sampled_at: &str) -> io::Result<()> {
        if self.lost {
            feed.send("contact", &json!({ "state": "ok", "since": sampled_at }))?;
            self.regions.clear();
            self.lost = false;
        }
        self.sampled_at = Some(sampled_at.to_owned());
        Ok(())
    }

    fn update_regions(
        &mut self,
        feed: &mut Feed<'_>,
        sampled_at: &str,
        regions: Vec<Region>,
    ) -> io::Result<()> {
        let changed: Vec<_> = regions
            .iter()
            .filter(|region| self.regions.get(&region.id) != Some(&region.html))
            .map(|region| json!({ "id": region.id, "html": region.html.as_str() }))
            .collect();
        if !changed.is_empty() {
            feed.send(
                "regions",
                &json!({ "sampled_at": sampled_at, "regions": changed }),
            )?;
        }
        self.regions = regions
            .into_iter()
            .map(|region| (region.id, region.html))
            .collect();

        Ok(())
    }

    fn update_gates(
        &mut self,
        feed: &mut Feed<'_>,
        backend: &Arc<dyn Backend>,
        ctx: &Ctx,
        gates: BTreeSet<String>,
    ) -> io::Result<()> {
        for id in self.gates.difference(&gates) {
            if let Ok(Message::Response(DaemonResponse::GateDetail(detail))) = query(
                backend,
                Message::Request(Request::GateDetail { id: id.clone() }),
            ) && detail.id == *id
                && detail.state == GateState::Finished
            {
                let toast = states::gate_finished(&detail, ctx);
                feed.send("toast", &json!({ "html": toast.as_str() }))?;
            }
        }
        self.gates = gates;
        Ok(())
    }
}

struct Feed<'a> {
    writer: &'a mut dyn Write,
    keep_alive_at: Instant,
}

impl Feed<'_> {
    fn write(&mut self, frame: std::fmt::Arguments<'_>) -> io::Result<()> {
        self.writer.write_fmt(frame)?;
        self.writer.flush()?;
        self.keep_alive_at = Instant::now() + KEEP_ALIVE;
        Ok(())
    }

    fn send(&mut self, name: &str, data: &serde_json::Value) -> io::Result<()> {
        self.write(format_args!("event: {name}\ndata: {data}\n\n"))
    }
}
