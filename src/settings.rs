use crate::appearance::{brand, preview};
use crate::network::Provider;
use crate::search::SearchWindow;
use crate::{Model, background, desktop, network};
use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use searchup::config::{LauncherTheme, MIN_LAUNCHER_OPACITY, short_path};
use searchup::index::IndexStatus;
use std::rc::Rc;

const DEFAULT_SHORTCUT: &str = "<Super>space";
const PAGES: [(&str, &str, &str); 4] = [
    ("general", "General", "preferences-system-symbolic"),
    ("appearance", "Appearance", "applications-graphics-symbolic"),
    ("index", "Indexed folders", "folder-symbolic"),
    ("online", "Web & AI", "web-browser-symbolic"),
];

pub(crate) fn build(model: Rc<Model>, search: &Rc<SearchWindow>) -> gtk::ApplicationWindow {
    let window = gtk::ApplicationWindow::builder()
        .application(&model.app)
        .title("SearchUp Settings")
        .default_width(900)
        .default_height(650)
        .hide_on_close(true)
        .build();
    window.add_css_class("settings-window");
    let header = gtk::HeaderBar::new();
    header.add_css_class("settings-header");
    header.set_title_widget(Some(&brand("SearchUp Settings")));
    let open = gtk::Button::with_label("Open Search");
    open.add_css_class("settings-primary");
    let app = model.app.clone();
    open.connect_clicked(move |_| app.activate_action("search", None));
    header.pack_start(&open);
    header.pack_end(&help_button());
    window.set_titlebar(Some(&header));

    let pages = gtk::Stack::builder()
        .hexpand(true)
        .vexpand(true)
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(135)
        .build();
    let [general, appearance, folders, online] =
        PAGES.map(|(key, name, _)| page(&pages, key, name));
    let status = feedback();
    status.add_css_class("settings-feedback");
    if let Some(error) = &model.config_error {
        status.set_text(&format!("Could not read settings. Using defaults. {error}"));
    }
    let desktop = section("Shortcut and startup", &general);
    shortcut(&window, &model, &desktop, &status);
    desktop.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let start = gtk::Switch::builder()
        .active(desktop::autostart_enabled())
        .valign(gtk::Align::Center)
        .build();
    start.update_property(&[gtk::accessible::Property::Label("Start at login")]);
    let row = setting("Start at login", "Keep SearchUp ready after signing in");
    row.append(&start);
    desktop.append(&row);
    let binary = model.binary.clone();
    let message = status.clone();
    start.connect_state_set(
        move |_, enabled| match desktop::set_autostart(&binary, enabled) {
            Ok(()) => glib::Propagation::Proceed,
            Err(error) => {
                message.set_text(&error);
                glib::Propagation::Stop
            }
        },
    );
    desktop.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    terminal_setting(&desktop, &model, search, &status);

    let themes = section("Theme", &appearance);
    theme_picker(&themes, &model, search, &status);
    let window_style = section("Search window", &appearance);

    let opacity = gtk::Scale::with_range(
        gtk::Orientation::Horizontal,
        f64::from(MIN_LAUNCHER_OPACITY),
        100.0,
        1.0,
    );
    opacity.set_width_request(180);
    opacity.set_valign(gtk::Align::Center);
    opacity.set_digits(0);
    opacity.set_draw_value(true);
    opacity.set_value_pos(gtk::PositionType::Right);
    opacity.set_format_value_func(|_, value| format!("{value:.0}%"));
    opacity.set_value(f64::from(model.config.borrow().launcher_opacity()));
    opacity.update_property(&[gtk::accessible::Property::Label("Launcher opacity")]);
    let row = setting(
        "Launcher opacity",
        "Adjust how much of the desktop shows through the search window.",
    );
    row.append(&opacity);
    window_style.append(&row);
    let launcher = Rc::downgrade(search);
    let message = status.clone();
    opacity.connect_value_changed(move |scale| {
        if let Some(launcher) = launcher.upgrade() {
            launcher.set_background_opacity(scale.value().round() as u8, &message);
        }
    });

    let folders = section("Search locations", &folders);
    build_folders(&window, &model, &folders);

    let web = section("Online search", &online);
    web.append(&setting(
        "Brave Search",
        "Choose Search Web in the launcher to send the current query to Brave.",
    ));
    api_key(Provider::Brave, &web);

    let ai = section("Ask AI", &online);
    let choices = ["chatgpt", "claude", "gemini"];
    let choice = gtk::DropDown::from_strings(&["ChatGPT", "Claude", "Gemini"]);
    let default = choices
        .iter()
        .position(|name| model.config.borrow().ai_provider == *name)
        .unwrap_or(1);
    choice.set_selected(default as u32);
    choice.update_property(&[gtk::accessible::Property::Label("AI provider")]);
    let row = setting(
        "Provider",
        "SearchUp submits the query when you select Ask AI.",
    );
    row.append(&choice);
    ai.append(&row);
    let data = model.clone();
    let message = status.clone();
    choice.connect_selected_notify(move |choice| {
        if let Some(name) = choices.get(choice.selected() as usize) {
            let mut config = data.config.borrow().clone();
            config.ai_provider = (*name).into();
            match config.save() {
                Ok(()) => {
                    data.config.replace(config);
                }
                Err(error) => message.set_text(&error),
            }
        }
    });
    chatgpt(&ai);
    for provider in [Provider::Claude, Provider::Gemini] {
        ai.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        ai.append(&setting(
            provider.label(),
            "Uses your developer API account",
        ));
        api_key(provider, &ai);
    }

    let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    root.append(&navigation(&pages, &model.app));
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.set_hexpand(true);
    content.append(&pages);
    content.append(&status);
    root.append(&content);
    window.set_child(Some(&root));
    window
}

pub(crate) fn help_button() -> gtk::Button {
    let button = gtk::Button::from_icon_name("help-browser-symbolic");
    button.add_css_class("flat");
    button.set_action_name(Some("app.help"));
    button.set_tooltip_text(Some("SearchUp Help (F1)"));
    button.update_property(&[gtk::accessible::Property::Label("SearchUp Help")]);
    button
}

pub(crate) fn help_window(app: &gtk::Application) -> gtk::ApplicationWindow {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("SearchUp Help")
        .default_width(680)
        .default_height(560)
        .hide_on_close(true)
        .build();
    window.add_css_class("settings-window");
    let header = gtk::HeaderBar::new();
    header.add_css_class("settings-header");
    header.set_title_widget(Some(&brand("SearchUp Help")));
    window.set_titlebar(Some(&header));
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    scroller.add_css_class("settings-scroll");
    let content = gtk::Box::new(gtk::Orientation::Vertical, 17);
    content.add_css_class("settings-content");
    let terminal = section("Terminal commands", &content);
    for (command, description) in [
        ("searchup", "Open terminal search and start typing."),
        (
            "searchup budget report",
            "Open terminal search with a query filled in.",
        ),
        (
            "searchup find 'kind:pdf budget'",
            "Print results for copying, scripts, or pipes.",
        ),
        ("searchup --search", "Open the graphical launcher."),
    ] {
        terminal.append(&setting(command, description));
    }
    let hints = section("Suggestions and shortcuts", &content);
    for (query, description) in [
        (
            "Tab at the shell prompt",
            "After typing searchup and a space, press Tab in Bash or Zsh to see commands, options, and filters. Shell completion must be enabled.",
        ),
        (
            "kind:",
            "See available filters. Choose one with ↑ or ↓ and press Enter to insert it. Then type a name or keyword.",
        ),
        (
            "@",
            "See matching Quick Pins as you type the shortcut name.",
        ),
        (
            "72 F in C",
            "View a conversion. Press Enter in the terminal to print the answer.",
        ),
        (
            "Tab in terminal search",
            "Switch between All, Apps, Files, and Actions.",
        ),
    ] {
        hints.append(&setting(query, description));
    }
    scroller.set_child(Some(&content));
    window.set_child(Some(&scroller));
    window
}

fn terminal_setting(
    section: &gtk::Box,
    model: &Rc<Model>,
    search: &Rc<SearchWindow>,
    status: &gtk::Label,
) {
    let enabled = model.config.borrow().run_in_terminal;
    let row = setting(
        "Run in Terminal",
        "Show a button to open SearchUp in your terminal.",
    );
    let open = gtk::Button::with_label("Open Terminal Search");
    open.set_valign(gtk::Align::Center);
    open.set_visible(enabled);
    row.append(&open);
    let toggle = gtk::Switch::builder()
        .active(enabled)
        .valign(gtk::Align::Center)
        .build();
    toggle.update_property(&[gtk::accessible::Property::Label("Run in Terminal")]);
    row.append(&toggle);
    section.append(&row);

    let binary = model.binary.clone();
    let message = status.clone();
    open.connect_clicked(move |button| {
        let context = WidgetExt::display(button).app_launch_context();
        match desktop::open_terminal(&binary, &context) {
            Ok(()) => message.set_text(""),
            Err(error) => message.set_text(&error),
        }
    });
    let model = model.clone();
    let launcher = Rc::downgrade(search);
    let message = status.clone();
    toggle.connect_active_notify(move |toggle| {
        let active = toggle.is_active();
        let mut config = model.config.borrow().clone();
        if config.run_in_terminal == active {
            return;
        }
        config.run_in_terminal = active;
        match config.save() {
            Ok(()) => {
                model.config.replace(config);
                open.set_visible(active);
                if let Some(launcher) = launcher.upgrade() {
                    launcher.set_terminal_button_visible(active);
                }
                message.set_text("");
            }
            Err(error) => {
                toggle.set_active(!active);
                message.set_text(&format!("Could not save the terminal setting. {error}"));
            }
        }
    });
}

fn page(stack: &gtk::Stack, key: &str, name: &str) -> gtk::Box {
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    scroll.add_css_class("settings-scroll");
    let contents = gtk::Box::new(gtk::Orientation::Vertical, 17);
    contents.add_css_class("settings-content");
    contents.append(&text(name, "settings-page-title"));
    scroll.set_child(Some(&contents));
    stack.add_titled(&scroll, Some(key), name);
    contents
}

fn navigation(pages: &gtk::Stack, app: &gtk::Application) -> gtk::Box {
    let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 12);
    sidebar.add_css_class("settings-sidebar");
    let list = gtk::ListBox::new();
    list.add_css_class("settings-navigation");
    list.set_selection_mode(gtk::SelectionMode::Browse);
    list.set_vexpand(true);
    list.update_property(&[gtk::accessible::Property::Label("Settings pages")]);
    for (_, name, icon) in PAGES {
        let row = gtk::ListBoxRow::new();
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        line.add_css_class("settings-nav-item");
        line.append(&gtk::Image::from_icon_name(icon));
        line.append(&text(name, "settings-nav-label"));
        row.set_child(Some(&line));
        list.append(&row);
    }
    let stack = pages.downgrade();
    list.connect_row_selected(move |_, row| {
        if let (Some(stack), Some(row)) = (stack.upgrade(), row) {
            if let Some((key, _, _)) = PAGES.get(row.index() as usize) {
                stack.set_visible_child_name(key);
            }
        }
    });
    list.select_row(list.row_at_index(0).as_ref());
    sidebar.append(&list);
    let quit = gtk::Button::with_label("Quit SearchUp");
    quit.add_css_class("flat");
    let app = app.downgrade();
    quit.connect_clicked(move |_| {
        if let Some(app) = app.upgrade() {
            app.quit();
        }
    });
    sidebar.append(&quit);
    sidebar
}

fn theme_picker(parent: &gtk::Box, model: &Model, search: &Rc<SearchWindow>, status: &gtk::Label) {
    let grid = gtk::FlowBox::new();
    grid.set_selection_mode(gtk::SelectionMode::None);
    grid.set_homogeneous(true);
    grid.set_min_children_per_line(2);
    grid.set_max_children_per_line(5);
    grid.set_row_spacing(9);
    grid.set_column_spacing(9);
    grid.add_css_class("theme-grid");
    let selected = model.config.borrow().launcher_theme;
    let mut group = None;
    for (theme, name) in LauncherTheme::OPTIONS {
        let button = gtk::ToggleButton::new();
        button.add_css_class("theme-choice");
        button.update_property(&[gtk::accessible::Property::Label(name)]);
        let tile = gtk::Box::new(gtk::Orientation::Vertical, 6);
        tile.append(&preview(theme));
        let caption = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        caption.set_halign(gtk::Align::Center);
        caption.append(&gtk::Label::new(Some(name)));
        let check = gtk::Image::from_icon_name("object-select-symbolic");
        check.set_pixel_size(12);
        check.set_visible(selected == theme);
        caption.append(&check);
        tile.append(&caption);
        button.set_child(Some(&tile));
        button.set_group(group.as_ref());
        button.set_active(selected == theme);
        let search = Rc::downgrade(search);
        let status = status.clone();
        button.connect_toggled(move |button| {
            check.set_visible(button.is_active());
            if button.is_active() {
                if let Some(search) = search.upgrade() {
                    search.set_theme(theme, &status);
                }
            }
        });
        grid.append(&button);
        group = Some(button);
    }
    parent.append(&grid);
}

fn text(value: &str, style: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(value)
        .xalign(0.0)
        .wrap(true)
        .build();
    label.add_css_class(style);
    label
}

fn feedback() -> gtk::Label {
    let label = text("", "settings-description");
    label.set_visible(false);
    label.connect_label_notify(|label| label.set_visible(!label.label().is_empty()));
    label
}

fn section(title: &str, parent: &gtk::Box) -> gtk::Box {
    let block = gtk::Box::new(gtk::Orientation::Vertical, 8);
    block.append(&text(title, "settings-heading"));
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 9);
    rows.add_css_class("settings-section");
    block.append(&rows);
    parent.append(&block);
    rows
}

fn setting(title: &str, description: &str) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let labels = gtk::Box::new(gtk::Orientation::Vertical, 3);
    labels.set_hexpand(true);
    labels.append(&text(title, "setting-title"));
    labels.append(&text(description, "settings-description"));
    row.append(&labels);
    row
}

fn shortcut_label() -> String {
    match desktop::current_shortcut() {
        Ok(Some(binding)) => gtk::accelerator_parse(&binding)
            .map(|(key, modifiers)| gtk::accelerator_get_label(key, modifiers).to_string())
            .unwrap_or(binding),
        Ok(None) => "Choose a global shortcut".into(),
        Err(error) => error,
    }
}

fn shortcut(
    window: &gtk::ApplicationWindow,
    model: &Rc<Model>,
    parent: &gtk::Box,
    status: &gtk::Label,
) {
    if desktop::is_plasma() {
        let row = setting(
            "Global shortcut",
            "Super+Space by default. Change or remove it in Plasma’s Shortcuts settings.",
        );
        let configure = gtk::Button::with_label("Configure…");
        configure.set_valign(gtk::Align::Center);
        let message = status.clone();
        configure.connect_clicked(move |button| {
            let context = button.display().app_launch_context();
            let button = button.clone();
            let message = message.clone();
            button.set_sensitive(false);
            glib::spawn_future_local(async move {
                match desktop::configure_plasma_shortcut(&context).await {
                    Ok(()) => message.set_text(""),
                    Err(error) => message.set_text(&error),
                }
                button.set_sensitive(true);
            });
        });
        row.append(&configure);
        parent.append(&row);
        return;
    }
    if !desktop::is_gnome() {
        parent.append(&setting(
            "Global shortcut",
            &format!(
                "In your desktop’s keyboard settings, bind {} --search",
                glib::shell_quote(&model.binary).to_string_lossy()
            ),
        ));
        return;
    }
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let current = text(&shortcut_label(), "setting-title");
    current.set_hexpand(true);
    row.append(&current);
    let standard = gtk::Button::with_label("Use Super+Space");
    let custom = gtk::Button::with_label("Custom…");
    let remove = gtk::Button::with_label("Remove");
    for button in [&standard, &custom, &remove] {
        row.append(button);
    }
    parent.append(&row);
    let weak = window.downgrade();
    let binary = model.binary.clone();
    let label = current.clone();
    let message = status.clone();
    standard.connect_clicked(move |_| {
        if let Some(window) = weak.upgrade() {
            apply_shortcut(
                &window,
                binary.clone(),
                label.clone(),
                message.clone(),
                DEFAULT_SHORTCUT.into(),
            );
        }
    });
    let weak = window.downgrade();
    let binary = model.binary.clone();
    let label = current.clone();
    let message = status.clone();
    custom.connect_clicked(move |_| {
        if let Some(window) = weak.upgrade() {
            let dialog = gtk::Window::builder()
                .transient_for(&window)
                .modal(true)
                .title("Set SearchUp Shortcut")
                .default_width(420)
                .build();
            dialog.add_css_class("settings-window");
            let header = gtk::HeaderBar::new();
            header.add_css_class("settings-header");
            header.set_title_widget(Some(&brand("Set Shortcut")));
            dialog.set_titlebar(Some(&header));
            let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
            content.add_css_class("settings-content");
            content.append(&text("Press a key combination", "settings-heading"));
            content.append(&text(
                "Hold a modifier, such as Super or Ctrl, and press another key.",
                "settings-description",
            ));
            let cancel = gtk::Button::with_label("Cancel");
            cancel.set_halign(gtk::Align::End);
            let popup = dialog.downgrade();
            cancel.connect_clicked(move |_| {
                if let Some(dialog) = popup.upgrade() {
                    dialog.close();
                }
            });
            content.append(&cancel);
            dialog.set_child(Some(&content));
            let keys = gtk::EventControllerKey::new();
            let popup = dialog.downgrade();
            let parent = window.downgrade();
            let binary = binary.clone();
            let label = label.clone();
            let message = message.clone();
            keys.connect_key_pressed(move |_, key, _, modifiers| {
                if let Some(dialog) = popup.upgrade() {
                    let modifiers = modifiers & gtk::accelerator_get_default_mod_mask();
                    if key == gdk::Key::Escape {
                        dialog.close();
                    } else if !modifiers.is_empty() && gtk::accelerator_valid(key, modifiers) {
                        dialog.close();
                        if let Some(parent) = parent.upgrade() {
                            let binding = gtk::accelerator_name(key, modifiers).to_string();
                            apply_shortcut(
                                &parent,
                                binary.clone(),
                                label.clone(),
                                message.clone(),
                                binding,
                            );
                        }
                    }
                }
                glib::Propagation::Stop
            });
            dialog.add_controller(keys);
            dialog.present();
        }
    });
    let message = status.clone();
    remove.connect_clicked(move |_| match desktop::remove_shortcut() {
        Ok(()) => {
            current.set_text(&shortcut_label());
            message.set_text("SearchUp shortcut removed.");
        }
        Err(error) => message.set_text(&error),
    });
}

fn apply_shortcut(
    window: &gtk::ApplicationWindow,
    executable: std::path::PathBuf,
    current: gtk::Label,
    status: gtk::Label,
    binding: String,
) {
    let conflict = match desktop::shortcut_conflict(&binding) {
        Ok(conflict) => conflict,
        Err(error) => return status.set_text(&error),
    };
    let apply = move |replace| match desktop::set_shortcut(&executable, &binding, replace) {
        Ok(()) => {
            current.set_text(&shortcut_label());
            status.set_text("SearchUp shortcut saved.");
        }
        Err(error) => status.set_text(&error),
    };
    if let Some(action) = conflict {
        let prompt = gtk::AlertDialog::builder().message("Replace the current keyboard shortcut?")
            .detail(format!("GNOME uses this shortcut for {action}. Removing SearchUp’s shortcut restores that binding."))
            .buttons(["Cancel", "Replace"]).cancel_button(0).default_button(0).modal(true).build();
        prompt.choose(Some(window), gio::Cancellable::NONE, move |choice| {
            if matches!(choice, Ok(1)) {
                apply(true);
            }
        });
    } else {
        apply(false);
    }
}

fn build_folders(window: &gtk::ApplicationWindow, model: &Rc<Model>, parent: &gtk::Box) {
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 5);
    let message = feedback();
    parent.append(&rows);
    render_folders(&rows, model, &message);
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let add = gtk::Button::with_label("Add Folder…");
    add.add_css_class("settings-primary");
    let refresh = gtk::Button::with_label("Refresh Index");
    actions.append(&add);
    actions.append(&refresh);
    parent.append(&actions);
    parent.append(&message);
    let index_status = text("", "settings-description");
    parent.append(&index_status);

    let weak = window.downgrade();
    let data = model.clone();
    let folder_rows = rows.clone();
    let feedback = message.clone();
    add.connect_clicked(move |_| {
        let Some(window) = weak.upgrade() else { return };
        let choose = gtk::FileDialog::builder()
            .title("Choose a folder to index")
            .build();
        let (model, rows, message) = (data.clone(), folder_rows.clone(), feedback.clone());
        choose.select_folder(Some(&window), gio::Cancellable::NONE, move |file| {
            if let Ok(file) = file {
                if let Some(path) = file.path() {
                    let mut config = model.config.borrow().clone();
                    if !config.expanded_roots().contains(&path) {
                        config.roots.push(path);
                        save_folders(&rows, &model, &message, config);
                    }
                } else {
                    message.set_text("Choose a local folder.");
                }
            }
        });
    });
    let index = model.index.clone();
    refresh.connect_clicked(move |_| index.refresh());
    let (sender, receiver) = async_channel::unbounded();
    let first = model.index.on_status(move |status| {
        let _ = sender.try_send(status);
    });
    update_index_status(&index_status, first);
    let weak = index_status.downgrade();
    glib::spawn_future_local(async move {
        while let Ok(status) = receiver.recv().await {
            let Some(label) = weak.upgrade() else { break };
            update_index_status(&label, status);
        }
    });
}

fn save_folders(
    rows: &gtk::Box,
    model: &Rc<Model>,
    message: &gtk::Label,
    config: searchup::config::Config,
) {
    match config.save() {
        Ok(()) => {
            model.index.set_roots(config.expanded_roots());
            model.config.replace(config);
            render_folders(rows, model, message);
        }
        Err(error) => message.set_text(&error),
    }
}

fn render_folders(rows: &gtk::Box, model: &Rc<Model>, message: &gtk::Label) {
    while let Some(widget) = rows.first_child() {
        rows.remove(&widget);
    }
    for path in model.config.borrow().roots.clone() {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.add_css_class("settings-folder-row");
        line.append(&gtk::Image::from_icon_name("folder-symbolic"));
        let label = gtk::Label::builder()
            .label(short_path(&path))
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(pango::EllipsizeMode::Middle)
            .build();
        label.set_tooltip_text(Some(&path.to_string_lossy()));
        line.append(&label);
        let remove = gtk::Button::with_label("Remove");
        remove.set_tooltip_text(Some("Stop indexing this folder"));
        remove.add_css_class("flat");
        let model = model.clone();
        let weak = rows.downgrade();
        let message = message.clone();
        remove.connect_clicked(move |_| {
            let Some(rows) = weak.upgrade() else { return };
            let mut config = model.config.borrow().clone();
            config.roots.retain(|root| root != &path);
            save_folders(&rows, &model, &message, config);
        });
        line.append(&remove);
        rows.append(&line);
    }
}

fn update_index_status(label: &gtk::Label, status: IndexStatus) {
    let display = match status {
        IndexStatus::Indexing => "Indexing your folders…".into(),
        IndexStatus::Ready { files, warning } => warning.unwrap_or_else(|| {
            let count = if files == 1 { "item" } else { "items" };
            format!("Indexed {files} {count}")
        }),
        IndexStatus::Error(error) => error,
    };
    label.set_text(&display);
}

fn api_key(provider: Provider, parent: &gtk::Box) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let entry = gtk::PasswordEntry::builder()
        .placeholder_text("API key")
        .hexpand(true)
        .build();
    entry.update_property(&[gtk::accessible::Property::Label(&format!(
        "{} API key",
        provider.label()
    ))]);
    let save = gtk::Button::with_label("Save");
    let remove = gtk::Button::with_label("Remove");
    row.append(&entry);
    row.append(&save);
    row.append(&remove);
    parent.append(&row);
    let status = feedback();
    parent.append(&status);
    for (button, delete) in [(save.clone(), false), (remove.clone(), true)] {
        let entry = entry.clone();
        let weak_row = row.downgrade();
        let status = status.clone();
        button.connect_clicked(move |_| {
            let value = if delete {
                String::new()
            } else {
                entry.text().trim().to_string()
            };
            if !delete && value.is_empty() {
                return status.set_text("Enter an API key first.");
            }
            let Some(row) = weak_row.upgrade() else {
                return;
            };
            row.set_sensitive(false);
            status.set_text("Updating the desktop keyring…");
            let receive = background(move || network::store_key(provider, &value));
            let (entry, status) = (entry.clone(), status.clone());
            glib::spawn_future_local(async move {
                match receive.recv().await {
                    Ok(Ok(())) => {
                        entry.set_text("");
                        status.set_text(if delete {
                            "API key removed."
                        } else {
                            "API key saved in the desktop keyring."
                        });
                    }
                    Ok(Err(error)) => status.set_text(&error),
                    Err(_) => status.set_text("Keyring request interrupted."),
                }
                row.set_sensitive(true);
            });
        });
    }
}

fn chatgpt(parent: &gtk::Box) {
    parent.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    parent.append(&setting(
        "ChatGPT",
        "Use an eligible ChatGPT plan and manage its usage in ChatGPT settings.",
    ));
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let connect = gtk::Button::with_label("Continue with ChatGPT");
    let disconnect = gtk::Button::with_label("Disconnect");
    let usage = gtk::LinkButton::with_label("https://chatgpt.com/settings/usage", "Manage Usage");
    row.append(&connect);
    row.append(&disconnect);
    row.append(&usage);
    parent.append(&row);
    let status = feedback();
    parent.append(&status);
    for (button, remove) in [(connect, false), (disconnect, true)] {
        let weak = row.downgrade();
        let status = status.clone();
        button.connect_clicked(move |_| {
            let Some(row) = weak.upgrade() else { return };
            row.set_sensitive(false);
            status.set_text(if remove {
                "Disconnecting ChatGPT…"
            } else {
                "Finish signing in in your browser…"
            });
            let receive = background(move || {
                if remove {
                    network::store_key(Provider::ChatGpt, "")?;
                    Ok(None)
                } else {
                    network::connect_chatgpt()?;
                    network::chatgpt_account()
                }
            });
            let status = status.clone();
            glib::spawn_future_local(async move {
                let display = match receive.recv().await {
                    Ok(Ok(Some(account))) => format!("Connected as {account}"),
                    Ok(Ok(None)) if remove => "Disconnected".into(),
                    Ok(Ok(None)) => "Connected".into(),
                    Ok(Err(error)) => error,
                    Err(_) => "ChatGPT sign-in interrupted.".into(),
                };
                status.set_text(&display);
                row.set_sensitive(true);
            });
        });
    }
}
