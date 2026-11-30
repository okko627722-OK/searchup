//! SQLite-backed local file search with a sleeping, event-driven writer.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, bounded, select_biased, unbounded};
use notify::event::{AccessKind, AccessMode};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use quick_xml::Reader;
use quick_xml::events::Event as XmlEvent;
use rusqlite::{Connection, OpenFlags, params, params_from_iter};
use zip::ZipArchive;

pub const INDEX_FILE: &str = "index-v2.sqlite3";

const TEXT_EXTENSIONS: &[&str] = &[
    "txt", "md", "rst", "log", "csv", "tsv", "json", "jsonl", "yaml", "yml", "toml", "ini", "conf",
    "xml", "html", "css", "js", "ts", "py", "sh", "rs", "go", "java", "c", "cpp", "tex",
];
const DOCUMENT_EXTENSIONS: &[&str] = &[
    "pdf", "doc", "docx", "odt", "rtf", "epub", "pptx", "xlsx", "ods",
];
const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "gif", "bmp", "avif", "tif", "tiff", "heic", "svg",
];
const AUDIO_EXTENSIONS: &[&str] = &["mp3", "ogg", "opus", "wav", "flac", "m4a", "aac"];
const VIDEO_EXTENSIONS: &[&str] = &["mp4", "mkv", "webm", "mov", "avi", "m4v"];
const IGNORED_DIRECTORIES: &[&str] = &["node_modules", "__pycache__", "venv", "snap"];
const BODY_LIMIT: usize = 64 * 1024;
const WRITE_BATCH_SIZE: usize = 128;
const EVENT_BATCH_TIME: Duration = Duration::from_millis(125);

const SCHEMA: &str = "
    PRAGMA journal_mode=WAL;
    PRAGMA synchronous=NORMAL;
    CREATE TABLE IF NOT EXISTS files (
        id INTEGER PRIMARY KEY,
        path TEXT NOT NULL UNIQUE,
        name TEXT NOT NULL,
        kind INTEGER NOT NULL,
        fingerprint TEXT NOT NULL,
        modified INTEGER NOT NULL,
        body TEXT NOT NULL
    );
    CREATE VIRTUAL TABLE IF NOT EXISTS bodies USING fts5(
        body, content='files', content_rowid='id',
        tokenize='unicode61 remove_diacritics 2', prefix='2 3'
    );
    CREATE VIRTUAL TABLE IF NOT EXISTS names USING fts5(
        name, content='files', content_rowid='id', tokenize='trigram'
    );
    CREATE TRIGGER IF NOT EXISTS files_insert AFTER INSERT ON files BEGIN
        INSERT INTO names(rowid, name) VALUES (new.id, new.name);
        INSERT INTO bodies(rowid, body) VALUES (new.id, new.body);
    END;
    CREATE TRIGGER IF NOT EXISTS files_update AFTER UPDATE ON files BEGIN
        INSERT INTO names(names, rowid, name) VALUES ('delete', old.id, old.name);
        INSERT INTO bodies(bodies, rowid, body) VALUES ('delete', old.id, old.body);
        INSERT INTO names(rowid, name) VALUES (new.id, new.name);
        INSERT INTO bodies(rowid, body) VALUES (new.id, new.body);
    END;
    CREATE TRIGGER IF NOT EXISTS files_delete AFTER DELETE ON files BEGIN
        INSERT INTO names(names, rowid, name) VALUES ('delete', old.id, old.name);
        INSERT INTO bodies(bodies, rowid, body) VALUES ('delete', old.id, old.body);
    END;
";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i64)]
pub enum FileKind {
    Directory = 1,
    Document,
    Image,
    Audio,
    Video,
    Pdf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileHit {
    pub path: PathBuf,
    pub directory: bool,
    pub snippet: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexStatus {
    Indexing,
    Ready {
        files: usize,
        warning: Option<String>,
    },
    Error(String),
}

#[derive(Clone)]
pub struct Index(Arc<IndexHandle>);

struct IndexHandle {
    database: PathBuf,
    initialized: Arc<AtomicBool>,
    status: Arc<Status>,
    commands: Sender<IndexCommand>,
    reader: Mutex<Option<IndexReader>>,
}

type StatusListener = Arc<dyn Fn(IndexStatus) + Send + Sync>;

struct Status(Mutex<(IndexStatus, Vec<StatusListener>)>);

impl Status {
    fn set(&self, status: IndexStatus) {
        let listeners = {
            let mut state = self.0.lock().unwrap();
            state.0 = status.clone();
            state.1.clone()
        };
        for listener in listeners {
            listener(status.clone());
        }
    }
}

enum IndexCommand {
    SetRoots(Vec<PathBuf>),
    Refresh,
}

impl Index {
    pub fn start(database: PathBuf, roots: Vec<PathBuf>) -> Self {
        let (commands, receive_commands) = unbounded();
        let handle = Arc::new(IndexHandle {
            database: database.clone(),
            initialized: Arc::new(AtomicBool::new(false)),
            status: Arc::new(Status(Mutex::new((IndexStatus::Indexing, Vec::new())))),
            commands,
            reader: Mutex::new(None),
        });
        let initialized = Arc::clone(&handle.initialized);
        let status = Arc::clone(&handle.status);
        if let Err(error) = thread::Builder::new()
            .name("searchup-index".into())
            .spawn(move || {
                run_worker(database, roots, receive_commands, initialized, status);
            })
        {
            handle.status.set(IndexStatus::Error(error.to_string()));
        }
        Self(handle)
    }

    pub fn set_roots(&self, roots: Vec<PathBuf>) {
        let _ = self.0.commands.send(IndexCommand::SetRoots(roots));
    }

    pub fn refresh(&self) {
        let _ = self.0.commands.send(IndexCommand::Refresh);
    }

    pub fn status(&self) -> IndexStatus {
        self.0.status.0.lock().unwrap().0.clone()
    }

    /// Subscribe to worker updates and return the current status in the same operation.
    pub fn on_status(&self, listener: impl Fn(IndexStatus) + Send + Sync + 'static) -> IndexStatus {
        let mut status = self.0.status.0.lock().unwrap();
        status.1.push(Arc::new(listener));
        status.0.clone()
    }

    /// Run from the search worker. The reader reuses its connection across queries.
    pub fn search(
        &self,
        text: &str,
        kind: Option<FileKind>,
        limit: usize,
    ) -> rusqlite::Result<Vec<FileHit>> {
        if !self.0.initialized.load(Ordering::Acquire) {
            return Ok(Vec::new());
        }
        let mut reader = self.0.reader.lock().unwrap();
        if reader.is_none() {
            *reader = Some(IndexReader::open(&self.0.database)?);
        }
        reader.as_ref().unwrap().search(text, kind, limit)
    }
}

pub struct IndexReader(Connection);

impl IndexReader {
    pub fn open(database: &Path) -> rusqlite::Result<Self> {
        let connection = Connection::open_with_flags(
            database,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        connection.busy_timeout(Duration::from_millis(300))?;
        Ok(Self(connection))
    }

    pub fn search(
        &self,
        text: &str,
        kind: Option<FileKind>,
        limit: usize,
    ) -> rusqlite::Result<Vec<FileHit>> {
        search_files(&self.0, text, kind, limit)
    }
}

fn run_worker(
    database: PathBuf,
    initial_roots: Vec<PathBuf>,
    commands: Receiver<IndexCommand>,
    initialized: Arc<AtomicBool>,
    status: Arc<Status>,
) {
    let (event_sender, events) = bounded::<notify::Result<Event>>(4096);
    let overflow = Arc::new(AtomicBool::new(false));
    let event_overflow = Arc::clone(&overflow);
    let watcher_sender = event_sender.clone();
    let watched_database = database.clone();
    let watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        // The indexer's own read and directory open operations are also visible to inotify.
        if let Ok(event) = &event {
            if matches!(event.kind, EventKind::Access(access)
                if access != AccessKind::Close(AccessMode::Write))
            {
                return;
            }
            if !event.need_rescan()
                && !event.paths.is_empty()
                && event
                    .paths
                    .iter()
                    .all(|path| is_database_path(&watched_database, path))
            {
                return;
            }
        }
        if watcher_sender.try_send(event).is_err() {
            event_overflow.store(true, Ordering::Release);
        }
    });
    let mut work = Worker {
        database,
        roots: normalize_roots(initial_roots),
        connection: None,
        initialized,
        status,
        watchers: Watches::new(watcher),
    };
    work.refresh();
    loop {
        // Retain the sender so that the receiver can still sleep if watching is unavailable.
        let _keep_open = &event_sender;
        select_biased! {
            recv(commands) -> command => match command {
                Ok(IndexCommand::SetRoots(roots)) => {
                    work.roots = normalize_roots(roots);
                    work.refresh();
                }
                Ok(IndexCommand::Refresh) => work.refresh(),
                Err(_) => return,
            },
            recv(events) -> event => if let Ok(event) = event {
                work.handle_events(event, &events, &overflow);
            },
        }
    }
}

struct Worker {
    database: PathBuf,
    roots: Vec<PathBuf>,
    connection: Option<Connection>,
    initialized: Arc<AtomicBool>,
    status: Arc<Status>,
    watchers: Watches,
}

impl Worker {
    fn refresh(&mut self) {
        self.status.set(IndexStatus::Indexing);
        if self.connection.is_none() {
            match open_writer(&self.database) {
                Ok(connection) => {
                    self.connection = Some(connection);
                    self.initialized.store(true, Ordering::Release);
                }
                Err(error) => {
                    self.status.set(IndexStatus::Error(error.to_string()));
                    return;
                }
            }
        }
        self.watchers.warnings.clear();
        let connection = self.connection.as_mut().unwrap();
        let result = (|| {
            let previous = previous_entries(connection, None)?;
            let mut scan = Scan::new(connection, &self.database, previous);
            let mut desired = HashSet::new();
            for root in &self.roots {
                self.watchers.watch_parent(root, &mut desired);
                scan.walk(root, false, &mut self.watchers, &mut desired)?;
            }
            self.watchers.retain(|path| desired.contains(path));
            scan.finish()
        })();
        self.publish_status(result.map_err(|error| error.to_string()));
    }

    fn handle_events(
        &mut self,
        first: notify::Result<Event>,
        events: &Receiver<notify::Result<Event>>,
        overflow: &AtomicBool,
    ) {
        let mut paths = BTreeSet::new();
        let mut rescan = false;
        let deadline = Instant::now() + EVENT_BATCH_TIME;
        let batch = std::iter::once(first).chain(std::iter::from_fn(|| {
            (Instant::now() < deadline)
                .then(|| events.recv_deadline(deadline).ok())
                .flatten()
        }));
        let mut watch_error = false;
        for event in batch {
            match event {
                Ok(event) => {
                    rescan |= event.need_rescan();
                    paths.extend(event.paths);
                }
                Err(error) => {
                    watch_error = true;
                    self.watchers.warn(error.to_string());
                }
            }
        }
        rescan |= overflow.swap(false, Ordering::AcqRel);
        rescan |= paths
            .iter()
            .any(|path| self.roots.iter().any(|root| root.starts_with(path)));
        if rescan {
            self.refresh();
            return;
        }

        let Some(connection) = self.connection.as_mut() else {
            return;
        };
        let mut scan = Scan::new(connection, &self.database, HashMap::new());
        let mut covered: Option<PathBuf> = None;
        let mut result = Ok(());
        for path in paths {
            if covered
                .as_ref()
                .is_some_and(|parent| path.starts_with(parent))
                || !self
                    .roots
                    .iter()
                    .any(|root| path.strip_prefix(root).is_ok_and(visible_path))
                || is_database_path(&self.database, &path)
            {
                continue;
            }
            let update = (|| {
                scan.previous
                    .extend(previous_entries(scan.connection, Some(&path))?);
                let mut desired = HashSet::new();
                scan.walk(&path, true, &mut self.watchers, &mut desired)?;
                self.watchers
                    .retain(|existing| !existing.starts_with(&path) || desired.contains(existing));
                Ok::<_, rusqlite::Error>(())
            })();
            if let Err(error) = update {
                result = Err(error.to_string());
                break;
            }
            covered = Some(path);
        }
        if covered.is_some() || watch_error || result.is_err() {
            let result = result.and_then(|()| scan.finish().map_err(|error| error.to_string()));
            self.publish_status(result);
        }
    }

    fn publish_status(&self, result: Result<(), String>) {
        let result = result.and_then(|()| {
            self.connection
                .as_ref()
                .unwrap()
                .query_row("SELECT count(*) FROM files", [], |row| {
                    row.get::<_, usize>(0)
                })
                .map_err(|error| error.to_string())
        });
        self.status.set(match result {
            Ok(files) => IndexStatus::Ready {
                files,
                warning: self.watchers.warning(),
            },
            Err(error) => IndexStatus::Error(error),
        });
    }
}

struct Watches {
    watcher: Option<RecommendedWatcher>,
    unavailable: Option<String>,
    paths: HashMap<PathBuf, (u64, u64)>,
    warnings: Vec<String>,
}

impl Watches {
    fn new(watcher: notify::Result<RecommendedWatcher>) -> Self {
        let (watcher, unavailable) = match watcher {
            Ok(watcher) => (Some(watcher), None),
            Err(error) => (None, Some(error.to_string())),
        };
        Self {
            watcher,
            unavailable,
            paths: HashMap::new(),
            warnings: Vec::new(),
        }
    }

    fn insert(&mut self, path: &Path, metadata: &Metadata, desired: &mut HashSet<PathBuf>) {
        if !desired.insert(path.to_owned()) {
            return;
        }
        let Some(watcher) = self.watcher.as_mut() else {
            return;
        };
        let identity = (metadata.dev(), metadata.ino());
        if self.paths.get(path) == Some(&identity) {
            return;
        }
        if self.paths.remove(path).is_some() {
            let _ = watcher.unwatch(path);
        }
        match watcher.watch(path, RecursiveMode::NonRecursive) {
            Ok(()) => {
                self.paths.insert(path.to_owned(), identity);
            }
            Err(error) => self.warn(format!("{}: {error}", path.display())),
        }
    }

    fn warn(&mut self, warning: String) {
        if self.warnings.len() < 8 {
            self.warnings.push(warning);
        }
    }

    fn watch_parent(&mut self, root: &Path, desired: &mut HashSet<PathBuf>) {
        // A parent watch lets us recover automatically after a search folder is replaced.
        for parent in root.ancestors().skip(1) {
            if let Ok(metadata) = fs::symlink_metadata(parent)
                && metadata.is_dir()
            {
                self.insert(parent, &metadata, desired);
                break;
            }
        }
    }

    fn retain(&mut self, mut retain: impl FnMut(&Path) -> bool) {
        if let Some(watcher) = self.watcher.as_mut() {
            self.paths.retain(|path, _| {
                if retain(path) {
                    true
                } else {
                    let _ = watcher.unwatch(path);
                    false
                }
            });
        }
    }

    fn warning(&self) -> Option<String> {
        self.unavailable
            .as_ref()
            .or_else(|| self.warnings.first())
            .map(|warning| format!("Some folders cannot be watched: {warning}"))
    }
}

fn normalize_roots(roots: Vec<PathBuf>) -> Vec<PathBuf> {
    let candidates = roots
        .into_iter()
        .filter_map(|root| {
            fs::canonicalize(&root)
                .or_else(|_| std::path::absolute(root))
                .ok()
        })
        .collect::<BTreeSet<_>>();
    let mut unique = Vec::<PathBuf>::new();
    for path in candidates {
        if !unique
            .iter()
            .any(|root| path.strip_prefix(root).is_ok_and(visible_path))
        {
            unique.push(path);
        }
    }
    unique
}

fn open_writer(database: &Path) -> Result<Connection, Box<dyn std::error::Error>> {
    if let Some(parent) = database
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
    {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
    }
    if let Err(error) = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(database)
        && error.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(error.into());
    }
    let connection = Connection::open(database)?;
    connection.busy_timeout(Duration::from_secs(1))?;
    connection.execute_batch(SCHEMA)?;
    Ok(connection)
}

fn visible_path(path: &Path) -> bool {
    path.iter().all(|component| {
        component
            .to_str()
            .is_some_and(|name| !name.starts_with('.') && !IGNORED_DIRECTORIES.contains(&name))
    })
}

fn is_database_path(database: &Path, path: &Path) -> bool {
    path == database
        || (path.parent() == database.parent()
            && path
                .file_name()
                .zip(database.file_name())
                .is_some_and(|(name, db_name)| {
                    name.to_str()
                        .zip(db_name.to_str())
                        .is_some_and(|(name, db_name)| {
                            name.strip_prefix(db_name).is_some_and(|suffix| {
                                matches!(suffix, "-wal" | "-shm" | "-journal")
                            })
                        })
                }))
}

fn previous_entries(
    connection: &Connection,
    subtree: Option<&Path>,
) -> rusqlite::Result<HashMap<String, String>> {
    let parse = |row: &rusqlite::Row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?));
    if let Some(subtree) = subtree {
        let path = subtree.to_str().unwrap_or_default();
        // All descendants sort in the half-open range from "path/" to "path0".
        let mut statement = connection.prepare_cached(
            "SELECT path, fingerprint FROM files WHERE path=?1 OR (path>=?2 AND path<?3)",
        )?;
        statement
            .query_map(params![path, format!("{path}/"), format!("{path}0")], parse)?
            .collect()
    } else {
        let mut statement = connection.prepare("SELECT path, fingerprint FROM files")?;
        statement.query_map([], parse)?.collect()
    }
}

struct PendingEntry {
    path: String,
    name: String,
    kind: i64,
    fingerprint: String,
    modified: i64,
    body: String,
}

struct Scan<'a> {
    connection: &'a mut Connection,
    database: &'a Path,
    previous: HashMap<String, String>,
    pending: Vec<PendingEntry>,
}

impl<'a> Scan<'a> {
    fn new(
        connection: &'a mut Connection,
        database: &'a Path,
        previous: HashMap<String, String>,
    ) -> Self {
        Self {
            connection,
            database,
            previous,
            pending: Vec::new(),
        }
    }

    fn walk(
        &mut self,
        path: &Path,
        include_path: bool,
        watcher: &mut Watches,
        desired: &mut HashSet<PathBuf>,
    ) -> rusqlite::Result<()> {
        let mut pending = vec![(path.to_owned(), include_path)];
        while let Some((path, include)) = pending.pop() {
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if include && !is_database_path(self.database, &path) {
                self.record(&path, &metadata)?;
            }
            if metadata.is_dir() {
                watcher.insert(&path, &metadata, desired);
                if let Ok(entries) = fs::read_dir(&path) {
                    for entry in entries.flatten() {
                        if visible_path(Path::new(&entry.file_name())) {
                            pending.push((entry.path(), true));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn record(&mut self, path: &Path, metadata: &Metadata) -> rusqlite::Result<()> {
        let (Some(location), Some(name)) = (
            path.to_str(),
            path.file_name().and_then(|name| name.to_str()),
        ) else {
            return Ok(());
        };
        if !metadata.is_file() && !metadata.is_dir() {
            return Ok(());
        }
        let fingerprint = format!(
            "{}:{}:{}:{}:{}:{}:{}:{}",
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mode(),
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        );
        if self.previous.remove(location).as_deref() == Some(&fingerprint) {
            return Ok(());
        }
        let suffix = extension(path);
        self.pending.push(PendingEntry {
            path: location.to_owned(),
            name: name.to_lowercase(),
            kind: file_kind(&suffix, metadata.is_dir()).map_or(0, |kind| kind as i64),
            fingerprint,
            modified: metadata.mtime(),
            body: if metadata.is_file() {
                extract_text(path, &suffix, metadata.len())
            } else {
                String::new()
            },
        });
        if self.pending.len() >= WRITE_BATCH_SIZE {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> rusqlite::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let transaction = self.connection.transaction()?;
        {
            let mut statement = transaction.prepare_cached(
                "INSERT INTO files(path, name, kind, fingerprint, modified, body)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(path) DO UPDATE SET name=excluded.name, kind=excluded.kind,
                     fingerprint=excluded.fingerprint, modified=excluded.modified, body=excluded.body",
            )?;
            for entry in self.pending.drain(..) {
                statement.execute(params![
                    entry.path,
                    entry.name,
                    entry.kind,
                    entry.fingerprint,
                    entry.modified,
                    entry.body,
                ])?;
            }
        }
        transaction.commit()
    }

    fn finish(&mut self) -> rusqlite::Result<()> {
        self.flush()?;
        if self.previous.is_empty() {
            return Ok(());
        }
        let transaction = self.connection.transaction()?;
        {
            let mut remove = transaction.prepare_cached("DELETE FROM files WHERE path=?1")?;
            for path in self.previous.keys() {
                remove.execute([path])?;
            }
        }
        transaction.commit()
    }
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|suffix| suffix.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn file_kind(extension: &str, directory: bool) -> Option<FileKind> {
    match extension {
        _ if directory => Some(FileKind::Directory),
        "pdf" => Some(FileKind::Pdf),
        ext if TEXT_EXTENSIONS.contains(&ext) || DOCUMENT_EXTENSIONS.contains(&ext) => {
            Some(FileKind::Document)
        }
        ext if IMAGE_EXTENSIONS.contains(&ext) => Some(FileKind::Image),
        ext if AUDIO_EXTENSIONS.contains(&ext) => Some(FileKind::Audio),
        ext if VIDEO_EXTENSIONS.contains(&ext) => Some(FileKind::Video),
        _ => None,
    }
}

fn search_files(
    connection: &Connection,
    text: &str,
    kind: Option<FileKind>,
    limit: usize,
) -> rusqlite::Result<Vec<FileHit>> {
    let limit = limit.min(100);
    let query: String = text
        .trim()
        .chars()
        .take(500)
        .collect::<String>()
        .to_lowercase();
    if limit == 0 || query.is_empty() {
        return Ok(Vec::new());
    }
    let words: Vec<_> = query.split_whitespace().take(12).collect();
    let name_clauses = words
        .iter()
        .map(|_| "files.name LIKE ? ESCAPE '\\'")
        .collect::<Vec<_>>()
        .join(" AND ");
    let mut values: Vec<rusqlite::types::Value> = words
        .iter()
        .map(|word| format!("%{}%", literal_pattern(word)).into())
        .collect();
    let trigram_words = words
        .iter()
        .filter(|word| word.chars().count() >= 3)
        .map(|word| format!("\"{}\"", word.replace('"', "\"\"")))
        .collect::<Vec<_>>();
    let (name_join, names_match) = if trigram_words.is_empty() {
        ("", "")
    } else {
        values.push(trigram_words.join(" AND ").into());
        ("JOIN names ON names.rowid=files.id", "AND names MATCH ?")
    };
    let kind_filter = match kind {
        None => "",
        Some(FileKind::Document) => "AND files.kind IN (?, ?)",
        Some(_) => "AND files.kind=?",
    };
    let kind_values = match kind {
        None => Vec::new(),
        Some(FileKind::Document) => vec![FileKind::Document as i64, FileKind::Pdf as i64],
        Some(kind) => vec![kind as i64],
    };
    values.extend(
        kind_values
            .iter()
            .copied()
            .map(rusqlite::types::Value::Integer),
    );
    values.extend([
        query.clone().into(),
        format!("{}%", literal_pattern(&query)).into(),
        (limit as i64).into(),
    ]);
    let mut statement = connection.prepare_cached(&format!(
        "SELECT files.path, files.kind FROM files {name_join}
         WHERE {name_clauses} {names_match} {kind_filter}
         ORDER BY files.name=? DESC, files.name LIKE ? ESCAPE '\\' DESC,
             length(files.name), files.modified DESC, files.path
         LIMIT ?",
    ))?;
    let mut hits = statement
        .query_map(params_from_iter(values), |row| {
            Ok(FileHit {
                path: PathBuf::from(row.get::<_, String>(0)?),
                directory: row.get::<_, i64>(1)? == FileKind::Directory as i64,
                snippet: String::new(),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if hits.len() == limit || kind == Some(FileKind::Directory) {
        return Ok(hits);
    }
    let tokens = query
        .split(|character: char| !character.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .take(12)
        .collect::<Vec<_>>();
    if !tokens.iter().any(|token| token.chars().count() >= 2) {
        return Ok(hits);
    }
    let body_match = tokens
        .iter()
        .map(|token| format!("\"{token}\"*"))
        .collect::<Vec<_>>()
        .join(" AND ");
    let mut body_values = vec![rusqlite::types::Value::Text(body_match)];
    body_values.extend(kind_values.into_iter().map(rusqlite::types::Value::Integer));
    let mut statement = connection.prepare_cached(&format!(
        "SELECT files.path, snippet(bodies, 0, '', '', '…', 15)
         FROM bodies JOIN files ON files.id=bodies.rowid
         WHERE bodies MATCH ? {kind_filter}
         ORDER BY rank LIMIT ?",
    ))?;
    body_values.push(((limit + hits.len()) as i64).into());
    let content_hits = statement.query_map(params_from_iter(body_values), |row| {
        Ok(FileHit {
            path: PathBuf::from(row.get::<_, String>(0)?),
            directory: false,
            snippet: row.get(1)?,
        })
    })?;
    let seen = hits
        .iter()
        .map(|hit| hit.path.clone())
        .collect::<HashSet<_>>();
    for hit in content_hits {
        let hit = hit?;
        if !seen.contains(&hit.path) {
            hits.push(hit);
            if hits.len() == limit {
                break;
            }
        }
    }
    Ok(hits)
}

fn literal_pattern(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

pub fn preview_text(path: &Path) -> String {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return String::new();
    };
    if !metadata.is_file() {
        return String::new();
    }
    let content = extract_text(path, &extension(path), metadata.len());
    content.chars().take(4000).collect()
}

fn extract_text(path: &Path, suffix: &str, bytes: u64) -> String {
    let content = match suffix {
        "pdf" if bytes <= 12 * 1024 * 1024 => pdf_text(path),
        "docx" if bytes <= 16 * 1024 * 1024 => archive_text(path, "word/document.xml"),
        "odt" if bytes <= 16 * 1024 * 1024 => archive_text(path, "content.xml"),
        extension if TEXT_EXTENSIONS.contains(&extension) => File::open(path)
            .ok()
            .and_then(|file| read_limited(file, BODY_LIMIT).ok())
            .map(decode_text),
        _ => None,
    };
    content.unwrap_or_default().replace('\0', "")
}

fn read_limited(source: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    source.take(limit as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn decode_text(bytes: Vec<u8>) -> String {
    if let Some(order) = bytes
        .get(..2)
        .and_then(|bom| -> Option<fn([u8; 2]) -> u16> {
            match bom {
                [0xff, 0xfe] => Some(u16::from_le_bytes),
                [0xfe, 0xff] => Some(u16::from_be_bytes),
                _ => None,
            }
        })
    {
        let units = bytes[2..].as_chunks::<2>().0.iter().copied().map(order);
        return char::decode_utf16(units)
            .map(|character| character.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect();
    }
    if bytes.contains(&0) {
        return String::new();
    }
    String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes)).into_owned()
}

fn bundled_or_system_tool(relative: &str, fallback: &str) -> PathBuf {
    if let Some(snap) = std::env::var_os("SNAP") {
        let candidate = Path::new(&snap).join(relative);
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(fallback)
}

fn pdf_text(path: &Path) -> Option<String> {
    let path = std::path::absolute(path).ok()?;
    let timeout = bundled_or_system_tool("usr/bin/timeout", "/usr/bin/timeout");
    let pdftotext = bundled_or_system_tool("usr/bin/pdftotext", "/usr/bin/pdftotext");
    let mut child = Command::new(timeout)
        .env_clear()
        .env("LC_ALL", "C.UTF-8")
        .args(["--signal=KILL", "3s"])
        .arg(pdftotext)
        .args(["-f", "1", "-l", "8", "-layout"])
        .arg(path)
        .arg("-")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let bytes = child
        .stdout
        .take()
        .and_then(|stdout| read_limited(stdout, BODY_LIMIT).ok());
    let _ = child.wait();
    bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

fn archive_text(path: &Path, member: &str) -> Option<String> {
    const XML_LIMIT: usize = 2 * 1024 * 1024;
    let mut zip = ZipArchive::new(File::open(path).ok()?).ok()?;
    if zip.len() > 4096 {
        return None;
    }
    let document = zip.by_name(member).ok()?;
    if document.size() > XML_LIMIT as u64 {
        return None;
    }
    let xml = read_limited(document, XML_LIMIT + 1).ok()?;
    if xml.len() > XML_LIMIT {
        return None;
    }
    let mut reader = Reader::from_reader(xml.as_slice());
    let mut text = String::new();
    let mut needs_space = false;
    while text.len() < BODY_LIMIT {
        match reader.read_event().ok()? {
            XmlEvent::Text(chunk) => {
                let value = chunk.xml_content().ok()?;
                if needs_space && !text.ends_with(char::is_whitespace) {
                    text.push(' ');
                }
                needs_space = false;
                text.push_str(&value);
            }
            XmlEvent::End(_) | XmlEvent::Empty(_) => needs_space = !text.is_empty(),
            XmlEvent::GeneralRef(reference) => {
                let referenced = reference
                    .resolve_char_ref()
                    .ok()?
                    .or_else(|| match &*reference {
                        b"amp" => Some('&'),
                        b"lt" => Some('<'),
                        b"gt" => Some('>'),
                        b"quot" => Some('"'),
                        b"apos" => Some('\''),
                        _ => None,
                    });
                if let Some(character) = referenced {
                    text.push(character);
                }
            }
            XmlEvent::Eof => break,
            _ => {}
        }
    }
    let mut cutoff = text.len().min(BODY_LIMIT);
    while !text.is_char_boundary(cutoff) {
        cutoff -= 1;
    }
    text.truncate(cutoff);
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::AtomicU64;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    struct Fixture(PathBuf);

    impl Fixture {
        fn create() -> Self {
            static SEQUENCE: AtomicU64 = AtomicU64::new(0);
            let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("searchup-index-{}-{sequence}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn wait_until(index: &Index, updates: &Receiver<IndexStatus>, condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(4);
        while !condition() {
            match updates.recv_deadline(deadline) {
                Ok(IndexStatus::Error(error)) => panic!("index failed: {error}"),
                Ok(_) => {}
                Err(_) => panic!("expected index update, last status: {:?}", index.status()),
            }
        }
    }

    #[test]
    fn standalone_reader_opens_the_existing_index_read_only() {
        let fixture = Fixture::create();
        let database = fixture.0.join(INDEX_FILE);
        assert!(IndexReader::open(&database).is_err());
        assert!(!database.exists());

        let writer = open_writer(&database).unwrap();
        writer
            .execute(
                "INSERT INTO files(path, name, kind, fingerprint, modified, body)
             VALUES('/tmp/notes.txt', 'notes.txt', 2, '', 0, 'cafe desk')",
                [],
            )
            .unwrap();
        let reader = IndexReader::open(&database).unwrap();
        assert!(reader.0.is_readonly(rusqlite::DatabaseName::Main).unwrap());
        assert_eq!(
            reader.search("cafe", None, 8).unwrap()[0].path,
            Path::new("/tmp/notes.txt")
        );
    }

    #[test]
    fn search_filenames_and_document_contents() {
        let fixture = Fixture::create();
        let root = fixture.0.join("files");
        fs::create_dir(&root).unwrap();
        let name = root.join("Quarterly 100%_budget.md");
        fs::write(&name, "Café reimbursement approved").unwrap();
        let document = root.join("report.docx");
        let mut zip = ZipWriter::new(File::create(&document).unwrap());
        zip.start_file("word/document.xml", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"<document><p>Laboratory R&amp;D expenses</p></document>")
            .unwrap();
        zip.finish().unwrap();
        fs::write(root.join(".hidden.txt"), "confidential").unwrap();
        std::os::unix::fs::symlink(&name, root.join("shortcut.md")).unwrap();
        let index = Index::start(fixture.0.join(INDEX_FILE), vec![root]);
        let (tx, rx) = unbounded();
        index.on_status(move |status| {
            let _ = tx.send(status);
        });
        wait_until(&index, &rx, || {
            matches!(index.status(), IndexStatus::Ready { files: 2, .. })
        });

        let exact_names = index.search("100%_bud", None, 8).unwrap();
        assert_eq!(exact_names[0].path, name);
        let body_hit = index
            .search("cafe reimburse", Some(FileKind::Document), 8)
            .unwrap();
        assert_eq!(body_hit[0].path, name);
        assert!(body_hit[0].snippet.contains("Café"));
        assert_eq!(
            index.search("laboratory", None, 8).unwrap()[0].path,
            document
        );
        assert!(preview_text(&document).contains("R&D"));
        assert!(
            index
                .search("laboratory", Some(FileKind::Pdf), 8)
                .unwrap()
                .is_empty()
        );
        assert!(index.search("confidential", None, 8).unwrap().is_empty());
        assert!(index.search("shortcut", None, 8).unwrap().is_empty());
    }

    #[test]
    fn filesystem_events_reconcile_updates_and_directory_moves() {
        let fixture = Fixture::create();
        let root = fixture.0.join("files");
        fs::create_dir(&root).unwrap();
        let index = Index::start(fixture.0.join(INDEX_FILE), vec![root.clone()]);
        let (tx, rx) = unbounded();
        index.on_status(move |status| {
            let _ = tx.send(status);
        });
        wait_until(&index, &rx, || {
            matches!(index.status(), IndexStatus::Ready { files: 0, .. })
        });

        let folder = root.join("original");
        fs::create_dir(&folder).unwrap();
        let note = folder.join("notes.txt");
        fs::write(&note, "uniqueplatypus").unwrap();
        wait_until(&index, &rx, || {
            !index.search("uniqueplatypus", None, 4).unwrap().is_empty()
        });
        fs::write(&note, "uniqueechidna").unwrap();
        wait_until(&index, &rx, || {
            !index.search("uniqueechidna", None, 4).unwrap().is_empty()
        });
        assert!(index.search("uniqueplatypus", None, 4).unwrap().is_empty());

        let renamed = root.join("renamed");
        fs::rename(&folder, &renamed).unwrap();
        let note = renamed.join("notes.txt");
        wait_until(&index, &rx, || {
            let hits = index.search("uniqueechidna", None, 4).unwrap();
            hits.len() == 1 && hits[0].path == note
        });
        fs::remove_file(&note).unwrap();
        wait_until(&index, &rx, || {
            index.search("uniqueechidna", None, 4).unwrap().is_empty()
        });

        fs::remove_dir_all(&root).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(root.join("new.txt"), "uniqueopossum").unwrap();
        wait_until(&index, &rx, || {
            !index.search("uniqueopossum", None, 4).unwrap().is_empty()
        });
    }

    #[test]
    fn startup_reuses_existing_index_and_reconciles_offline_changes() {
        let fixture = Fixture::create();
        let root = fixture.0.join("files");
        fs::create_dir(&root).unwrap();
        let database = fixture.0.join(INDEX_FILE);
        let original = root.join("old.txt");
        fs::write(&original, "uniqueaxolotl").unwrap();
        {
            let mut connection = open_writer(&database).unwrap();
            let mut scan = Scan::new(&mut connection, &database, HashMap::new());
            scan.record(&original, &fs::metadata(&original).unwrap())
                .unwrap();
            scan.finish().unwrap();
        }
        fs::remove_file(&original).unwrap();
        let added = root.join("new.txt");
        fs::write(&added, "uniquenarwhal").unwrap();

        let index = Index::start(database, vec![root]);
        let (tx, rx) = unbounded();
        index.on_status(move |status| {
            let _ = tx.send(status);
        });
        wait_until(&index, &rx, || {
            matches!(index.status(), IndexStatus::Ready { files: 1, .. })
        });
        assert!(index.search("uniqueaxolotl", None, 4).unwrap().is_empty());
        assert_eq!(
            index.search("uniquenarwhal", None, 4).unwrap()[0].path,
            added
        );
    }
}
