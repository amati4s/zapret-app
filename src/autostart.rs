use std::{env, io, os::windows::process::CommandExt, process::Command};

pub fn scheduled(enabled: Option<bool>) -> io::Result<bool> {
    let script = r#"
$ErrorActionPreference = 'Stop'
$user = [Security.Principal.WindowsIdentity]::GetCurrent()
$name = 'ZPRT App Autostart'
$tasks = Get-ScheduledTask | Where-Object { $_.TaskPath -eq '\' }
$task = $tasks | Where-Object { $_.TaskName -eq $name }
$change = $env:ZPRT_TASK_CHANGE
if ($change -eq 'on') {
    $action = New-ScheduledTaskAction -Execute $env:ZPRT_TASK_EXE -Argument '--autostart'
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User $user.Name
    $principal = New-ScheduledTaskPrincipal -UserId $user.Name -LogonType Interactive -RunLevel Highest
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero)
    Register-ScheduledTask -TaskPath '\' -TaskName $name -Action $action -Trigger $trigger -Principal $principal -Settings $settings -Force | Out-Null
    'on'
} elseif ($change -eq 'off') {
    if ($task) { $task | Unregister-ScheduledTask -Confirm:$false }
    'off'
} elseif ($task -and $task.State -ne 'Disabled' -and ($task.Actions.Execute -eq $env:ZPRT_TASK_EXE)) {
    if ($task.Triggers.Count -eq 1 -and $task.Triggers[0].CimClass.CimClassName -eq 'MSFT_TaskLogonTrigger' -and $task.Triggers[0].Delay -eq 'PT15S') {
        $trigger = $task.Triggers[0]
        $trigger.Delay = 'PT0S'
        Set-ScheduledTask -TaskPath '\' -TaskName $name -Trigger $trigger | Out-Null
    }
    if ($task.Actions.Argument -ne '--autostart') {
        $action = New-ScheduledTaskAction -Execute $env:ZPRT_TASK_EXE -Argument '--autostart'
        Set-ScheduledTask -TaskPath '\' -TaskName $name -Action $action | Out-Null
    }
    'on'
} else {
    'off'
}
"#;
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("ZPRT_TASK_EXE", env::current_exe()?)
        .env(
            "ZPRT_TASK_CHANGE",
            enabled.map_or("", |enabled| if enabled { "on" } else { "off" }),
        )
        .creation_flags(0x08000000)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    match String::from_utf8_lossy(&output.stdout).trim() {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(io::Error::other("Unexpected Task Scheduler response")),
    }
}

pub fn bypass_enabled() -> io::Result<bool> {
    let bytes = std::fs::read(super::settings::path()?)?;
    let config: serde_json::Value = serde_json::from_slice(&bytes)?;
    Ok(config["startBypassWithApp"].as_bool().unwrap_or(false))
}

pub fn set_bypass(enabled: bool) -> Result<(), Box<dyn std::error::Error>> {
    super::versions::update_config(|config| {
        config.insert("startBypassWithApp".into(), enabled.into());
        Ok(())
    })
}
