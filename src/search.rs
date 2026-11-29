use crate::appearance::{brand, theme_css};
use crate::apps::{LocalApp, installed_apps, matching_apps};
use crate::network::{self, Provider, WebHit};
use crate::{Model, background, desktop};
use gtk::prelude::*;
use gtk::{gdk, gdk_pixbuf, gio, glib, pango};
use searchup::config::{LauncherTheme, MAX_PINS, MIN_LAUNCHER_OPACITY, Pin, PinTarget, short_path};
use searchup::index::{FileHit, FileKind, Index, IndexStatus, preview_text};
use searchup::query::{Query, Scope, add_direct_path, answer};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

#[derive(Clone)]
enum Action {
    OpenApp(gio::AppInfo),
    PinnedApp(String),
    File(PathBuf),
    Website(String),
    Copy(String),
    Settings,
    Refresh,
}

#[derive(Clone)]
struct Hit {
    title: String,
    detail: String,
    group: &'static str,
    icon: gio::Icon,
    action: Action,
}

impl Hit {
    fn key(&self) -> String {
        match &self.action {
            Action::File(path) => format!("file:{}", path.display()),
            Action::Website(url) => format!("url:{url}"),
            Action::OpenApp(app) => format!("app:{}", app.id().unwrap_or_default()),
            Action::PinnedApp(id) => format!("app:{id}"),
            _ => format!("{}:{}", self.group, self.title),
        }
    }

    fn pin_target(&self) -> Option<PinTarget> {
        match &self.action {
            Action::OpenApp(app) => app.id().map(|id| PinTarget::App(id.into())),
            Action::PinnedApp(id) => Some(PinTarget::App(id.clone())),
            Action::File(path) => Some(PinTarget::File(path.clone())),
            _ => None,
        }
    }

    fn pinned(pin: &Pin) -> Self {
        let (action, detail) = match &pin.target {
            PinTarget::App(id) => (Action::PinnedApp(id.clone()), format!("@{}", pin.alias)),
            PinTarget::File(path) => (
                Action::File(path.clone()),
                format!("@{} · {}", pin.alias, short_path(path)),
            ),
        };
        Self {
            title: pin.title.clone(),
            detail,
            group: "Pinned",
            icon: gio::ThemedIcon::new("starred-symbolic").upcast(),
            action,
        }
    }

    fn file(
        FileHit {
            path,
            directory,
            snippet,
        }: FileHit,
    ) -> Self {
        let title = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        let detail = if snippet.is_empty() {
            path.parent().map(short_path).unwrap_or_default()
        } else {
            snippet.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let icon: gio::Icon = if directory {
            gio::ThemedIcon::new("folder-symbolic").upcast()
        } else {
            let (content_type, _) = gio::content_type_guess(Some(&path), None);
            gio::content_type_get_symbolic_icon(&content_type)
        };
        Self {
            title,
            detail,
            icon,
            group: "Files",
            action: Action::File(path),
        }
    }

    fn web(hit: WebHit) -> Self {
        Self {
            title: hit.title,
            detail: if hit.description.is_empty() {
                hit.site
            } else {
                format!("{} · {}", hit.site, hit.description)
            },
            group: "Web",
            icon: gio::ThemedIcon::new("web-browser-symbolic").upcast(),
            action: Action::Website(hit.url),
        }
    }
}

type LocalReply = (u64, Result<Vec<FileHit>, String>);
struct LocalRequest {
    revision: u64,
    text: String,
    kind: Option<FileKind>,
}

fn local_worker(
    index: Index,
) -> (
    crossbeam_channel::Sender<LocalRequest>,
    async_channel::Receiver<LocalReply>,
) {
    let (send, receive) = crossbeam_channel::unbounded::<LocalRequest>();
    let (answers, results) = async_channel::unbounded();
    std::thread::spawn(move || {
        while let Ok(mut request) = receive.recv() {
            if let Some(latest) = receive.try_iter().last() {
                request = latest;
            }
            let found = (|| {
                let mut hits = index
                    .search(&request.text, request.kind, 24)
                    .map_err(|error| error.to_string())?;
                add_direct_path(&mut hits, &request.text, request.kind);
                Ok(hits)
            })();
            if answers.send_blocking((request.revision, found)).is_err() {
                break;
            }
        }
    });
    (send, results)
}

pub(crate) struct SearchWindow {
    model: Rc<Model>,
    window: gtk::ApplicationWindow,
    appearance: gtk::CssProvider,
    entry: gtk::SearchEntry,
    list: gtk::ListBox,
    scroller: gtk::ScrolledWindow,
    preview: gtk::ScrolledWindow,
    preview_contents: gtk::Box,
    preview_toggle: gtk::ToggleButton,
    terminal_button: gtk::Button,
    web_search: gtk::Button,
    pin_button: gtk::Button,
    pin_dialog: glib::WeakRef<gtk::Window>,
    ask: gtk::Button,
    feedback: gtk::Label,
    empty: gtk::Label,
    tabs: Vec<(Scope, gtk::ToggleButton)>,
    apps: RefCell<Vec<LocalApp>>,
    _app_monitor: gio::AppInfoMonitor,
    scope: Cell<Scope>,
    revision: Cell<u64>,
    preview_revision: Cell<u64>,
    local_send: crossbeam_channel::Sender<LocalRequest>,
    local_pending: Cell<bool>,
    web_busy: Cell<bool>,
    ai_busy: Cell<bool>,
    leading: RefCell<Vec<Hit>>,
    files: RefCell<Vec<Hit>>,
    trailing: RefCell<Vec<Hit>>,
    web: RefCell<Vec<Hit>>,
    ai: RefCell<Option<Hit>>,
    results: RefCell<Vec<Hit>>,
    recent: RefCell<Vec<Hit>>,
    rendering: Cell<bool>,
}

impl SearchWindow {
    pub fn new(model: Rc<Model>) -> Rc<Self> {
        let (width, height) = model.config.borrow().launcher_size();
        let window = gtk::ApplicationWindow::builder()
            .application(&model.app)
            .title("SearchUp Search")
            .default_width(width)
            .default_height(height)
            .resizable(true)
            .build();
        window.add_css_class("searchup");
        let appearance = gtk::CssProvider::new();
        gtk::style_context_add_provider_for_display(
            &WidgetExt::display(&window),
            &appearance,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
        );

        let header = gtk::HeaderBar::new();
        header.add_css_class("launcher-header");
        header.set_title_widget(Some(&brand("SearchUp")));
        let settings = gtk::Button::from_icon_name("emblem-system-symbolic");
        settings.add_css_class("flat");
        settings.set_tooltip_text(Some("SearchUp Settings"));
        settings.update_property(&[gtk::accessible::Property::Label("SearchUp Settings")]);
        let app = model.app.downgrade();
        settings.connect_clicked(move |_| {
            if let Some(app) = app.upgrade() {
                app.activate_action("settings", None);
            }
        });
        header.pack_start(&settings);
        let terminal_button = gtk::Button::from_icon_name("utilities-terminal-symbolic");
        terminal_button.add_css_class("flat");
        terminal_button.set_tooltip_text(Some("Open Terminal Search"));
        terminal_button
            .update_property(&[gtk::accessible::Property::Label("Open Terminal Search")]);
        terminal_button.set_visible(model.config.borrow().run_in_terminal);
        header.pack_start(&terminal_button);
        header.pack_end(&crate::settings::help_button());
        window.set_titlebar(Some(&header));

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("launcher-body");
        window.set_child(Some(&root));
        let entry = gtk::SearchEntry::builder()
            .placeholder_text("Search apps, files, and actions")
            .search_delay(0)
            .hexpand(true)
            .build();
        entry.set_key_capture_widget(Some(&window));
        if let Some(delegate) = entry.delegate().and_downcast::<gtk::Text>() {
            delegate.set_max_length(500);
        }
        let query_area = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        query_area.add_css_class("query-area");
        query_area.append(&entry);
        root.append(&query_area);

        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        toolbar.add_css_class("search-toolbar");
        let mut tabs: Vec<(Scope, gtk::ToggleButton)> = Vec::new();
        for (scope, name) in Scope::TABS {
            let button = gtk::ToggleButton::with_label(name);
            button.add_css_class("scope");
            if let Some((_, previous)) = tabs.last() {
                button.set_group(Some(previous));
            }
            button.set_active(scope == Scope::All);
            toolbar.append(&button);
            tabs.push((scope, button));
        }
        toolbar.append(&gtk::Box::builder().hexpand(true).build());
        let preview_toggle = gtk::ToggleButton::with_label("Preview");
        preview_toggle.add_css_class("scope");
        preview_toggle.add_css_class("preview-toggle");
        preview_toggle.set_tooltip_text(Some("Toggle preview (Ctrl+Space)"));
        toolbar.append(&preview_toggle);
        let separator = gtk::Separator::new(gtk::Orientation::Vertical);
        separator.add_css_class("web-toolbar-divider");
        toolbar.append(&separator);
        let web_search = gtk::Button::new();
        web_search.add_css_class("web-search");
        let web_label = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        web_label.append(&gtk::Image::from_icon_name("web-browser-symbolic"));
        web_label.append(&gtk::Label::new(Some("Search Web")));
        web_search.set_child(Some(&web_label));
        web_search.update_property(&[gtk::accessible::Property::Label("Search Web")]);
        web_search.set_tooltip_text(Some("Search Brave for this query"));
        web_search.set_sensitive(false);
        toolbar.append(&web_search);
        let ask = gtk::Button::with_label("Ask AI");
        ask.add_css_class("ask-ai");
        ask.set_tooltip_text(Some(
            "Submit this query to the configured AI provider (Ctrl+Shift+Enter)",
        ));
        ask.set_sensitive(false);
        toolbar.append(&ask);
        root.append(&toolbar);

        let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        content.set_vexpand(true);
        root.append(&content);
        let scroller = gtk::ScrolledWindow::builder()
            .hexpand(true)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        scroller.add_css_class("result-scroller");
        let list = gtk::ListBox::new();
        list.add_css_class("result-list");
        list.set_activate_on_single_click(false);
        list.set_header_func(|row, previous| {
            let group = row.widget_name();
            if previous.is_some_and(|previous| previous.widget_name() == group) {
                row.set_header(None::<&gtk::Widget>);
            } else if group == "Web" {
                let header = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                header.add_css_class("web-result-heading");
                header.append(&label("Web results", "web-result-title"));
                let line = gtk::Separator::new(gtk::Orientation::Horizontal);
                line.add_css_class("web-result-divider");
                line.set_hexpand(true);
                line.set_valign(gtk::Align::Center);
                header.append(&line);
                row.set_header(Some(&header));
            } else {
                row.set_header(Some(&label(&group, "result-group")));
            }
        });
        let empty = label("", "empty");
        list.set_placeholder(Some(&empty));
        scroller.set_child(Some(&list));
        content.append(&scroller);
        let preview = gtk::ScrolledWindow::builder()
            .width_request(292)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .visible(false)
            .build();
        preview.add_css_class("preview");
        let preview_contents = gtk::Box::new(gtk::Orientation::Vertical, 10);
        preview_contents.add_css_class("preview-contents");
        preview.set_child(Some(&preview_contents));
        content.append(&preview);

        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        footer.add_css_class("search-footer");
        let feedback = label("", "secondary");
        feedback.set_ellipsize(pango::EllipsizeMode::End);
        feedback.set_hexpand(true);
        footer.append(&feedback);
        let pin_button = gtk::Button::with_label("Pin…");
        pin_button.add_css_class("pin-button");
        pin_button.set_tooltip_text(Some("Pin the selected app, file, or folder (Ctrl+D)"));
        pin_button.set_sensitive(false);
        footer.append(&pin_button);
        footer.append(&label("↑ ↓  Select", "secondary"));
        footer.append(&label("↵  Open", "secondary"));
        footer.append(&label("Esc  Close", "secondary"));
        root.append(&footer);

        let (local_send, local_receive) = local_worker(model.index.clone());
        let monitor = gio::AppInfoMonitor::get();
        let this = Rc::new(Self {
            model,
            window,
            appearance,
            entry,
            list,
            scroller,
            preview,
            preview_contents,
            preview_toggle,
            terminal_button,
            web_search,
            pin_button,
            pin_dialog: glib::WeakRef::new(),
            ask,
            feedback,
            empty,
            tabs,
            apps: RefCell::new(installed_apps()),
            _app_monitor: monitor.clone(),
            scope: Cell::default(),
            revision: Cell::default(),
            preview_revision: Cell::default(),
            local_send,
            local_pending: Cell::default(),
            web_busy: Cell::default(),
            ai_busy: Cell::default(),
            leading: RefCell::default(),
            files: RefCell::default(),
            trailing: RefCell::default(),
            web: RefCell::default(),
            ai: RefCell::default(),
            results: RefCell::default(),
            recent: RefCell::default(),
            rendering: Cell::default(),
        });

        this.apply_appearance();
        this.connect();
        let weak = Rc::downgrade(&this);
        monitor.connect_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.apps.replace(installed_apps());
                if this.window.is_visible() {
                    this.query();
                }
            }
        });
        let weak = Rc::downgrade(&this);
        glib::spawn_future_local(async move {
            while let Ok((revision, matches)) = local_receive.recv().await {
                let Some(this) = weak.upgrade() else { break };
                if revision == this.revision.get() {
                    this.local_pending.set(false);
                    match matches {
                        Ok(matches) => {
                            this.files
                                .replace(matches.into_iter().map(Hit::file).collect());
                        }
                        Err(error) => this
                            .feedback
                            .set_text(&format!("Files unavailable · {error}")),
                    }
                    this.render(true);
                }
            }
        });
        let (updates, statuses) = async_channel::unbounded();
        let _ = this.model.index.on_status(move |status| {
            let _ = updates.try_send(status);
        });
        let weak = Rc::downgrade(&this);
        glib::spawn_future_local(async move {
            while let Ok(status) = statuses.recv().await {
                let Some(this) = weak.upgrade() else { break };
                if this.window.is_visible() && matches!(status, IndexStatus::Ready { .. }) {
                    this.update_files();
                }
            }
        });
        this
    }

    pub(crate) fn set_terminal_button_visible(&self, visible: bool) {
        self.terminal_button.set_visible(visible);
    }

    pub(crate) fn set_background_opacity(&self, opacity: u8, status: &gtk::Label) {
        let opacity = opacity.clamp(MIN_LAUNCHER_OPACITY, 100);
        if self.model.config.borrow().launcher_opacity() == opacity {
            return;
        }
        self.model.config.borrow_mut().launcher_opacity = opacity;
        self.apply_appearance();
        self.model.queue_config_save(status);
    }

    pub(crate) fn set_theme(&self, theme: LauncherTheme, status: &gtk::Label) {
        if self.model.config.borrow().launcher_theme == theme {
            return;
        }
        self.model.config.borrow_mut().launcher_theme = theme;
        self.apply_appearance();
        self.model.queue_config_save(status);
    }

    fn apply_appearance(&self) {
        let config = self.model.config.borrow();
        self.appearance
            .load_from_string(&theme_css(config.launcher_theme, config.launcher_opacity()));
    }

    pub(crate) fn remember_size(&self) {
        if !self.window.is_visible() {
            return;
        }
        let size = self.window.default_size();
        if size.0 > 0 && size.1 > 0 && self.model.config.borrow().launcher_size() != size {
            self.model.config.borrow_mut().launcher_size = Some(size);
            self.model.queue_config_save(&self.feedback);
        }
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.terminal_button.connect_clicked(move |button| {
            if let Some(this) = weak.upgrade() {
                let context = WidgetExt::display(button).app_launch_context();
                match desktop::open_terminal(&this.model.binary, &context) {
                    Ok(()) => this.feedback.set_text(""),
                    Err(error) => this.feedback.set_text(&error),
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.window.connect_close_request(move |_| {
            if let Some(this) = weak.upgrade() {
                this.hide();
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        self.entry.connect_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.query();
            }
        });
        for (scope, button) in &self.tabs {
            let weak = Rc::downgrade(self);
            let scope = *scope;
            button.connect_toggled(move |button| {
                if let Some(this) = weak.upgrade().filter(|_| button.is_active()) {
                    this.scope.set(scope);
                    this.query();
                    this.entry.grab_focus();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.list.connect_row_selected(move |_, _| {
            if let Some(this) = weak.upgrade().filter(|this| !this.rendering.get()) {
                this.update_pin_button();
                this.update_preview();
            }
        });
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| {
            if let Some(this) = weak.upgrade() {
                let hit = this.results.borrow().get(row.index() as usize).cloned();
                if let Some(hit) = hit {
                    this.activate(hit);
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.preview_toggle.connect_toggled(move |button| {
            if let Some(this) = weak.upgrade() {
                this.preview.set_visible(button.is_active());
                this.update_preview();
            }
        });
        let weak = Rc::downgrade(self);
        self.web_search.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.start_web();
            }
        });
        let weak = Rc::downgrade(self);
        self.pin_button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.edit_pin();
            }
        });
        let weak = Rc::downgrade(self);
        self.ask.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.ask_ai();
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            weak.upgrade()
                .map_or(glib::Propagation::Proceed, |this| this.key(key, modifiers))
        });
        self.window.add_controller(keys);
    }

    pub fn toggle(self: &Rc<Self>) {
        if let Some(dialog) = self
            .pin_dialog
            .upgrade()
            .filter(|dialog| dialog.is_visible())
        {
            dialog.present();
            return;
        }
        if self.window.is_visible() && self.window.is_active() {
            self.hide();
            return;
        }
        self.entry.set_text("");
        self.tabs[0].1.set_active(true);
        self.preview_toggle.set_active(false);
        self.query();
        self.window.present();
        self.entry.grab_focus();
    }

    fn hide(&self) {
        self.remember_size();
        self.window.set_visible(false);
        self.revision.set(self.revision.get().wrapping_add(1));
    }

    fn actions(&self, query: &str) -> Vec<Hit> {
        [
            (
                "SearchUp Settings",
                "Configure shortcuts, folders, and providers",
                "preferences-system-symbolic",
                Action::Settings,
            ),
            (
                "Refresh file index",
                "Scan your search folders for changes",
                "view-refresh-symbolic",
                Action::Refresh,
            ),
        ]
        .into_iter()
        .filter(|(title, detail, _, _)| {
            let text = format!("{title} {detail}").to_lowercase();
            query.split_whitespace().all(|term| text.contains(term))
        })
        .map(|(title, detail, icon, action)| Hit {
            title: title.into(),
            detail: detail.into(),
            group: "Actions",
            icon: gio::ThemedIcon::new(icon).upcast(),
            action,
        })
        .collect()
    }

    fn app_hits(&self, text: &str) -> Vec<Hit> {
        let apps = self.apps.borrow();
        matching_apps(&apps, text)
            .map(|app| Hit {
                title: app.name.clone(),
                detail: app.description.clone(),
                group: "Applications",
                icon: app.app.icon().unwrap_or_else(|| {
                    gio::ThemedIcon::new("application-x-executable-symbolic").upcast()
                }),
                action: Action::OpenApp(app.app.clone()),
            })
            .collect()
    }

    fn query(self: &Rc<Self>) {
        let revision = self.revision.get().wrapping_add(1);
        self.revision.set(revision);
        let input = self.entry.text();
        self.ai.replace(None);
        self.web.borrow_mut().clear();
        self.feedback.set_text("");
        let exact_pin = self.model.config.borrow().find_pin(&input).map(Hit::pinned);
        if let Some(pin) = exact_pin {
            self.leading.replace(vec![pin]);
            self.files.borrow_mut().clear();
            self.trailing.borrow_mut().clear();
            self.local_pending.set(false);
            self.ask.set_sensitive(false);
            self.web_search.set_sensitive(false);
            self.render(false);
            return;
        }
        let query = Query::parse(&input, self.scope.get());
        let lowercase = query.text.to_lowercase();
        let mut leading = Vec::new();
        if input.trim().is_empty() && query.scope == Scope::All {
            leading.extend(
                self.model
                    .config
                    .borrow()
                    .pins
                    .iter()
                    .take(MAX_PINS)
                    .map(Hit::pinned),
            );
        }
        let mut files = if query.text.is_empty() && matches!(query.scope, Scope::All | Scope::Files)
        {
            self.recent.borrow().clone()
        } else {
            Vec::new()
        };
        if !leading.is_empty() {
            files.retain(|hit| !leading.iter().any(|pin| pin.key() == hit.key()));
        }
        if matches!(query.scope, Scope::All | Scope::Actions) {
            if let Some(value) = answer(query.text) {
                leading.push(Hit {
                    title: value.clone(),
                    detail: "Press Enter to copy".into(),
                    group: "Answer",
                    icon: gio::ThemedIcon::new("accessories-calculator-symbolic").upcast(),
                    action: Action::Copy(value),
                });
            }
        }
        if query.scope == Scope::Apps || (query.scope == Scope::All && !query.text.is_empty()) {
            leading.extend(self.app_hits(&lowercase));
        }
        self.leading.replace(leading);
        self.files.replace(files);
        let trailing = if matches!(query.scope, Scope::All | Scope::Actions) {
            self.actions(&lowercase)
        } else {
            Vec::new()
        };
        self.trailing.replace(trailing);
        self.ask
            .set_sensitive(!query.text.is_empty() && !self.ai_busy.get());
        self.update_web_button();
        self.local_pending.set(self.update_files());
        self.render(false);
    }

    fn update_files(&self) -> bool {
        let input = self.entry.text();
        let query = Query::parse(&input, self.scope.get());
        !query.text.is_empty()
            && matches!(query.scope, Scope::All | Scope::Files)
            && self.model.config.borrow().find_pin(&input).is_none()
            && self
                .local_send
                .send(LocalRequest {
                    revision: self.revision.get(),
                    text: query.text.into(),
                    kind: query.kind,
                })
                .is_ok()
    }

    fn render(self: &Rc<Self>, preserve: bool) {
        let keep = preserve
            .then(|| self.selection().map(|hit| hit.key()))
            .flatten();
        let mut results = self.leading.borrow().clone();
        results.extend(self.files.borrow().iter().cloned());
        results.extend(self.trailing.borrow().iter().cloned());
        results.extend(self.ai.borrow().iter().cloned());
        if !self.local_pending.get() {
            results.extend(self.web.borrow().iter().cloned());
        }
        self.rendering.set(true);
        self.list.remove_all();
        let mut row_to_select = None;
        for hit in &results {
            let row = gtk::ListBoxRow::new();
            row.set_widget_name(hit.group);
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            line.add_css_class("result");
            let image = gtk::Image::from_gicon(&hit.icon);
            image.set_pixel_size(20);
            image.set_valign(gtk::Align::Center);
            image.add_css_class("result-icon");
            line.append(&image);
            let text = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .hexpand(true)
                .build();
            let title = label(&hit.title, "result-title");
            title.set_ellipsize(pango::EllipsizeMode::End);
            text.append(&title);
            if !hit.detail.is_empty() {
                let detail = label(&hit.detail, "secondary");
                detail.set_ellipsize(pango::EllipsizeMode::End);
                text.append(&detail);
            }
            line.append(&text);
            row.set_child(Some(&line));
            self.list.append(&row);
            if keep.as_ref().is_some_and(|key| key == &hit.key()) {
                row_to_select = Some(row);
            }
        }
        let description = if self.entry.text().is_empty() {
            "Type a name or keyword to search."
        } else if results.is_empty() {
            match self.model.index.status() {
                IndexStatus::Indexing => "Indexing files…",
                _ => "No matching results.",
            }
        } else {
            ""
        };
        self.empty.set_text(description);
        self.results.replace(results);
        self.list
            .select_row(row_to_select.or_else(|| self.list.row_at_index(0)).as_ref());
        self.rendering.set(false);
        self.update_pin_button();
        self.update_preview();
    }

    fn selection(&self) -> Option<Hit> {
        let row = self.list.selected_row()?;
        self.results.borrow().get(row.index() as usize).cloned()
    }

    fn update_pin_button(&self) {
        let results = self.results.borrow();
        let target = self
            .list
            .selected_row()
            .and_then(|row| results.get(row.index() as usize)?.pin_target());
        self.pin_button.set_sensitive(target.is_some());
        let editing = target.is_some_and(|target| {
            self.model
                .config
                .borrow()
                .pins
                .iter()
                .any(|pin| pin.target == target)
        });
        let caption = if editing { "Edit Pin…" } else { "Pin…" };
        if self.pin_button.label().as_deref() != Some(caption) {
            self.pin_button.set_label(caption);
        }
    }

    fn edit_pin(self: &Rc<Self>) {
        let Some(hit) = self.selection() else { return };
        let Some(target) = hit.pin_target() else {
            return;
        };
        let config = self.model.config.borrow();
        let prior = config.pins.iter().find(|pin| pin.target == target);
        if prior.is_none() && config.pins.len() >= MAX_PINS {
            self.feedback.set_text(&format!(
                "All {MAX_PINS} pins are in use. Remove a pin to add another."
            ));
            return;
        }

        let dialog = gtk::Window::builder()
            .title(if prior.is_some() {
                "Edit Pin"
            } else {
                "Pin Result"
            })
            .transient_for(&self.window)
            .modal(true)
            .destroy_with_parent(true)
            .default_width(360)
            .build();
        dialog.add_css_class("pin-dialog");
        self.pin_dialog.set(Some(&dialog));
        dialog.set_titlebar(Some(&gtk::HeaderBar::new()));
        let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
        body.add_css_class("pin-form");
        let title = label(&hit.title, "result-title");
        title.set_ellipsize(pango::EllipsizeMode::Middle);
        body.append(&title);
        let alias = gtk::Entry::builder()
            .placeholder_text("@work")
            .activates_default(true)
            .build();
        let alias_label = gtk::Label::with_mnemonic("_Shortcut name");
        alias_label.set_xalign(0.0);
        alias_label.set_mnemonic_widget(Some(&alias));
        body.append(&alias_label);
        if let Some(pin) = prior {
            alias.set_text(&format!("@{}", pin.alias));
        }
        body.append(&alias);
        let error = wrapped("", "pin-error");
        error.set_visible(false);
        body.append(&error);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.add_css_class("pin-actions");
        let remove = gtk::Button::with_label("Remove Pin");
        remove.set_visible(prior.is_some());
        actions.append(&remove);
        actions.append(&gtk::Box::builder().hexpand(true).build());
        let cancel = gtk::Button::with_label("Cancel");
        actions.append(&cancel);
        let save = gtk::Button::with_label("Save Pin");
        save.add_css_class("pin-save");
        actions.append(&save);
        body.append(&actions);
        dialog.set_child(Some(&body));
        dialog.set_default_widget(Some(&save));
        drop(config);

        let weak = Rc::downgrade(self);
        let popup = dialog.downgrade();
        let entry = alias.clone();
        let submit = move |remove| {
            let (Some(this), Some(dialog)) = (weak.upgrade(), popup.upgrade()) else {
                return;
            };
            let alias = if remove {
                None
            } else {
                let Some(alias) = Pin::parse_alias(&entry.text()) else {
                    error.set_text("Use 1–32 ASCII letters, digits, hyphens, or underscores. Start with a letter or digit.");
                    error.set_visible(true);
                    return;
                };
                Some(alias)
            };
            match this.save_pin(&hit.title, &target, alias.as_deref()) {
                Ok(()) => dialog.close(),
                Err(message) => {
                    error.set_text(&message);
                    error.set_visible(true);
                }
            }
        };
        let submit_alias = submit.clone();
        save.connect_clicked(move |_| submit_alias(false));
        remove.connect_clicked(move |_| submit(true));
        let popup = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = popup.upgrade() {
                dialog.close();
            }
        });
        let search = Rc::downgrade(self);
        dialog.connect_close_request(move |_| {
            if let Some(this) = search.upgrade() {
                this.entry.grab_focus();
            }
            glib::Propagation::Proceed
        });
        let keys = gtk::EventControllerKey::new();
        let popup = dialog.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                if let Some(dialog) = popup.upgrade() {
                    dialog.close();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        dialog.add_controller(keys);
        dialog.present();
        alias.grab_focus();
    }

    fn save_pin(
        self: &Rc<Self>,
        title: &str,
        target: &PinTarget,
        alias: Option<&str>,
    ) -> Result<(), String> {
        let mut config = self.model.config.borrow().clone();
        let previous = config.pins.iter().position(|pin| &pin.target == target);
        let input = self.entry.text();
        let showing_alias = config
            .find_pin(&input)
            .is_some_and(|pin| &pin.target == target);
        if let Some(alias) = alias {
            if config
                .pins
                .iter()
                .any(|pin| &pin.target != target && pin.alias == alias)
            {
                return Err(format!("@{alias} is already assigned to another pin."));
            }
            if let Some(index) = previous {
                if config.pins[index].alias == alias {
                    return Ok(());
                }
                config.pins[index].alias = alias.into();
            } else {
                config.pins.push(Pin {
                    alias: alias.into(),
                    title: title.into(),
                    target: target.clone(),
                });
            }
        } else if let Some(index) = previous {
            config.pins.remove(index);
        } else {
            return Ok(());
        }
        config
            .save()
            .map_err(|error| format!("Could not save the pin. {error}"))?;
        self.model.config.replace(config);
        if showing_alias {
            self.entry
                .set_text(&alias.map(|alias| format!("@{alias}")).unwrap_or_default());
        } else if input.trim().is_empty() {
            self.query();
        } else {
            self.update_pin_button();
        }
        self.feedback.set_text(&alias.map_or_else(
            || "Pin removed".into(),
            |alias| format!("Pinned as @{alias}"),
        ));
        Ok(())
    }

    fn update_web_button(&self) {
        let text = self.entry.text();
        let query = Query::parse(&text, self.scope.get());
        self.web_search.set_sensitive(
            !self.web_busy.get()
                && query.scope == Scope::All
                && query.text.chars().nth(1).is_some()
                && !query.text.starts_with(['/', '~'])
                && self
                    .leading
                    .borrow()
                    .first()
                    .is_none_or(|hit| !matches!(hit.group, "Pinned" | "Answer")),
        );
    }

    fn start_web(self: &Rc<Self>) {
        if !self.window.is_visible() || !self.web_search.is_sensitive() {
            return;
        }
        self.web_busy.set(true);
        self.web_search.set_sensitive(false);
        self.feedback.set_text("Searching the web…");
        let input = self.entry.text();
        let query = Query::parse(&input, self.scope.get()).text.to_owned();
        let revision = self.revision.get();
        let receive = background(move || {
            let key = network::read_key(Provider::Brave)?
                .ok_or_else(|| "Add a Brave Search key in Settings".to_owned())?;
            network::search_web(&key, &query)
        });
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let reply = receive.recv().await;
            let Some(this) = weak.upgrade() else { return };
            this.web_busy.set(false);
            if this.window.is_visible() {
                this.update_web_button();
            }
            if this.revision.get() == revision && this.window.is_visible() {
                match reply {
                    Ok(Ok(hits)) => {
                        this.feedback.set_text(if hits.is_empty() {
                            "No web results"
                        } else {
                            ""
                        });
                        this.web.replace(hits.into_iter().map(Hit::web).collect());
                        if !this.local_pending.get() {
                            this.render(true);
                        }
                    }
                    Ok(Err(message)) => this.feedback.set_text(&message),
                    Err(_) => this.feedback.set_text("Web search was interrupted"),
                }
            }
        });
    }

    fn ask_ai(self: &Rc<Self>) {
        if !self.ask.is_sensitive() {
            return;
        }
        let input = self.entry.text();
        let query = Query::parse(&input, self.scope.get()).text.to_owned();
        if query.is_empty() || self.ai_busy.replace(true) {
            return;
        }
        let provider = match self.model.config.borrow().ai_provider.as_str() {
            "chatgpt" => Provider::ChatGpt,
            "gemini" => Provider::Gemini,
            _ => Provider::Claude,
        };
        let name = provider.label();
        self.ask.set_sensitive(false);
        self.feedback.set_text(&format!("Asking {name}…"));
        let revision = self.revision.get();
        let receive = background(move || {
            let key = if provider == Provider::ChatGpt {
                String::new()
            } else {
                network::read_key(provider)?
                    .ok_or_else(|| format!("Connect {name} in SearchUp Settings"))?
            };
            network::ask(provider, &key, "", &query)
        });
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let reply = receive.recv().await;
            let Some(this) = weak.upgrade() else { return };
            this.ai_busy.set(false);
            let input = this.entry.text();
            this.ask.set_sensitive(
                !Query::parse(&input, this.scope.get()).text.is_empty()
                    && this.model.config.borrow().find_pin(&input).is_none(),
            );
            if this.revision.get() != revision || !this.window.is_visible() {
                return;
            }
            match reply {
                Ok(Ok(answer)) => {
                    this.feedback.set_text("");
                    let title = format!("{name} answer");
                    this.ai.replace(Some(Hit {
                        title,
                        detail: answer.lines().next().unwrap_or_default().to_owned(),
                        group: "AI",
                        icon: gio::ThemedIcon::new("dialog-information-symbolic").upcast(),
                        action: Action::Copy(answer),
                    }));
                    this.render(true);
                    let answer = this
                        .results
                        .borrow()
                        .iter()
                        .position(|hit| hit.group == "AI");
                    if let Some(answer) = answer {
                        this.move_to(answer as i32);
                    }
                    this.preview_toggle.set_active(true);
                }
                Ok(Err(message)) => this.feedback.set_text(&message),
                Err(_) => this.feedback.set_text("AI request was interrupted"),
            }
        });
    }

    fn key(self: &Rc<Self>, key: gdk::Key, modifiers: gdk::ModifierType) -> glib::Propagation {
        let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
        match key {
            gdk::Key::Escape => {
                if self.preview_toggle.is_active() {
                    self.preview_toggle.set_active(false);
                    self.entry.grab_focus();
                } else {
                    self.hide();
                }
            }
            gdk::Key::space if control => self
                .preview_toggle
                .set_active(!self.preview_toggle.is_active()),
            gdk::Key::d
                if modifiers & gtk::accelerator_get_default_mod_mask()
                    == gdk::ModifierType::CONTROL_MASK =>
            {
                self.edit_pin()
            }
            gdk::Key::_1 | gdk::Key::_2 | gdk::Key::_3 | gdk::Key::_4 if control => {
                let number = match key {
                    gdk::Key::_1 => 0,
                    gdk::Key::_2 => 1,
                    gdk::Key::_3 => 2,
                    _ => 3,
                };
                self.tabs[number].1.set_active(true);
            }
            gdk::Key::Up | gdk::Key::Down => {
                let current = self
                    .list
                    .selected_row()
                    .map(|row| row.index())
                    .unwrap_or(-1);
                self.move_to(current + if key == gdk::Key::Down { 1 } else { -1 });
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                if control && shift {
                    self.ask_ai();
                } else if !control
                    && gtk::prelude::GtkWindowExt::focus(&self.window)
                        .is_some_and(|widget| widget.is::<gtk::Button>())
                {
                    return glib::Propagation::Proceed;
                } else if let Some(hit) = self.selection() {
                    if control {
                        if let Action::File(path) = hit.action {
                            self.open_file(path, true);
                        }
                    } else {
                        self.activate(hit);
                    }
                }
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    fn move_to(&self, index: i32) {
        if let Some(row) = self.list.row_at_index(index) {
            self.list.select_row(Some(&row));
            if let Some(area) = row.compute_bounds(&self.list) {
                self.scroller
                    .vadjustment()
                    .clamp_page(area.y() as f64, (area.y() + area.height()) as f64);
            }
        }
    }

    fn update_preview(self: &Rc<Self>) {
        let revision = self.preview_revision.get().wrapping_add(1);
        self.preview_revision.set(revision);
        if !self.preview_toggle.is_active() {
            return;
        }
        while let Some(child) = self.preview_contents.first_child() {
            self.preview_contents.remove(&child);
        }
        let Some(hit) = self.selection() else {
            self.preview_contents
                .append(&label("Select a result to preview.", "secondary"));
            return;
        };
        self.preview_contents
            .append(&wrapped(&hit.title, "preview-title"));
        let detail = match &hit.action {
            Action::File(path) => short_path(path),
            Action::Copy(answer) if hit.group == "AI" => answer.clone(),
            _ => hit.detail,
        };
        self.preview_contents
            .append(&wrapped(&detail, "preview-text"));
        if let Action::File(path) = hit.action {
            let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let reveal = gtk::Button::with_label("Show in Files");
            let weak = Rc::downgrade(self);
            let location = path.clone();
            reveal.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.open_file(location.clone(), true);
                }
            });
            let copy = gtk::Button::with_label("Copy Path");
            let weak = Rc::downgrade(self);
            let location = path.clone();
            copy.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.copy(&location.to_string_lossy(), "Path copied");
                }
            });
            actions.append(&reveal);
            actions.append(&copy);
            self.preview_contents.append(&actions);
            if matches!(
                path.extension()
                    .and_then(|extension| extension.to_str())
                    .map(str::to_ascii_lowercase)
                    .as_deref(),
                Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "avif")
            ) {
                self.image_preview(path, revision);
                return;
            }
            let receive = background(move || preview_text(&path));
            let weak = Rc::downgrade(self);
            glib::spawn_future_local(async move {
                if let (Some(this), Ok(text)) = (weak.upgrade(), receive.recv().await) {
                    if this.preview_revision.get() == revision && !text.trim().is_empty() {
                        let excerpt: String = text.chars().take(4000).collect();
                        this.preview_contents
                            .append(&wrapped(excerpt.trim(), "preview-text"));
                    }
                }
            });
        }
    }

    fn image_preview(self: &Rc<Self>, path: PathBuf, revision: u64) {
        const IMAGE_LIMIT: u64 = 24 * 1024 * 1024;
        if !std::fs::symlink_metadata(&path)
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= IMAGE_LIMIT)
        {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let file = gio::File::for_path(path);
            let Ok(stream) = file.read_future(glib::Priority::DEFAULT).await else {
                return;
            };
            let Ok(pixbuf) =
                gdk_pixbuf::Pixbuf::from_stream_at_scale_future(&stream, 450, 320, true).await
            else {
                return;
            };
            if let Some(this) = weak
                .upgrade()
                .filter(|this| this.preview_revision.get() == revision)
            {
                let texture = gdk::Texture::for_pixbuf(&pixbuf);
                this.preview_contents
                    .append(&gtk::Picture::for_paintable(&texture));
            }
        });
    }

    fn open_file(self: &Rc<Self>, path: PathBuf, reveal: bool) {
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(&path)));
        let weak = Rc::downgrade(self);
        let finish = move |result: Result<(), glib::Error>| {
            if let Some(this) = weak.upgrade() {
                match result {
                    Ok(()) => this.hide(),
                    Err(error) => this.feedback.set_text(error.message()),
                }
            }
        };
        if reveal {
            launcher.open_containing_folder(Some(&self.window), gio::Cancellable::NONE, finish);
        } else {
            launcher.launch(Some(&self.window), gio::Cancellable::NONE, finish);
        }
    }

    fn activate(self: &Rc<Self>, hit: Hit) {
        match hit.action.clone() {
            Action::OpenApp(app) => self.launch_app(app, hit),
            Action::PinnedApp(id) => {
                let app = self
                    .apps
                    .borrow()
                    .iter()
                    .find(|app| app.app.id().as_deref() == Some(id.as_str()))
                    .map(|app| app.app.clone());
                if let Some(app) = app {
                    self.launch_app(app, hit);
                } else {
                    self.feedback
                        .set_text("This pinned app is no longer available.");
                }
            }
            Action::File(path) => {
                self.remember(hit);
                self.open_file(path, false);
            }
            Action::Website(url) => {
                let context = WidgetExt::display(&self.window).app_launch_context();
                match gio::AppInfo::launch_default_for_uri(&url, Some(&context)) {
                    Ok(()) => self.hide(),
                    Err(error) => self.feedback.set_text(error.message()),
                }
            }
            Action::Copy(text) => self.copy(&text, "Copied to clipboard"),
            Action::Settings => {
                self.hide();
                self.model.app.activate_action("settings", None);
            }
            Action::Refresh => {
                self.model.index.refresh();
                self.feedback.set_text("Refreshing the file index…");
            }
        }
    }

    fn launch_app(&self, app: gio::AppInfo, hit: Hit) {
        let context = WidgetExt::display(&self.window).app_launch_context();
        match app.launch(&[], Some(&context)) {
            Ok(()) => {
                self.remember(hit);
                self.hide();
            }
            Err(error) => self.feedback.set_text(error.message()),
        }
    }

    fn remember(&self, mut hit: Hit) {
        if hit.group == "Pinned" {
            return;
        }
        hit.group = "Recent";
        let key = hit.key();
        let mut recent = self.recent.borrow_mut();
        recent.retain(|previous| previous.key() != key);
        recent.insert(0, hit);
        recent.truncate(5);
    }

    fn copy(&self, text: &str, message: &str) {
        WidgetExt::display(&self.window).clipboard().set_text(text);
        self.feedback.set_text(message);
    }
}

fn label(text: &str, style: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).build();
    label.add_css_class(style);
    label
}

fn wrapped(text: &str, style: &str) -> gtk::Label {
    let label = label(text, style);
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_max_width_chars(34);
    label.set_selectable(true);
    label
}
