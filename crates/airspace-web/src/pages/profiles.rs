use super::{Page, PageError, PageRequest, Tab, section};

pub fn render(request: &PageRequest<'_>) -> Result<Page, PageError> {
    let profiles = &request.snapshot.profiles;
    let name = request.params.first().unwrap_or(&profiles.active.name);
    if !request.params.is_empty()
        && !profiles
            .profiles
            .iter()
            .any(|profile| profile.name == *name)
    {
        return Err(PageError::NotFound);
    }
    Ok(Page {
        title: "Profiles".into(),
        tab: Tab::Profiles,
        regions: vec![section("profiles", name)],
    })
}
