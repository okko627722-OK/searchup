use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const APP_ID: &str = "org.searchup.SearchUp";
pub const MIN_LAUNCHER_OPACITY: u8 = 70;
pub const MAX_PINS: usize = 8;
const DEFAULT_LAUNCHER_SIZE: (i32, i32) = (920, 600);

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LauncherTheme {
    #[default]
    Aurora,
    Graphite,
    Glacier,
    Evergreen,
    Orchid,
}

impl LauncherTheme {
    pub const OPTIONS: [(Self, &'static str); 5] = [
        (Self::Aurora, "Aurora"),
        (Self::Graphite, "Graphite"),
        (Self::Glacier, "Glacier"),
        (Self::Evergreen, "Evergreen"),
        (Self::Orchid, "Orchid"),
    ];
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PinTarget {
    App(String),
    File(PathBuf),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pin {
    pub alias: String,
    pub title: String,
    pub target: PinTarget,
}

impl Pin {
    pub fn parse_alias(input: &str) -> Option<String> {
        let input = input.trim();
        let alias = input.strip_prefix('@').unwrap_or(input);
        (alias
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            && alias.len() <= 32
            && alias.bytes().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, b'-' | b'_')
            }))
        .then(|| alias.to_ascii_lowercase())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub roots: Vec<PathBuf>,
    pub ai_provider: String,
    pub launcher_opacity: u8,
    pub launcher_size: Option<(i32, i32)>,
    pub launcher_theme: LauncherTheme,
    pub run_in_terminal: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<Pin>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            roots: default_roots(),
            ai_provider: "claude".into(),
            launcher_opacity: 100,
            launcher_size: None,
            launcher_theme: LauncherTheme::default(),
            run_in_terminal: false,
            pins: Vec::new(),
        }
    }
}

impl Config {
    pub fn load() -> Result<Self, String> {
        match fs::read(config_path()) {
            Ok(data) => serde_json::from_slice(&data).map_err(|error| error.to_string()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.to_string()),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let encoded = serde_json::to_vec_pretty(self).map_err(|error| error.to_string())?;
        write_private(&config_path(), &encoded).map_err(|error| error.to_string())
    }

    pub fn expanded_roots(&self) -> Vec<PathBuf> {
        self.roots.iter().map(|path| expand_home(path)).collect()
    }

    pub fn find_pin(&self, input: &str) -> Option<&Pin> {
        let alias = input.trim().strip_prefix('@')?;
        self.pins
            .iter()
            .find(|pin| pin.alias.eq_ignore_ascii_case(alias))
    }

    pub fn launcher_opacity(&self) -> u8 {
        self.launcher_opacity.clamp(MIN_LAUNCHER_OPACITY, 100)
    }

    pub fn launcher_size(&self) -> (i32, i32) {
        self.launcher_size
            .filter(|&(width, height)| width > 0 && height > 0)
            .unwrap_or(DEFAULT_LAUNCHER_SIZE)
    }
}

pub fn config_home() -> PathBuf {
    xdg_path("XDG_CONFIG_HOME", ".config")
}

pub fn cache_home() -> PathBuf {
    xdg_path("XDG_CACHE_HOME", ".cache")
}

fn config_path() -> PathBuf {
    config_home().join("searchup/config.json")
}

fn xdg_path(variable: &str, fallback: &str) -> PathBuf {
    env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home().join(fallback))
}

pub fn home() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub fn expand_home(path: &Path) -> PathBuf {
    path.strip_prefix("~")
        .map(|rest| home().join(rest))
        .unwrap_or_else(|_| path.to_owned())
}

pub fn short_path(path: &Path) -> String {
    path.strip_prefix(home())
        .map(|rest| Path::new("~").join(rest))
        .unwrap_or_else(|_| path.to_owned())
        .to_string_lossy()
        .into_owned()
}

fn default_roots() -> Vec<PathBuf> {
    let definitions = fs::read_to_string(config_home().join("user-dirs.dirs")).unwrap_or_default();
    let home = home();
    let mut roots = Vec::new();
    for (key, fallback) in [
        ("DESKTOP", "Desktop"),
        ("DOCUMENTS", "Documents"),
        ("DOWNLOAD", "Downloads"),
        ("PICTURES", "Pictures"),
        ("MUSIC", "Music"),
        ("VIDEOS", "Videos"),
    ] {
        let prefix = format!("XDG_{key}_DIR=");
        let configured = definitions
            .lines()
            .find_map(|line| line.trim().strip_prefix(&prefix));
        let path = configured
            .and_then(|value| value.strip_prefix('"')?.strip_suffix('"'))
            .map(|value| {
                if let Some(relative) = value.strip_prefix("$HOME/") {
                    home.join(relative)
                } else if value == "$HOME" {
                    home.clone()
                } else {
                    PathBuf::from(value)
                }
            })
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home.join(fallback));
        if path != home && !roots.contains(&path) && path.is_dir() {
            roots.push(path);
        }
    }
    roots
}

pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Missing parent directory"))?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config");
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(".{file_name}.{}.{sequence}", std::process::id()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        file.write_all(data)?;
        file.sync_all()?;
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_appearance_is_compatible_with_existing_settings() {
        let previous: Config =
            serde_json::from_str(r#"{"roots":[],"ai_provider":"gemini"}"#).unwrap();
        assert!(previous.roots.is_empty());
        assert_eq!(previous.ai_provider, "gemini");
        assert_eq!(previous.launcher_opacity(), 100);
        assert_eq!(previous.launcher_size(), (920, 600));
        assert_eq!(previous.launcher_theme, LauncherTheme::Aurora);
        assert!(!previous.run_in_terminal);
        assert!(previous.pins.is_empty());

        let saved = Config {
            launcher_size: Some((1000, 650)),
            launcher_opacity: 77,
            launcher_theme: LauncherTheme::Glacier,
            run_in_terminal: true,
            ..previous
        };
        let restored: Config =
            serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
        assert_eq!(restored.launcher_size(), (1000, 650));
        assert_eq!(restored.launcher_opacity(), 77);
        assert_eq!(restored.launcher_theme, LauncherTheme::Glacier);
        assert!(restored.run_in_terminal);
    }

    #[test]
    fn saved_pins_match_only_exact_shortcut_names() {
        let config = Config {
            pins: vec![Pin {
                alias: Pin::parse_alias(" @Work-1 ").unwrap(),
                title: "Work folder".into(),
                target: PinTarget::File("/tmp/work".into()),
            }],
            ..Config::default()
        };
        let restored: Config =
            serde_json::from_slice(&serde_json::to_vec(&config).unwrap()).unwrap();
        let pin = restored.find_pin(" @WORK-1 ").unwrap();
        assert_eq!(pin.alias, "work-1");
        assert_eq!(pin.target, config.pins[0].target);
        for input in ["work-1", "@work", "@work-1 docs", "@unknown"] {
            assert!(restored.find_pin(input).is_none());
        }
        for input in ["", "@", "@_work", "@two words", "@@work", "é"] {
            assert!(Pin::parse_alias(input).is_none());
        }
        assert!(Pin::parse_alias(&"a".repeat(32)).is_some());
        assert!(Pin::parse_alias(&"a".repeat(33)).is_none());
    }
}
