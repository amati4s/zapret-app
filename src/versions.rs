use super::{data_root, is_running, natural_sort_cmp, read_strategies};
use serde::Deserialize;
use std::{
    fs,
    io::{self, Write},
    path::Path,
    time::Duration,
};

const LATEST: &str = "https://api.github.com/repos/Flowseal/zapret-discord-youtube/releases/latest";

#[derive(Clone)]
pub struct Release {
    pub version: String,
    url: String,
}

#[derive(Deserialize)]
struct Metadata {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

fn valid_version(version: &str) -> bool {
    version.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte))
        && !version.ends_with('.')
}

fn client() -> reqwest::Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .user_agent("ZPRT-App")
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(45))
        .build()
}

pub fn check() -> Result<Release, Box<dyn std::error::Error>> {
    let metadata: Metadata = client()?.get(LATEST).send()?.error_for_status()?.json()?;
    let version = metadata.tag_name.trim_start_matches('v').to_owned();
    if !valid_version(&version) {
        return Err("Invalid release tag".into());
    }
    let asset = metadata
        .assets
        .into_iter()
        .find(|asset| {
            asset.name.starts_with("zapret-discord-youtube-")
                && asset.name.ends_with(".zip")
                && asset.browser_download_url.starts_with(
                    "https://github.com/Flowseal/zapret-discord-youtube/releases/download/",
                )
        })
        .ok_or("Release archive missing")?;
    Ok(Release {
        version,
        url: asset.browser_download_url,
    })
}

fn read_config() -> io::Result<serde_json::Value> {
    Ok(serde_json::from_slice(
        &fs::read(super::settings::path()?)?,
    )?)
}

fn has_bad_version(config: &serde_json::Value, version: &str) -> bool {
    config["badVersions"].as_array().is_some_and(|entries| {
        entries
            .iter()
            .any(|entry| entry["zapretVersion"].as_str() == Some(version))
    })
}

pub fn blocked(version: &str) -> io::Result<bool> {
    Ok(has_bad_version(&read_config()?, version))
}

pub fn clear_obsolete_blocks() -> Result<(), Box<dyn std::error::Error>> {
    let current = semver::Version::parse(env!("CARGO_PKG_VERSION"))?;
    let obsolete = |entry: &serde_json::Value| {
        entry["zprtAppVersion"]
            .as_str()
            .and_then(|version| semver::Version::parse(version.trim_start_matches('v')).ok())
            .is_some_and(|version| version < current)
    };
    if read_config()?["badVersions"]
        .as_array()
        .is_some_and(|entries| entries.iter().any(obsolete))
    {
        update_config(|config| {
            if let Some(entries) = config
                .get_mut("badVersions")
                .and_then(serde_json::Value::as_array_mut)
            {
                entries.retain(|entry| !obsolete(entry));
            }
            Ok(())
        })?;
    }
    Ok(())
}

fn block(version: &str) -> Result<(), Box<dyn std::error::Error>> {
    update_config(|config| {
        let entries = config
            .entry("badVersions")
            .or_insert_with(|| serde_json::json!([]))
            .as_array_mut()
            .ok_or_else(|| io::Error::other("Invalid badVersions"))?;
        entries.retain(|entry| entry["zapretVersion"].as_str() != Some(version));
        entries.push(serde_json::json!({
            "zapretVersion": version,
            "zprtAppVersion": env!("CARGO_PKG_VERSION"),
        }));
        Ok(())
    })
}

pub fn is_winws_name(name: &std::ffi::OsStr) -> bool {
    name.eq_ignore_ascii_case("winws.exe") || name.eq_ignore_ascii_case("winws2.exe")
}

pub fn has_winws(directory: &Path) -> io::Result<bool> {
    let mut pending = vec![directory.to_owned()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_file() && is_winws_name(&entry.file_name()) {
                return Ok(true);
            }
            if kind.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    Ok(false)
}

pub fn installed(root: &Path) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(root.join("zapret")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let config = read_config()?;
    let mut versions = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_dir()
            && valid_version(&name)
            && !has_bad_version(&config, &name)
            && entry.path().join("service.bat").is_file()
            && read_strategies(&entry.path()).is_ok_and(|strategies| !strategies.is_empty())
        {
            versions.push(name);
        }
    }
    versions.sort_by(|a, b| natural_sort_cmp(b, a));
    Ok(versions)
}

pub fn select(version: &str) -> Result<(), Box<dyn std::error::Error>> {
    let root = data_root()?;
    if is_running() || !installed(&root)?.iter().any(|item| item == version) {
        return Err("Version unavailable or bypass is running".into());
    }
    update_config(|config| {
        let strategies = read_strategies(&root.join("zapret").join(version))?;
        let selected = config
            .get("selectedStrategy")
            .and_then(|value| value.as_str());
        if !strategies
            .iter()
            .any(|name| Some(name.as_str()) == selected)
        {
            config.insert(
                "selectedStrategy".into(),
                serde_json::json!(strategies.first()),
            );
        }
        config.insert("activeVersion".into(), serde_json::json!(version));
        Ok(())
    })
}

pub fn update_config(
    update: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>) -> io::Result<()>,
) -> Result<(), Box<dyn std::error::Error>> {
    static WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = WRITE_LOCK
        .lock()
        .map_err(|_| io::Error::other("Settings lock poisoned"))?;
    let path = super::settings::path()?;
    let previous = match fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let mut config = match &previous {
        Some(bytes) => serde_json::from_slice::<serde_json::Value>(bytes)?,
        None => serde_json::json!({}),
    };
    let config = config.as_object_mut().ok_or("Invalid configuration")?;
    update(config)?;
    let directory = path.parent().ok_or("Invalid settings path")?;
    fs::create_dir_all(directory)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer_pretty(&mut temporary, config)?;
    temporary.flush()?;
    let current = match fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if current != previous {
        return Err("Configuration changed during selection".into());
    }
    temporary.persist(path)?;
    Ok(())
}

pub fn install(release: &Release) -> Result<(), Box<dyn std::error::Error>> {
    if blocked(&release.version)? {
        return Err("Версия несовместима с текущим ZPRT App.".into());
    }
    let root = data_root()?.join("zapret");
    fs::create_dir_all(&root)?;
    let destination = root.join(&release.version);
    if destination.exists() {
        return Err("Version directory already exists".into());
    }

    let mut download = client()?.get(&release.url).send()?.error_for_status()?;
    let mut file = tempfile::tempfile()?;
    const LIMIT: u64 = 128 * 1024 * 1024;
    if io::copy(&mut io::Read::take(&mut download, LIMIT + 1), &mut file)? > LIMIT {
        return Err("Release archive exceeds limit".into());
    }
    io::Seek::rewind(&mut file)?;
    let mut archive = zip::ZipArchive::new(file)?;
    if archive
        .decompressed_size()
        .is_none_or(|size| size > 4 * u128::from(LIMIT))
    {
        return Err("Extracted archive exceeds limit".into());
    }
    let stage = tempfile::tempdir_in(&root)?;
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        if entry.is_symlink() || entry.enclosed_name().is_none() {
            return Err("Unsafe archive entry".into());
        }
    }
    archive.extract(stage.path())?;
    let mut payload = stage.path().to_owned();
    loop {
        let mut entries = fs::read_dir(&payload)?;
        let Some(entry) = entries.next().transpose()? else {
            break;
        };
        if entries.next().transpose()?.is_some() || !entry.file_type()?.is_dir() {
            break;
        }
        payload = entry.path();
    }
    let strategies = read_strategies(&payload)?;
    let winws = has_winws(&payload)?;
    let service = match fs::metadata(payload.join("service.bat")) {
        Ok(metadata) => metadata.is_file(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    let missing = [
        (!service, "service.bat"),
        (strategies.is_empty(), "general*.bat"),
        (!winws, "winws.exe или winws2.exe"),
    ]
    .into_iter()
    .filter_map(|(missing, name)| missing.then_some(name))
    .collect::<Vec<_>>();
    if !missing.is_empty() {
        let reason = format!(
            "Версия {}: не найдены {}",
            release.version,
            missing.join(", ")
        );
        super::journal::error("Проверка совместимости Zapret", &reason);
        block(&release.version)?;
        return Err(reason.into());
    }
    patch_extracted_strategy_files(&payload)?;
    fs::rename(payload, destination)?;
    Ok(())
}

fn trim_ascii_whitespace_bytes(line: &[u8]) -> &[u8] {
    let mut start = 0usize;
    let mut end = line.len();

    while start < end && line[start].is_ascii_whitespace() {
        start += 1;
    }
    while end > start && line[end - 1].is_ascii_whitespace() {
        end -= 1;
    }

    &line[start..end]
}

fn should_remove_check_updates_line(line: &[u8]) -> bool {
    let without_cr = line.strip_suffix(b"\r").unwrap_or(line);
    let trimmed = trim_ascii_whitespace_bytes(without_cr);
    trimmed.eq_ignore_ascii_case(b"call service.bat check_updates")
}

fn strip_check_updates_call_from_strategy(path: &Path) -> Result<(), String> {
    let content = fs::read(path).map_err(|e| e.to_string())?;
    let mut output = Vec::with_capacity(content.len());
    let mut changed = false;
    let mut index = 0usize;

    while index < content.len() {
        let line_start = index;
        while index < content.len() && content[index] != b'\n' {
            index += 1;
        }

        let has_newline = index < content.len() && content[index] == b'\n';
        let line_end = index;
        let line = &content[line_start..line_end];

        if should_remove_check_updates_line(line) {
            changed = true;
        } else {
            output.extend_from_slice(line);
            if has_newline {
                output.push(b'\n');
            }
        }

        if has_newline {
            index += 1;
        }
    }

    if changed {
        fs::write(path, output).map_err(|e| e.to_string())?;
    }

    Ok(())
}

fn patch_extracted_strategy_files(version_dir: &Path) -> Result<(), String> {
    let mut stack = vec![version_dir.to_path_buf()];

    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();

            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if !path.is_file() {
                continue;
            }

            let Some(name) = path.file_name().map(|v| v.to_string_lossy().to_string()) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if lower.starts_with("general") && lower.ends_with(".bat") {
                strip_check_updates_call_from_strategy(&path)?;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{has_winws, is_winws_name};

    #[test]
    fn recognizes_both_engine_names() {
        for name in ["winws.exe", "WINWS.EXE", "winws2.exe", "WINWS2.EXE"] {
            assert!(is_winws_name(std::ffi::OsStr::new(name)));
        }
        assert!(!is_winws_name(std::ffi::OsStr::new("other.exe")));
    }

    #[test]
    fn finds_either_engine_in_nested_directories() {
        for name in ["winws.exe", "winws2.exe"] {
            let root = tempfile::tempdir().unwrap();
            let nested = root.path().join("engine/nested");
            std::fs::create_dir_all(&nested).unwrap();
            assert!(!has_winws(root.path()).unwrap());
            std::fs::write(nested.join(name), []).unwrap();
            assert!(has_winws(root.path()).unwrap());
        }
    }
}
