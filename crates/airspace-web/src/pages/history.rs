use super::{Page, PageError, PageRequest, Tab, section};

pub fn render(_: &PageRequest<'_>) -> Result<Page, PageError> {
    Ok(Page {
        title: "History".into(),
        tab: Tab::History,
        regions: vec![section("history", "History")],
    })
}
