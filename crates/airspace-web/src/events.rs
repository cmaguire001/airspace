use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use airspace_proto::{GateState, Message, Request, Response as DaemonResponse};
use serde_json::json;

use crate::backend::{Backend, query};
use crate::html::Html;
use crate::http::{Limits, Response};
use crate::pages::{Ctx, PageRequest, Region, shell, states};
use crate::routes::{Render, read_snapshot};

const POLL: Duration = Duration::from_secs(1);
const KEEP_ALIVE: Duration = Duration::from_secs(15);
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
) -> Response<'_> {
    let Some(slot) = Slot::acquire(ctx.reach.bound[0]) else {
        return Response::text(503, "Too many open event streams");
    };
    Response::stream("text/event-stream", move |writer| {
        let _slot = slot;
        stream(writer, backend, ctx, render, &params, &query)
    })
}

fn stream(
    writer: &mut dyn Write,
    backend: &Arc<dyn Backend>,
    mut ctx: Ctx,
    render: Render,
    params: &[String],
    query: &[(String, String)],
) -> io::Result<()> {
    writer.write_all(b"retry: 2000\n\n")?;
    writer.flush()?;
    let mut last = Reading::default();
    let mut poll_at = Instant::now();
    let mut keep_alive_at = poll_at + KEEP_ALIVE;
    loop {
        thread::sleep(
            poll_at
                .min(keep_alive_at)
                .saturating_duration_since(Instant::now()),
        );
        let now = Instant::now();
        if now >= keep_alive_at {
            writer.write_all(b": keep-alive\n\n")?;
            writer.flush()?;
            keep_alive_at = now + KEEP_ALIVE;
        }
        if now < poll_at {
            continue;
        }
        ctx.now = jiff::Timestamp::now();
        if let Ok(snapshot) = read_snapshot(backend) {
            let page = render(&PageRequest {
                backend,
                snapshot: &snapshot,
                ctx: &ctx,
                params: params.to_vec(),
                query: query.to_vec(),
            });
            if let Ok(page) = page {
                let regions = std::iter::once(shell::header(&snapshot, &ctx))
                    .chain(page.regions)
                    .collect::<Vec<_>>();
                last.update_regions(writer, snapshot.status.sampled_at, regions)?;
            } else {
                last.lose_contact(writer, ctx.now)?;
            }
            last.update_gates(
                writer,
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
            last.lose_contact(writer, ctx.now)?;
        }
        poll_at = Instant::now() + POLL;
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
    fn lose_contact(&mut self, writer: &mut dyn Write, now: jiff::Timestamp) -> io::Result<()> {
        if !self.lost {
            let since = self.sampled_at.clone().unwrap_or_else(|| now.to_string());
            send(
                writer,
                "contact",
                &json!({ "state": "lost", "since": since }),
            )?;
            self.lost = true;
        }
        Ok(())
    }

    fn update_regions(
        &mut self,
        writer: &mut dyn Write,
        sampled_at: String,
        regions: Vec<Region>,
    ) -> io::Result<()> {
        if self.lost {
            send(
                writer,
                "contact",
                &json!({ "state": "ok", "since": sampled_at }),
            )?;
            self.regions.clear();
            self.lost = false;
        }
        let changed: Vec<_> = regions
            .iter()
            .filter(|region| self.regions.get(&region.id) != Some(&region.html))
            .map(|region| json!({ "id": region.id, "html": region.html.as_str() }))
            .collect();
        if !changed.is_empty() {
            send(
                writer,
                "regions",
                &json!({ "sampled_at": sampled_at, "regions": changed }),
            )?;
        }
        self.sampled_at = Some(sampled_at);
        self.regions = regions
            .into_iter()
            .map(|region| (region.id, region.html))
            .collect();

        Ok(())
    }

    fn update_gates(
        &mut self,
        writer: &mut dyn Write,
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
                send(writer, "toast", &json!({ "html": toast.as_str() }))?;
            }
        }
        self.gates = gates;
        Ok(())
    }
}

fn send(writer: &mut dyn Write, name: &str, data: &serde_json::Value) -> io::Result<()> {
    write!(writer, "event: {name}\ndata: {data}\n\n")?;
    writer.flush()
}
