use std::fmt::Write as _;
use std::io::Write;

use airspace_proto::{GateState, MAX_LOG_BYTES, Message, Request, Response};
use jiff::Timestamp;

use super::{Page, PageError, PageRequest, Tab, section};
use crate::backend::{QueryError, query};

pub fn list(_: &PageRequest<'_>) -> Result<Page, PageError> {
    Ok(Page {
        title: "Gates".into(),
        tab: Tab::Gates,
        regions: vec![section("gates", "Gates")],
    })
}

pub fn render(request: &PageRequest<'_>) -> Result<Page, PageError> {
    let id = request.params.first().ok_or(PageError::NotFound)?;
    Ok(Page {
        title: "Gate".into(),
        tab: Tab::Gates,
        regions: vec![section("title", id)],
    })
}

pub fn latest(request: &PageRequest<'_>) -> Result<String, PageError> {
    let newest = request
        .snapshot
        .status
        .gates
        .iter()
        .filter(|gate| gate.state != GateState::Finished)
        .filter_map(|gate| {
            gate.submitted_at
                .parse::<Timestamp>()
                .ok()
                .map(|time| (time, gate))
        })
        .max_by_key(|(time, _)| *time);

    let Some((_, gate)) = newest else {
        return Ok("/gates".into());
    };
    let mut location = String::from("/gates/");
    for byte in gate.id.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            location.push(char::from(byte));
        } else {
            let _ = write!(location, "%{byte:02X}");
        }
    }
    Ok(location)
}

pub(crate) fn shard_number(shard: &str) -> Option<u32> {
    if shard.bytes().all(|byte| byte.is_ascii_digit()) {
        return shard.parse().ok().filter(|&number| number != 0);
    }
    None
}

pub fn full_log(request: &PageRequest<'_>, writer: &mut dyn Write) -> Result<(), PageError> {
    let [id, step, shard] = request.params.as_slice() else {
        return Err(PageError::NotFound);
    };
    let shard = shard_number(shard).ok_or(PageError::NotFound)?;
    let mut offset = 0;
    loop {
        let reply = query(
            request.backend,
            Message::Request(Request::Log {
                id: id.clone(),
                step: step.clone(),
                shard,
                offset,
                max_bytes: MAX_LOG_BYTES,
            }),
        );
        let chunk = match reply {
            Ok(Message::Response(Response::Log(chunk)))
                if chunk.id == *id
                    && chunk.step == *step
                    && chunk.shard == shard
                    && chunk.offset == offset =>
            {
                chunk
            }
            Err(QueryError::Refused { code, .. }) if code == "unknown_id" => {
                return Err(PageError::NotFound);
            }
            Err(error) => return Err(error.into()),
            Ok(_) => return Err(QueryError::Unavailable.into()),
        };
        if !chunk.eof && chunk.data.is_empty() {
            return Err(QueryError::Unavailable.into());
        }
        writer
            .write_all(chunk.data.as_bytes())
            .map_err(|_| QueryError::Unavailable)?;
        if chunk.eof {
            return Ok(());
        }
        // The daemon reads a full window before EOF. Its lossy UTF-8 conversion can change the length.
        offset = offset
            .checked_add(u64::from(MAX_LOG_BYTES))
            .ok_or(QueryError::Unavailable)?;
    }
}
