use super::{Page, PageError, PageRequest, Tab, section};

pub fn render(request: &PageRequest<'_>) -> Result<Page, PageError> {
    let status = &request.snapshot.status;
    let running = if status.running.is_empty() && status.gates.is_empty() {
        "Nothing running"
    } else {
        "Running"
    };
    let waiting = if status.queued.is_empty() {
        "Nothing waiting"
    } else {
        "Waiting"
    };
    Ok(Page {
        title: "Now".into(),
        tab: Tab::Now,
        regions: vec![
            section("running", running),
            section("waiting", waiting),
            section("scope", "Threads and memory"),
            section("lane", "Serial lane"),
        ],
    })
}
