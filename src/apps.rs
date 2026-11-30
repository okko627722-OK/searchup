use gtk::gio;
use gtk::prelude::*;

pub(crate) struct LocalApp {
    pub(crate) app: gio::AppInfo,
    pub(crate) name: String,
    folded: String,
    pub(crate) description: String,
    searchable: String,
}

pub(crate) fn installed_apps() -> Vec<LocalApp> {
    let own_desktop = format!("{}.desktop", searchup::config::APP_ID);
    let mut apps: Vec<_> = gio::AppInfo::all()
        .into_iter()
        .filter(|app| {
            app.should_show()
                && !app.id().is_some_and(|id| {
                    id == searchup::config::APP_ID
                        || id == own_desktop
                        || id == crate::desktop::SNAP_DESKTOP_ID
                })
        })
        .map(|app| {
            let name = app.display_name().to_string();
            let description = app.description().unwrap_or_default().to_string();
            let keywords = app
                .downcast_ref::<gio::DesktopAppInfo>()
                .map(|app| {
                    app.keywords()
                        .iter()
                        .map(|word| word.as_str())
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            let folded = name.to_lowercase();
            let searchable = format!(
                "{folded} {} {keywords} {}",
                description,
                app.executable().display()
            )
            .to_lowercase();
            LocalApp {
                app,
                name,
                folded,
                description,
                searchable,
            }
        })
        .collect();
    apps.sort_by(|left, right| left.folded.cmp(&right.folded));
    apps
}

pub(crate) fn matching_apps<'a>(
    apps: &'a [LocalApp],
    text: &str,
) -> impl Iterator<Item = &'a LocalApp> {
    let terms: Vec<_> = text.split_whitespace().collect();
    let mut found: Vec<_> = apps
        .iter()
        .filter(|app| terms.iter().all(|word| app.searchable.contains(word)))
        .collect();
    found.sort_by_key(|app| {
        (
            app.folded != text,
            !app.folded.starts_with(text),
            !terms.iter().all(|term| app.folded.contains(term)),
            app.folded.as_str(),
        )
    });
    found.into_iter().take(10)
}
