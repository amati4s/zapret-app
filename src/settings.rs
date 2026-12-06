use std::{env, fs, io, path::PathBuf};

pub fn data_root() -> io::Result<PathBuf> {
    let local = env::var_os("LOCALAPPDATA")
        .filter(|path| !path.is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA is unavailable"))?;
    Ok(PathBuf::from(local).join("ZPRT App"))
}

pub fn path() -> io::Result<PathBuf> {
    let directory = data_root()?;
    let destination = directory.join("config.json");
    fs::create_dir_all(&directory)?;
    if destination.try_exists()? {
        return Ok(destination);
    }

    let temporary = tempfile::NamedTempFile::new_in(&directory)?;
    serde_json::to_writer_pretty(temporary.as_file(), &serde_json::json!({}))?;
    match temporary.persist_noclobber(&destination) {
        Ok(_) => {}
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.error),
    }
    Ok(destination)
}
