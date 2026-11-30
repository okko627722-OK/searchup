//! Per-user desktop integration and reversible GNOME shortcuts.

use gtk::gdk::{self, prelude::*};
use gtk::gio::{self, prelude::*};
use gtk::glib;
use searchup::config::APP_ID;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const MEDIA: &str = "org.gnome.settings-daemon.plugins.media-keys";
const WINDOWS: &str = "org.gnome.desktop.wm.keybindings";
const CUSTOM: &str = "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";
const CUSTOM_LIST: &str = "custom-keybindings";
const CUSTOM_PATH: &str =
    "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/searchup/";
pub const SEARCH_ACTION: &str = "Search";
pub const SNAP_DESKTOP_ID: &str = "searchup_searchup.desktop";
const KDE_ACCEL: &str = "org.kde.KGlobalAccel";
const KDE_ACCEL_BUS: &str = "org.kde.kglobalaccel";
const KDE_ACCEL_PATH: &str = "/kglobalaccel";
const LAYOUT_KEYS: [&str; 2] = ["switch-input-source", "switch-input-source-backward"];
const LOCK_BUTTONS: [gdk::Key; 16] = [
    gdk::Key::Shift_L,
    gdk::Key::Shift_R,
    gdk::Key::Control_L,
    gdk::Key::Control_R,
    gdk::Key::Alt_L,
    gdk::Key::Alt_R,
    gdk::Key::Super_L,
    gdk::Key::Super_R,
    gdk::Key::Meta_L,
    gdk::Key::Meta_R,
    gdk::Key::Hyper_L,
    gdk::Key::Hyper_R,
    gdk::Key::Caps_Lock,
    gdk::Key::Num_Lock,
    gdk::Key::Scroll_Lock,
    gdk::Key::ISO_Level3_Shift,
];

pub fn is_gnome() -> bool {
    is_desktop("GNOME")
}

pub fn is_plasma() -> bool {
    is_desktop("KDE")
}

fn is_desktop(expected: &str) -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| {
        desktop
            .split(':')
            .any(|name| name.eq_ignore_ascii_case(expected))
    })
}

fn menu_entry() -> PathBuf {
    glib::user_data_dir()
        .join("applications")
        .join(format!("{APP_ID}.desktop"))
}

fn autostart_entry() -> PathBuf {
    glib::user_config_dir()
        .join("autostart")
        .join(format!("{APP_ID}.desktop"))
}

fn activation_service() -> PathBuf {
    glib::user_data_dir()
        .join("dbus-1/services")
        .join(format!("{APP_ID}.service"))
}

pub fn autostart_enabled() -> bool {
    let entry = glib::KeyFile::new();
    let group = "Desktop Entry";
    entry
        .load_from_file(autostart_entry(), glib::KeyFileFlags::NONE)
        .is_ok()
        && !entry.boolean(group, "Hidden").unwrap_or(false)
        && entry
            .boolean(group, "X-GNOME-Autostart-enabled")
            .unwrap_or(true)
}

fn executable_name(executable: &Path) -> Result<&str, String> {
    executable
        .to_str()
        .filter(|name| executable.is_absolute() && !name.chars().any(char::is_control))
        .ok_or_else(|| {
            "SearchUp needs an absolute executable path without control characters.".into()
        })
}

fn desktop_argument(executable: &Path) -> Result<String, String> {
    let mut argument = String::from("\"");
    for character in executable_name(executable)?.chars() {
        match character {
            '\\' => argument.push_str("\\\\\\\\"),
            '"' | '`' | '$' => {
                argument.push_str("\\\\");
                argument.push(character);
            }
            '%' => argument.push_str("%%"),
            _ => argument.push(character),
        }
    }
    argument.push('"');
    Ok(argument)
}

fn desktop_entry(executable: &Path, autostart: bool) -> Result<String, String> {
    let command = desktop_argument(executable)?;
    let common = concat!(
        "[Desktop Entry]\nType=Application\nName=SearchUp\n",
        "Comment=Search files and launch applications\nIcon=system-search\nTerminal=false\n",
    );
    if autostart {
        Ok(format!(
            "{common}Exec={command} --background\nX-GNOME-Autostart-enabled=true\n"
        ))
    } else {
        Ok(format!(
            "{common}Exec={command} --settings\nCategories=Utility;\nStartupNotify=true\nDBusActivatable=true\nActions={SEARCH_ACTION};\n\n\
            [Desktop Action {SEARCH_ACTION}]\nName=Open Search\nExec={command} --search\nX-KDE-Shortcuts=Meta+Space\n"
        ))
    }
}

pub fn install_entry(executable: &Path) -> Result<(), String> {
    let program = glib::shell_quote(executable_name(executable)?);
    let service = format!(
        "[D-BUS Service]\nName={APP_ID}\nExec={} --gapplication-service\n",
        program.to_string_lossy()
    );
    write_atomic(&activation_service(), service.as_bytes())?;
    write_atomic(&menu_entry(), desktop_entry(executable, false)?.as_bytes())
}

pub fn set_autostart(executable: &Path, enabled: bool) -> Result<(), String> {
    let entry = autostart_entry();
    if enabled {
        write_atomic(&entry, desktop_entry(executable, true)?.as_bytes())
    } else {
        remove_file(&entry)
    }
}

pub fn current_executable() -> Result<PathBuf, String> {
    if std::env::var_os("SNAP").is_some()
        && let Some(name) = std::env::var_os("SNAP_NAME").filter(|name| !name.is_empty())
    {
        let wrapper = Path::new("/snap/bin").join(name);
        if wrapper.exists() {
            return Ok(wrapper);
        }
    }
    std::env::current_exe().map_err(|error| error.to_string())
}

pub fn clean_host_env(context: &impl IsA<gio::AppLaunchContext>) {
    if std::env::var_os("SNAP").is_none() {
        return;
    }
    for key in [
        "GDK_PIXBUF_MODULE_FILE",
        "GDK_PIXBUF_MODULEDIR",
        "GIO_MODULE_DIR",
        "GIO_EXTRA_MODULES",
        "GTK_PATH",
        "GTK_EXE_PREFIX",
        "GSETTINGS_SCHEMA_DIR",
        "LD_LIBRARY_PATH",
        "LOCPATH",
    ] {
        context.unsetenv(key);
    }
    for (saved, target) in [
        ("SEARCHUP_HOST_XDG_DATA_DIRS", "XDG_DATA_DIRS"),
        ("SEARCHUP_HOST_PATH", "PATH"),
    ] {
        if let Some(value) = std::env::var_os(saved) {
            if value.is_empty() {
                context.unsetenv(target);
            } else {
                context.setenv(target, value);
            }
        }
    }
}

pub fn display_launch_context(display: &gdk::Display) -> gdk::AppLaunchContext {
    let context = display.app_launch_context();
    clean_host_env(&context);
    context
}

pub fn cli_launch_context() -> gio::AppLaunchContext {
    let context = gio::AppLaunchContext::new();
    clean_host_env(&context);
    context
}

pub fn open_terminal(
    executable: &Path,
    context: &impl IsA<gio::AppLaunchContext>,
) -> Result<(), String> {
    clean_host_env(context);
    let command = terminal_command(executable)?;
    gio::AppInfo::create_from_commandline(
        &command,
        Some("SearchUp Terminal"),
        gio::AppInfoCreateFlags::NEEDS_TERMINAL,
    )
    .and_then(|launcher| launcher.launch(&[], Some(context)))
    .map_err(|error| format!("Could not open terminal search. {}", error.message()))
}

fn terminal_command(executable: &Path) -> Result<String, String> {
    // GIO expands desktop-entry field codes before splitting the command line.
    let argument = glib::shell_quote(executable_name(executable)?.replace('%', "%%"));
    Ok(format!("{} --tui", argument.to_string_lossy()))
}

fn plasma_desktop_id() -> Option<String> {
    [format!("{APP_ID}.desktop"), SNAP_DESKTOP_ID.to_owned()]
        .into_iter()
        .find(|id| {
            gio::DesktopAppInfo::new(id).is_some_and(|app| {
                app.list_actions()
                    .iter()
                    .any(|action| action == SEARCH_ACTION)
            })
        })
}

pub async fn register_plasma_shortcut() -> Result<String, String> {
    let id = plasma_desktop_id().ok_or_else(|| {
        "Install SearchUp’s app menu entry with ./setup to enable its Plasma shortcut.".to_string()
    })?;
    let bus = gio::bus_get_future(gio::BusType::Session)
        .await
        .map_err(|error| error.to_string())?;
    let call = |method, parameters: glib::Variant| {
        bus.call_future(
            Some(KDE_ACCEL_BUS),
            KDE_ACCEL_PATH,
            KDE_ACCEL,
            method,
            Some(&parameters),
            None,
            gio::DBusCallFlags::NONE,
            3000,
        )
    };
    // Plasma's Shortcuts settings register a temporary action to load the desktop file.
    // Check first so an existing component and its custom keys are left in place.
    let component = (id.as_str(),).to_variant();
    if let Err(error) = call("getComponent", component.clone()).await {
        if gio::DBusError::remote_error(&error).as_deref()
            != Some("org.kde.kglobalaccel.NoSuchComponent")
        {
            return Err(error.to_string());
        }
        let placeholder = ([id.as_str(), "", "SearchUp", ""].as_slice(),).to_variant();
        call("doRegister", placeholder)
            .await
            .map_err(|error| error.to_string())?;
        call("unregister", (id.as_str(), "").to_variant())
            .await
            .map_err(|error| error.to_string())?;
        call("getComponent", component)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(id)
}

pub async fn configure_plasma_shortcut(context: &gdk::AppLaunchContext) -> Result<(), String> {
    let id = register_plasma_shortcut().await?;
    clean_host_env(context);
    let uri = format!("systemsettings://kcm_keys/{id}");
    gio::AppInfo::launch_default_for_uri_future(&uri, Some(context))
        .await
        .map_err(|error| format!("Could not open Plasma’s Shortcuts settings. {error}"))
}

fn write_atomic(path: &Path, content: &[u8]) -> Result<(), String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let directory = path
        .parent()
        .ok_or_else(|| "Missing destination directory".to_string())?;
    let result = (|| -> io::Result<()> {
        fs::create_dir_all(directory)?;
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temporary = path.with_extension(format!("tmp-{}-{sequence}", std::process::id()));
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        let result = output
            .write_all(content)
            .and_then(|()| output.sync_all())
            .and_then(|()| fs::rename(&temporary, path));
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result
    })();
    result.map_err(|error| format!("{}: {error}", path.display()))
}

fn remove_file(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

fn shortcut_command(executable: &Path) -> Result<String, String> {
    let argument = glib::shell_quote(executable_name(executable)?);
    Ok(format!("{} --search", argument.to_string_lossy()))
}

/// Canonicalize aliases used by GTK and GNOME settings for matching chords.
fn accelerator(binding: &str) -> Option<(gdk::ModifierType, gdk::Key)> {
    use gdk::ModifierType as Mod;
    if binding.contains('\0') {
        return None;
    }
    let mut remainder = binding.trim();
    let mut modifiers = Mod::empty();
    while let Some(tag) = remainder.strip_prefix('<') {
        let (name, rest) = tag.split_once('>')?;
        modifiers |= match name.to_ascii_lowercase().as_str() {
            "shift" => Mod::SHIFT_MASK,
            "control" | "ctrl" | "ctl" | "primary" => Mod::CONTROL_MASK,
            "alt" | "mod1" => Mod::ALT_MASK,
            "super" | "mod4" => Mod::SUPER_MASK,
            "meta" => Mod::META_MASK,
            "hyper" => Mod::HYPER_MASK,
            _ => return None,
        };
        remainder = rest;
    }
    let key = gdk::Key::from_name(remainder)?.to_lower();
    Some((modifiers, key))
}

fn parse_shortcut(binding: &str) -> Result<(gdk::ModifierType, gdk::Key), String> {
    let (modifiers, key) = accelerator(binding)
        .ok_or_else(|| "Use a keyboard shortcut such as Super + Space.".to_string())?;
    if (modifiers - gdk::ModifierType::SHIFT_MASK).is_empty() || LOCK_BUTTONS.contains(&key) {
        return Err("Choose a key with Super, Ctrl, or another non-Shift modifier.".into());
    }
    Ok((modifiers, key))
}

struct Keyboard {
    source: gio::SettingsSchemaSource,
    backend: Option<gio::SettingsBackend>,
    media: gio::Settings,
    windows: gio::Settings,
    shortcut: gio::Settings,
}

impl Keyboard {
    fn new(backend: Option<gio::SettingsBackend>) -> Result<Self, String> {
        let source = gio::SettingsSchemaSource::default().ok_or_else(schema_error)?;
        let media = required_settings(&source, backend.as_ref(), MEDIA, None)?;
        let windows = required_settings(&source, backend.as_ref(), WINDOWS, None)?;
        let shortcut = required_settings(&source, backend.as_ref(), CUSTOM, Some(CUSTOM_PATH))?;
        Ok(Self {
            source,
            backend,
            media,
            windows,
            shortcut,
        })
    }

    fn custom_paths(&self) -> Vec<String> {
        self.media
            .strv(CUSTOM_LIST)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    fn competing_custom(
        &self,
        chord: (gdk::ModifierType, gdk::Key),
    ) -> Result<Option<String>, String> {
        for path in self.custom_paths() {
            if path == CUSTOM_PATH || !valid_settings_path(&path) {
                continue;
            }
            let custom =
                required_settings(&self.source, self.backend.as_ref(), CUSTOM, Some(&path))?;
            if accelerator(&custom.string("binding")) == Some(chord) {
                let name = custom.string("name");
                return Ok(Some(if name.trim().is_empty() {
                    "a custom shortcut".into()
                } else {
                    name.to_string()
                }));
            }
        }
        Ok(None)
    }

    fn conflict(&self, chord: (gdk::ModifierType, gdk::Key)) -> Result<Option<String>, String> {
        if let Some(name) = self.competing_custom(chord)? {
            return Err(format!(
                "This shortcut is already assigned to {name}. Choose a different shortcut."
            ));
        }
        let mut layout_conflicts = Vec::new();
        for id in [
            WINDOWS,
            MEDIA,
            "org.gnome.shell.keybindings",
            "org.gnome.mutter.keybindings",
            "org.gnome.mutter.wayland.keybindings",
        ] {
            let Some(schema) = self.source.lookup(id, true) else {
                continue;
            };
            let settings = gio::Settings::new_full(&schema, self.backend.as_ref(), None);
            for key in schema.list_keys() {
                let value = settings.value(&key);
                let matches = match value.type_().as_str() {
                    "s" => value.str().and_then(accelerator) == Some(chord),
                    "as" => settings
                        .strv(&key)
                        .iter()
                        .any(|binding| accelerator(binding) == Some(chord)),
                    _ => false,
                };
                if !matches {
                    continue;
                }
                let label = schema
                    .key(&key)
                    .summary()
                    .map_or_else(|| key.replace('-', " "), |text| text.to_string());
                if id == WINDOWS && LAYOUT_KEYS.contains(&key.as_str()) {
                    layout_conflicts.push(label);
                } else {
                    return Err(format!(
                        "GNOME uses this shortcut for {label}. Choose a different shortcut."
                    ));
                }
            }
        }
        Ok((!layout_conflicts.is_empty()).then(|| layout_conflicts.join(" and ")))
    }

    fn current(&self) -> Option<String> {
        if !self.custom_paths().iter().any(|path| path == CUSTOM_PATH) {
            return None;
        }
        let value = self.shortcut.string("binding");
        (!value.is_empty()).then(|| value.to_string())
    }
}

fn valid_settings_path(path: &str) -> bool {
    path.starts_with('/') && path.ends_with('/') && !path.contains("//") && !path.contains('\0')
}

fn schema_error() -> String {
    "GNOME keyboard shortcut settings are unavailable on this desktop.".to_string()
}

fn required_settings(
    source: &gio::SettingsSchemaSource,
    backend: Option<&gio::SettingsBackend>,
    id: &str,
    path: Option<&str>,
) -> Result<gio::Settings, String> {
    let schema = source.lookup(id, true).ok_or_else(schema_error)?;
    Ok(gio::Settings::new_full(&schema, backend, path))
}

pub fn current_shortcut() -> Result<Option<String>, String> {
    Ok(Keyboard::new(None)?.current())
}

/// Returns a layout action that can be replaced. Other conflicts return an error.
pub fn shortcut_conflict(binding: &str) -> Result<Option<String>, String> {
    Keyboard::new(None)?.conflict(parse_shortcut(binding)?)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Displacement {
    binding: String,
    key: String,
    before: Vec<String>,
    after: Vec<String>,
    was_default: bool,
}

#[derive(Deserialize)]
struct LegacySnapshot {
    before: Vec<String>,
    after: Vec<String>,
    was_default: bool,
}

struct ShortcutState {
    directory: PathBuf,
}

impl ShortcutState {
    fn user() -> Self {
        let directory = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| glib::home_dir().join(".local/state"));
        Self {
            directory: directory.join("searchup"),
        }
    }

    fn read(&self) -> Result<Vec<Displacement>, String> {
        match fs::read(self.directory.join("bindings.json")) {
            Ok(content) => serde_json::from_slice(&content)
                .map_err(|error| format!("Could not read saved shortcuts: {error}")),
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.to_string()),
            Err(_) => match fs::read(self.directory.join("shortcut.json")) {
                Ok(content) => {
                    let legacy: LegacySnapshot = serde_json::from_slice(&content)
                        .map_err(|error| format!("Could not read saved shortcuts: {error}"))?;
                    Ok(vec![Displacement {
                        binding: "<Super>space".into(),
                        key: LAYOUT_KEYS[0].into(),
                        before: legacy.before,
                        after: legacy.after,
                        was_default: legacy.was_default,
                    }])
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
                Err(error) => Err(error.to_string()),
            },
        }
    }

    fn write(&self, displacements: &[Displacement]) -> Result<(), String> {
        let path = self.directory.join("bindings.json");
        if displacements.is_empty() {
            remove_file(&self.directory.join("shortcut.json"))?;
            return remove_file(&path);
        }
        let content = serde_json::to_vec(displacements).map_err(|error| error.to_string())?;
        write_atomic(&path, &content)?;
        remove_file(&self.directory.join("shortcut.json"))
    }
}

struct LayoutUpdate {
    key: &'static str,
    previous: Option<glib::Variant>,
    target: Vec<String>,
    reset: bool,
}

fn plan_layout_changes(
    keyboard: &Keyboard,
    saved: &[Displacement],
    proposed: Option<&str>,
) -> Result<(Vec<LayoutUpdate>, Vec<Displacement>), String> {
    let chord = proposed.and_then(accelerator);
    let mut updates = Vec::new();
    let mut displacements = Vec::new();
    for key in LAYOUT_KEYS {
        let previous = keyboard.windows.user_value(key);
        let current: Vec<String> = keyboard
            .windows
            .strv(key)
            .iter()
            .map(ToString::to_string)
            .collect();
        let mut baseline = current.clone();
        let mut was_default = previous.is_none();
        for record in saved
            .iter()
            .rev()
            .filter(|saved| saved.key == key && saved.after == current)
        {
            if let Some(displaced) = accelerator(&record.binding)
                && keyboard.competing_custom(displaced)?.is_none()
            {
                baseline = record.before.clone();
                was_default = record.was_default;
                break;
            }
        }
        let mut target = baseline.clone();
        if let Some(chord) = chord {
            target.retain(|binding| accelerator(binding) != Some(chord));
        }
        let reset = target == baseline && was_default;
        if let Some(binding) = proposed.filter(|_| target != baseline) {
            displacements.push(Displacement {
                binding: binding.to_owned(),
                key: key.into(),
                before: baseline,
                after: target.clone(),
                was_default,
            });
        }
        if target != current {
            ensure_writable(&keyboard.windows, &[key])?;
            updates.push(LayoutUpdate {
                key,
                previous,
                target,
                reset,
            });
        }
    }
    Ok((updates, displacements))
}

fn ensure_writable(settings: &gio::Settings, keys: &[&str]) -> Result<(), String> {
    if keys.iter().all(|key| settings.is_writable(key)) {
        Ok(())
    } else {
        Err("GNOME marked the shortcut settings as read-only.".into())
    }
}

fn set_layout(settings: &gio::Settings, updates: &[LayoutUpdate]) -> Result<(), String> {
    settings.delay();
    for update in updates {
        if update.reset {
            settings.reset(update.key);
        } else if let Err(error) = settings.set_strv(update.key, update.target.as_slice()) {
            settings.revert();
            return Err(error.to_string());
        }
    }
    settings.apply();
    Ok(())
}

fn configure_shortcut(
    keyboard: &Keyboard,
    state: &ShortcutState,
    replacement: Option<(&str, &str)>,
) -> Result<(), String> {
    let saved = state.read()?;
    let (updates, final_state) =
        plan_layout_changes(keyboard, &saved, replacement.map(|(binding, _)| binding))?;
    let mut paths = keyboard.custom_paths();
    let shortcut_existed = paths.iter().any(|path| path == CUSTOM_PATH);
    if replacement.is_some() || shortcut_existed {
        ensure_writable(&keyboard.shortcut, &["name", "command", "binding"])?;
    }
    if replacement.is_some() != shortcut_existed {
        ensure_writable(&keyboard.media, &[CUSTOM_LIST])?;
    }

    // Save both snapshots until the settings transition finishes, so a retry can
    // restore either set of substitutions after an interrupted write.
    if !final_state.is_empty() {
        let mut pending = saved.clone();
        pending.extend(final_state.iter().cloned());
        state.write(&pending)?;
    }
    set_layout(&keyboard.windows, &updates)?;

    let fields = ["name", "command", "binding"];
    let original = fields.map(|key| keyboard.shortcut.user_value(key));
    let original_paths = paths.clone();
    let result = (|| -> Result<(), String> {
        keyboard.shortcut.delay();
        if let Some((binding, command)) = replacement {
            keyboard
                .shortcut
                .set_string("name", "SearchUp")
                .map_err(|error| error.to_string())?;
            keyboard
                .shortcut
                .set_string("command", command)
                .map_err(|error| error.to_string())?;
            keyboard
                .shortcut
                .set_string("binding", binding)
                .map_err(|error| error.to_string())?;
            if !shortcut_existed {
                paths.push(CUSTOM_PATH.into());
            }
        } else if shortcut_existed {
            for key in fields {
                keyboard.shortcut.reset(key);
            }
            paths.retain(|path| path != CUSTOM_PATH);
        }
        keyboard.shortcut.apply();
        if paths != original_paths {
            keyboard
                .media
                .set_strv(CUSTOM_LIST, paths.as_slice())
                .map_err(|error| error.to_string())?;
        }
        gio::Settings::sync();
        let expected_binding = replacement.map(|(binding, _)| binding);
        if keyboard.current().as_deref() != expected_binding
            || updates.iter().any(|update| {
                if update.reset {
                    return keyboard.windows.user_value(update.key).is_some();
                }
                !keyboard
                    .windows
                    .strv(update.key)
                    .iter()
                    .eq(update.target.iter().map(String::as_str))
            })
        {
            return Err("GNOME could not save the SearchUp shortcut.".into());
        }
        Ok(())
    })();
    if let Err(error) = result {
        keyboard.shortcut.revert();
        for (key, value) in fields.into_iter().zip(original) {
            restore_setting(&keyboard.shortcut, key, value.as_ref());
        }
        keyboard.shortcut.apply();
        if paths != original_paths {
            let _ = keyboard
                .media
                .set_strv(CUSTOM_LIST, original_paths.as_slice());
        }
        for update in updates {
            restore_setting(&keyboard.windows, update.key, update.previous.as_ref());
        }
        keyboard.windows.apply();
        gio::Settings::sync();
        return Err(error);
    }
    state.write(&final_state)
}

fn restore_setting(settings: &gio::Settings, key: &str, previous: Option<&glib::Variant>) {
    if let Some(value) = previous {
        let _ = settings.set_value(key, value);
    } else {
        settings.reset(key);
    }
}

pub fn set_shortcut(executable: &Path, binding: &str, replace: bool) -> Result<(), String> {
    let binding = binding.trim();
    let chord = parse_shortcut(binding)?;
    let keyboard = Keyboard::new(None)?;
    if let Some(action) = keyboard.conflict(chord)?
        && !replace
    {
        return Err(format!(
            "Confirm before replacing the shortcut for {action}."
        ));
    }
    configure_shortcut(
        &keyboard,
        &ShortcutState::user(),
        Some((binding, &shortcut_command(executable)?)),
    )
}

pub fn remove_shortcut() -> Result<(), String> {
    configure_shortcut(&Keyboard::new(None)?, &ShortcutState::user(), None)
}

pub fn uninstall() -> Result<(), String> {
    let state = ShortcutState::user();
    match Keyboard::new(None) {
        Ok(keyboard) => configure_shortcut(&keyboard, &state, None)?,
        Err(error) if is_gnome() || !state.read()?.is_empty() => return Err(error),
        Err(_) => {}
    }
    remove_file(&autostart_entry())?;
    remove_file(&activation_service())?;
    remove_file(&menu_entry())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_equivalent_shortcuts() {
        assert_eq!(
            accelerator("<Primary><Mod4>A"),
            accelerator("<Super><Ctrl>a")
        );
        assert!(parse_shortcut("<Super>space").is_ok());
        assert!(parse_shortcut("<Super>Super_L").is_err());
        assert!(parse_shortcut("<Shift>a").is_err());
    }

    #[test]
    fn separates_desktop_entry_and_gnome_command_quoting() {
        let path = Path::new("/some dir/𝛂 $'100%\\SearchUp");
        let arguments = glib::shell_parse_argv(shortcut_command(path).unwrap()).unwrap();
        assert_eq!(
            arguments,
            [path.as_os_str(), std::ffi::OsStr::new("--search")]
        );
        let entry = desktop_entry(path, false).unwrap();
        assert!(entry.contains("100%%"));
        assert!(entry.contains("Actions=Search;"));
        let file = glib::KeyFile::new();
        file.load_from_data(&entry, glib::KeyFileFlags::NONE)
            .unwrap();
        assert!(file.boolean("Desktop Entry", "DBusActivatable").unwrap());
        assert_eq!(
            file.string("Desktop Action Search", "X-KDE-Shortcuts")
                .unwrap(),
            "Meta+Space"
        );
        assert!(
            desktop_entry(path, true)
                .unwrap()
                .contains(" --background\n")
        );
    }

    #[test]
    fn terminal_command_preserves_the_executable_as_one_argument() {
        let path = Path::new("/some dir/𝛂 $'100%u\\SearchUp");
        let command = terminal_command(path).unwrap();
        assert!(command.contains("100%%u"));
        let arguments = glib::shell_parse_argv(command.replace("%%", "%")).unwrap();
        assert_eq!(arguments, [path.as_os_str(), std::ffi::OsStr::new("--tui")]);
    }

    #[test]
    fn changing_shortcut_restores_only_the_displaced_layout_chord() {
        let Ok(keyboard) = Keyboard::new(Some(gio::memory_settings_backend_new())) else {
            return;
        };
        let directory =
            std::env::temp_dir().join(format!("searchup-shortcut-test-{}", std::process::id()));
        let state = ShortcutState { directory };
        keyboard
            .windows
            .set_strv(LAYOUT_KEYS[0], ["<Super>space", "<Ctrl>F8", "XF86Keyboard"])
            .unwrap();
        configure_shortcut(
            &keyboard,
            &state,
            Some(("<Super>space", "searchup --search")),
        )
        .unwrap();
        assert_eq!(
            keyboard
                .windows
                .strv(LAYOUT_KEYS[0])
                .iter()
                .collect::<Vec<_>>(),
            ["<Ctrl>F8", "XF86Keyboard"]
        );
        configure_shortcut(&keyboard, &state, Some(("<Ctrl>F8", "searchup --search"))).unwrap();
        assert_eq!(
            keyboard
                .windows
                .strv(LAYOUT_KEYS[0])
                .iter()
                .collect::<Vec<_>>(),
            ["<Super>space", "XF86Keyboard"]
        );
        configure_shortcut(&keyboard, &state, None).unwrap();
        assert_eq!(
            keyboard
                .windows
                .strv(LAYOUT_KEYS[0])
                .iter()
                .collect::<Vec<_>>(),
            ["<Super>space", "<Ctrl>F8", "XF86Keyboard"]
        );
        assert!(keyboard.current().is_none());
        fs::remove_dir(state.directory).unwrap();
    }

    #[test]
    fn detects_layout_conflicts_and_preserves_other_custom_shortcuts() {
        let Ok(keyboard) = Keyboard::new(Some(gio::memory_settings_backend_new())) else {
            return;
        };
        let chord = parse_shortcut("<Super>space").unwrap();
        keyboard
            .windows
            .set_strv(LAYOUT_KEYS[0], ["<Super>space"])
            .unwrap();
        assert!(keyboard.conflict(chord).unwrap().is_some());

        let path = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom1/";
        let other = required_settings(
            &keyboard.source,
            keyboard.backend.as_ref(),
            CUSTOM,
            Some(path),
        )
        .unwrap();
        other.set_string("name", "Other app").unwrap();
        other.set_string("binding", "<Mod4>space").unwrap();
        keyboard.media.set_strv(CUSTOM_LIST, [path]).unwrap();
        assert!(keyboard.conflict(chord).unwrap_err().contains("Other app"));
    }
}
