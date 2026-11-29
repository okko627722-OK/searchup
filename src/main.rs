mod appearance;
mod apps;
mod desktop;
mod network;
mod search;
mod settings;
mod terminal;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use searchup::config::{APP_ID, Config, cache_home};
use searchup::index::{INDEX_FILE, Index};
use std::cell::{OnceCell, RefCell};
use std::io::{self, IsTerminal};
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

pub(crate) struct Model {
    pub app: gtk::Application,
    pub config: RefCell<Config>,
    pub config_error: Option<String>,
    pub index: Index,
    pub binary: PathBuf,
    config_save: RefCell<Option<glib::SourceId>>,
}

impl Model {
    fn queue_config_save(self: &Rc<Self>, status: &gtk::Label) {
        if let Some(timer) = self.config_save.take() {
            timer.remove();
        }
        let model = Rc::downgrade(self);
        let status = status.downgrade();
        let timer = glib::timeout_add_local_once(Duration::from_millis(350), move || {
            if let Some(model) = model.upgrade() {
                model.config_save.take();
                if let Err(error) = model.config.borrow().save() {
                    eprintln!("SearchUp could not save appearance: {error}");
                    if let Some(status) = status.upgrade() {
                        status.set_text(&format!("Could not save appearance. {error}"));
                    }
                }
            }
        });
        self.config_save.replace(Some(timer));
    }

    fn flush_queued_config(&self) {
        if let Some(timer) = self.config_save.take() {
            timer.remove();
            if let Err(error) = self.config.borrow().save() {
                eprintln!("SearchUp could not save appearance: {error}");
            }
        }
    }
}

struct Session {
    model: Rc<Model>,
    search: Rc<search::SearchWindow>,
    settings: OnceCell<gtk::ApplicationWindow>,
    help: OnceCell<gtk::ApplicationWindow>,
    _keep_alive: gio::ApplicationHoldGuard,
}

impl Session {
    fn start(app: &gtk::Application) -> Self {
        let (config, config_error) = match Config::load() {
            Ok(config) => (config, None),
            Err(error) => (Config::default(), Some(error)),
        };
        let index = Index::start(
            cache_home().join("searchup").join(INDEX_FILE),
            config.expanded_roots(),
        );
        let model = Rc::new(Model {
            app: app.clone(),
            config: RefCell::new(config),
            config_error,
            index,
            binary: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("searchup")),
            config_save: RefCell::default(),
        });
        if let Some(display) = gdk::Display::default() {
            let css = gtk::CssProvider::new();
            css.load_from_string(include_str!("../assets/style.css"));
            gtk::style_context_add_provider_for_display(
                &display,
                &css,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        let search = search::SearchWindow::new(model.clone());
        if desktop::is_plasma() {
            glib::spawn_future_local(async {
                if let Err(error) = desktop::register_plasma_shortcut().await {
                    eprintln!("SearchUp could not register its Plasma shortcut: {error}");
                }
            });
        }
        Self {
            model,
            search,
            settings: OnceCell::new(),
            help: OnceCell::new(),
            _keep_alive: app.hold(),
        }
    }

    fn show_settings(&self) {
        self.settings
            .get_or_init(|| settings::build(self.model.clone(), &self.search))
            .present();
    }

    fn show_help(&self) {
        self.help
            .get_or_init(|| settings::help_window(&self.model.app))
            .present();
    }
}

fn main() -> glib::ExitCode {
    let arguments: Vec<String> = std::env::args().collect();
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    if let Some((mode, query)) =
        terminal::invocation(arguments.get(1..).unwrap_or_default(), interactive)
    {
        return match terminal::run(mode, query) {
            Ok(()) => glib::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("SearchUp: {error}");
                glib::ExitCode::FAILURE
            }
        };
    }
    if let [_, command] = arguments.as_slice() {
        let result = match command.as_str() {
            "--install" => Some(
                std::env::current_exe()
                    .map_err(|error| error.to_string())
                    .and_then(|program| desktop::install_entry(&program)),
            ),
            "--uninstall" => Some(desktop::uninstall()),
            _ => None,
        };
        if let Some(result) = result {
            return match result {
                Ok(()) => {
                    println!("SearchUp desktop integration updated.");
                    glib::ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("SearchUp: {error}");
                    glib::ExitCode::FAILURE
                }
            };
        }
    }

    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    app.set_option_context_description(Some("Run searchup [QUERY] in a terminal to search interactively. Use searchup find QUERY to print results."));
    for (name, description) in [
        ("search", "Open the SearchUp launcher"),
        ("settings", "Open graphical Settings"),
        ("help-window", "Open graphical SearchUp Help"),
        ("tui", "Open the interactive terminal launcher"),
        ("background", "Start SearchUp in the background"),
        ("quit", "Stop SearchUp"),
        ("install", "Install the app menu entry"),
        ("uninstall", "Remove desktop integration"),
        ("version", "Print the SearchUp version"),
    ] {
        app.add_main_option(
            name,
            glib::Char::from(0),
            glib::OptionFlags::NONE,
            glib::OptionArg::None,
            description,
            None,
        );
    }
    app.connect_handle_local_options(|_, options| {
        if options.contains("version") {
            println!("SearchUp {}", env!("CARGO_PKG_VERSION"));
            ControlFlow::Break(glib::ExitCode::SUCCESS)
        } else {
            ControlFlow::Continue(())
        }
    });
    let session = Rc::new(OnceCell::new());
    app.connect_startup({
        let session = session.clone();
        move |app| {
            let _ = session.set(Session::start(app));
        }
    });
    app.connect_activate({
        let session = session.clone();
        move |_app| {
            if let Some(session) = session.get() {
                session.show_settings();
            }
        }
    });
    app.connect_shutdown({
        let session = session.clone();
        move |_| {
            if let Some(session) = session.get() {
                session.search.remember_size();
                session.model.flush_queued_config();
            }
        }
    });
    let open_settings = gio::SimpleAction::new("settings", None);
    open_settings.connect_activate({
        let session = session.clone();
        move |_, _| {
            if let Some(session) = session.get() {
                session.show_settings();
            }
        }
    });
    app.add_action(&open_settings);
    let open_help = gio::SimpleAction::new("help", None);
    open_help.connect_activate({
        let session = session.clone();
        move |_, _| {
            if let Some(session) = session.get() {
                session.show_help();
            }
        }
    });
    app.add_action(&open_help);
    app.set_accels_for_action("app.help", &["F1"]);
    for name in ["search", desktop::SEARCH_ACTION] {
        let open_search = gio::SimpleAction::new(name, None);
        open_search.connect_activate({
            let session = session.clone();
            move |_, _| {
                if let Some(session) = session.get() {
                    session.search.toggle();
                }
            }
        });
        app.add_action(&open_search);
    }
    app.connect_command_line(move |app, command| {
        let options = command.options_dict();
        if options.contains("quit") {
            app.quit();
        } else if options.contains("help-window") {
            app.activate_action("help", None);
        } else if options.contains("search") {
            if let Some(session) = session.get() {
                session.search.toggle();
            }
        } else if options.contains("settings") || !options.contains("background") {
            app.activate();
        }
        glib::ExitCode::SUCCESS
    });
    app.run_with_args(&arguments)
}

pub(crate) fn background<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> async_channel::Receiver<T> {
    let (send, receive) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = send.send_blocking(work());
    });
    receive
}
