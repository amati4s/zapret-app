use std::{io, os::windows::process::CommandExt, process::Command};

pub fn notify_update(version: &str) -> Result<(), Box<dyn std::error::Error>> {
    if !version
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte))
    {
        return Err("Invalid release version".into());
    }
    let path = super::settings::path()?;
    let config: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
    if !config["notifyUpdateAvailable"].as_bool().unwrap_or(true)
        || config["lastUpdateNotification"]
            .as_str()
            .is_some_and(|last| !super::natural_sort_cmp(version, last).is_gt())
    {
        return Ok(());
    }

    let launcher = r#"
$ErrorActionPreference = 'Stop'
$shell = New-Object -ComObject Shell.Application
$windows = $shell.Windows()
$handle = 0
$desktop = $windows.FindWindowSW(0, 0, 8, [ref]$handle, 1)
if (!$desktop) { throw 'Explorer desktop unavailable' }
$encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($env:ZPRT_TOAST_SCRIPT))
$powershell = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
$desktop.Document.Application.ShellExecute($powershell, "-NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand $encoded", '', 'open', 0)
"#;
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", launcher])
        .env(
            "ZPRT_TOAST_SCRIPT",
            include_str!("update-toast.ps1")
                .trim_start_matches('\u{feff}')
                .replace("__ZPRT_VERSION__", version),
        )
        .creation_flags(0x08000000)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(String::from_utf8_lossy(&output.stderr).into_owned()).into());
    }
    super::versions::update_config(|config| {
        config.insert("lastUpdateNotification".into(), version.into());
        Ok(())
    })
}
