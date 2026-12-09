use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::Mutex,
};

const READ_LIMIT: u64 = 64 * 1024;
static FILE_LOCK: Mutex<()> = Mutex::new(());

fn path() -> io::Result<PathBuf> {
    let directory = super::data_root()?;
    fs::create_dir_all(&directory)?;
    Ok(directory.join("journal.log"))
}

fn open() -> io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path()?)
}

pub fn initialize() -> io::Result<()> {
    open().map(drop)
}

pub fn clear() -> io::Result<()> {
    let _guard = FILE_LOCK
        .lock()
        .map_err(|_| io::Error::other("Journal lock unavailable"))?;
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path()?)
        .map(drop)
}

pub fn contents() -> io::Result<String> {
    let _guard = FILE_LOCK
        .lock()
        .map_err(|_| io::Error::other("Journal lock unavailable"))?;
    fs::read_to_string(path()?)
}

pub fn error(context: &str, detail: impl std::fmt::Display) {
    let detail = detail.to_string().replace(['\r', '\n'], " ");
    let timestamp = chrono::Local::now().format("%d.%m.%Y %H:%M:%S");
    let result = FILE_LOCK.lock().ok().and_then(|_guard| {
        open()
            .and_then(|mut file| writeln!(file, "[{timestamp}] {context}. {detail}"))
            .ok()
    });
    if result.is_none() {
        eprintln!("{context}: {detail}");
    }
}

pub fn recent() -> io::Result<String> {
    let _guard = FILE_LOCK
        .lock()
        .map_err(|_| io::Error::other("Journal lock unavailable"))?;
    let mut file = File::open(path()?)?;
    let start = file.metadata()?.len().saturating_sub(READ_LIMIT);
    file.seek(SeekFrom::Start(start.saturating_sub(1)))?;
    let mut bytes = Vec::new();
    file.take(READ_LIMIT + 1).read_to_end(&mut bytes)?;
    let decoded = String::from_utf8_lossy(&bytes);
    let mut text = decoded.lines();
    if start > 0 {
        text.next();
    }
    Ok(text.rev().take(100).collect::<Vec<_>>().join("\n"))
}
