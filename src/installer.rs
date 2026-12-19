use crate::builder::{build_payload, BuildOptions};
use crate::cdp::{cleanup_open_pages, fetch_targets, filter_antigravity_pages};
#[cfg(unix)]
use crate::config::atomic_write;
use crate::paths::{read_port_info, resolve_daemon_exe, resolve_port_file, AppPaths};
use crate::sys::{is_pid_alive, process_memory_stats, spawn_detached, terminate_pid};
use crate::Result;
use std::fs;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

#[cfg_attr(not(any(test, target_os = "macos")), allow(dead_code))]
const SERVICE_LABEL: &str = "io.antigravity.custom-theme";
#[cfg(all(unix, not(target_os = "macos")))]
const SYSTEMD_UNIT: &str = "antigravity-custom-theme.service";
#[cfg(windows)]
const WIN_TASK_NAME: &str = "AntigravityCustomTheme";
#[cfg_attr(
    not(any(test, all(unix, not(target_os = "macos")))),
    allow(dead_code)
)]
const DESKTOP_MANAGED_COPY_MARKER: &str = "# Managed by agy-theme (copied-override)";

fn is_dedicated_daemon_exe(exe: &Path) -> bool {
    exe.file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.eq_ignore_ascii_case("agy-theme-daemon"))
        .unwrap_or(false)
}

fn await_or_start_daemon(paths: &AppPaths, watch_themes: bool) -> Result<u32> {
    for _ in 0..12 {
        if let Some(pid) = read_running_pid(paths) {
            return Ok(pid);
        }
        thread::sleep(Duration::from_millis(150));
    }
    start_daemon(paths, watch_themes)
}

fn format_pid_mem_note(pid: u32) -> String {
    process_memory_stats(pid)
        .map(|m| format!(" (~{:.2} MB RAM)", m.working_set_kb as f64 / 1024.0))
        .unwrap_or_default()
}

fn stop_managed_service_if_any() {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "stop", SYSTEMD_UNIT])
            .output();
    }
    #[cfg(target_os = "macos")]
    {
        let plist = macos_plist_path();
        if plist.is_file() {
            bootout_macos_plist(&plist);
        }
    }
}

#[cfg_attr(
    not(any(test, all(unix, not(target_os = "macos")))),
    allow(dead_code)
)]
fn systemd_escape_working_dir(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\r' | '\n' => {}
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg_attr(
    not(any(test, all(unix, not(target_os = "macos")))),
    allow(dead_code)
)]
fn systemd_quote_arg(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\r' | '\n' => {}
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

#[cfg_attr(
    not(any(test, all(unix, not(target_os = "macos")))),
    allow(dead_code)
)]
fn render_systemd_unit(
    daemon_exe: &str,
    root: &str,
    is_dedicated_daemon: bool,
    watch_themes: bool,
) -> String {
    let mut exec = systemd_quote_arg(daemon_exe);
    if !is_dedicated_daemon {
        exec.push_str(" daemon");
    }
    exec.push_str(" --root ");
    exec.push_str(&systemd_quote_arg(root));
    if watch_themes {
        exec.push_str(" --watch-themes");
    }
    let workdir = systemd_escape_working_dir(root);
    format!(
        "[Unit]\nDescription=Antigravity Custom Theme Rust Daemon\nAfter=default.target\n\n[Service]\nType=simple\nWorkingDirectory={workdir}\nExecStart={exec}\nRestart=always\nRestartSec=3\n\n[Install]\nWantedBy=default.target\n"
    )
}

#[cfg_attr(not(any(test, target_os = "macos")), allow(dead_code))]
fn xml_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg_attr(not(any(test, target_os = "macos")), allow(dead_code))]
fn render_macos_plist(
    daemon_exe: &str,
    root: &str,
    log_file: &str,
    is_dedicated_daemon: bool,
    watch_themes: bool,
) -> String {
    let mut args_xml = format!("        <string>{}</string>\n", xml_escape(daemon_exe));
    if !is_dedicated_daemon {
        args_xml.push_str("        <string>daemon</string>\n");
    }
    args_xml.push_str("        <string>--root</string>\n");
    args_xml.push_str(&format!("        <string>{}</string>\n", xml_escape(root)));
    if watch_themes {
        args_xml.push_str("        <string>--watch-themes</string>\n");
    }
    let root_esc = xml_escape(root);
    let log_esc = xml_escape(log_file);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{SERVICE_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
{args_xml}    </array>
    <key>WorkingDirectory</key>
    <string>{root_esc}</string>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>StandardOutPath</key>
    <string>{log_esc}</string>
    <key>StandardErrorPath</key>
    <string>{log_esc}</string>
</dict>
</plist>
"#
    )
}

#[cfg_attr(
    not(any(test, all(unix, not(target_os = "macos")))),
    allow(dead_code)
)]
fn is_freedesktop_field_code(b: u8) -> bool {
    matches!(
        b,
        b'f' | b'F'
            | b'u'
            | b'U'
            | b'd'
            | b'D'
            | b'n'
            | b'N'
            | b'i'
            | b'c'
            | b'k'
            | b'v'
            | b'm'
    )
}

#[cfg_attr(
    not(any(test, all(unix, not(target_os = "macos")))),
    allow(dead_code)
)]
fn patch_desktop_exec_line(line: &str) -> Option<String> {
    let val = line.strip_prefix("Exec=")?;
    let trimmed = val.trim_end();
    if trimmed.trim().is_empty() || trimmed.contains("--remote-debugging-port") {
        return None;
    }

    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    let mut in_double = false;
    let mut in_single = false;
    let mut insert_at: Option<usize> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if in_double {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }

        match b {
            b'"' => {
                in_double = true;
                i += 1;
            }
            b'\'' => {
                in_single = true;
                i += 1;
            }
            b'\\' if i + 1 < bytes.len() => {
                i += 2;
            }
            b'-' => {
                let at_token_start = i == 0 || bytes[i - 1].is_ascii_whitespace();
                let is_double_dash = at_token_start
                    && i + 1 < bytes.len()
                    && bytes[i + 1] == b'-'
                    && (i + 2 == bytes.len() || bytes[i + 2].is_ascii_whitespace());
                if is_double_dash {
                    insert_at = Some(i);
                    break;
                }
                i += 1;
            }
            b'%' => {
                if i + 1 < bytes.len() {
                    if bytes[i + 1] == b'%' {
                        i += 2;
                        continue;
                    }
                    if is_freedesktop_field_code(bytes[i + 1]) {
                        let mut tok_start = i;
                        while tok_start > 0 && !bytes[tok_start - 1].is_ascii_whitespace() {
                            tok_start -= 1;
                        }
                        insert_at = Some(tok_start);
                        break;
                    }
                }
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    let patched_val = if let Some(pos) = insert_at {
        let before = trimmed[..pos].trim_end();
        let after = trimmed[pos..].trim_start();
        if before.is_empty() {
            format!("--remote-debugging-port=0 {after}")
        } else {
            format!("{before} --remote-debugging-port=0 {after}")
        }
    } else {
        format!("{trimmed} --remote-debugging-port=0")
    };
    Some(format!("Exec={patched_val}"))
}

#[cfg_attr(
    not(any(test, all(unix, not(target_os = "macos")))),
    allow(dead_code)
)]
fn is_managed_desktop_copy(content: &str) -> bool {
    content
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        == Some(DESKTOP_MANAGED_COPY_MARKER)
}

#[cfg_attr(
    not(any(test, all(unix, not(target_os = "macos")))),
    allow(dead_code)
)]
fn patch_desktop_entry_copy(content: &str) -> Option<String> {
    let mut in_target_section = false;
    let mut changed = 0usize;
    let mut out_lines: Vec<String> = Vec::new();
    let already_marked = is_managed_desktop_copy(content);

    for raw_line in content.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_target_section = trimmed == "[Desktop Entry]"
                || (trimmed.starts_with("[Desktop Action ") && trimmed.len() > 17);
            out_lines.push(line.to_string());
            continue;
        }
        if in_target_section {
            if let Some(patched) = patch_desktop_exec_line(line) {
                out_lines.push(patched);
                changed += 1;
                continue;
            }
        }
        out_lines.push(line.to_string());
    }

    if changed == 0 {
        return None;
    }

    let mut out = String::new();
    if !already_marked {
        out.push_str(DESKTOP_MANAGED_COPY_MARKER);
        out.push('\n');
    }
    out.push_str(&out_lines.join("\n"));
    out.push('\n');
    Some(out)
}

pub fn read_running_pid(paths: &AppPaths) -> Option<u32> {
    let raw = fs::read_to_string(&paths.pid_file).ok()?;
    let pid: u32 = raw.trim().parse().ok()?;
    if pid > 0 && is_pid_alive(pid) {
        Some(pid)
    } else {
        None
    }
}

pub fn stop_daemon(paths: &AppPaths) -> Result<Option<u32>> {
    stop_managed_service_if_any();
    if !paths.pid_file.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&paths.pid_file).unwrap_or_default();
    let pid: u32 = raw.trim().parse().unwrap_or(0);
    let stopped = if pid > 0 && is_pid_alive(pid) {
        terminate_pid(pid);
        for _ in 0..10 {
            thread::sleep(Duration::from_millis(80));
            if !is_pid_alive(pid) {
                break;
            }
        }
        Some(pid)
    } else {
        None
    };
    let _ = fs::remove_file(&paths.pid_file);
    Ok(stopped)
}

#[cfg(windows)]
fn decode_schtasks_xml(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u16s)
    } else if bytes.len() >= 4 && bytes[1] == 0 && bytes[3] == 0 {
        let u16s: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u16s)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

#[cfg(windows)]
fn try_start_via_windows_task(paths: &AppPaths, daemon_exe: &std::path::Path) -> Option<u32> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    if std::env::var_os("AGY_NO_SCHTASKS").is_some() {
        return None;
    }

    let query = Command::new("schtasks.exe")
        .args(["/query", "/tn", WIN_TASK_NAME, "/xml"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !query.status.success() {
        return None;
    }

    let xml_lower = decode_schtasks_xml(&query.stdout).to_lowercase();
    let daemon_lower = daemon_exe.to_string_lossy().to_lowercase();
    let root_lower = paths.root.to_string_lossy().to_lowercase();
    if !xml_lower.contains(&daemon_lower) || !xml_lower.contains(&root_lower) {
        return None;
    }

    let run = Command::new("schtasks.exe")
        .args(["/run", "/tn", WIN_TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !run.status.success() {
        return None;
    }

    for _ in 0..20 {
        thread::sleep(Duration::from_millis(150));
        if let Some(pid) = read_running_pid(paths) {
            return Some(pid);
        }
    }
    None
}

pub fn start_daemon(paths: &AppPaths, watch_themes: bool) -> Result<u32> {
    if !paths.payload_js.is_file() {
        println!("[agy-theme] dist/theme_payload.js missing; building payload...");
        let rep = build_payload(&BuildOptions {
            themes_path: paths.themes_json.clone(),
            engine_path: paths.engine_js.clone(),
            out_path: paths.payload_js.clone(),
        })?;
        println!(
            "[agy-theme] Built {} ({:.1} KB in {} ms).",
            rep.out_path.display(),
            rep.size_bytes as f64 / 1024.0,
            rep.elapsed_ms
        );
    }

    if let Some(old_pid) = stop_daemon(paths)? {
        println!("[agy-theme] Stopped previous daemon (PID {old_pid}).");
    }

    let daemon_exe = resolve_daemon_exe();
    #[cfg(windows)]
    if !watch_themes {
        if let Some(pid) = try_start_via_windows_task(paths, &daemon_exe) {
            return Ok(pid);
        }
    }

    let root_str = paths.root.to_string_lossy().to_string();
    let is_dedicated_daemon = is_dedicated_daemon_exe(&daemon_exe);

    let mut args: Vec<&str> = Vec::new();
    if !is_dedicated_daemon {
        args.push("daemon");
    }
    args.push("--root");
    args.push(&root_str);
    if watch_themes {
        args.push("--watch-themes");
    }

    let _spawned_pid = spawn_detached(&daemon_exe, &args, &paths.root)?;

    for _ in 0..20 {
        thread::sleep(Duration::from_millis(150));
        if let Some(pid) = read_running_pid(paths) {
            return Ok(pid);
        }
    }

    Err(format!(
        "Daemon did not write daemon.pid in time. Check {}",
        paths.log_file.display()
    )
    .into())
}

pub fn print_status(paths: &AppPaths) {
    println!("Root:        {}", paths.root.display());
    println!(
        "Payload:     {} ({})",
        paths.payload_js.display(),
        if let Ok(m) = fs::metadata(&paths.payload_js) {
            format!("{:.1} KB", m.len() as f64 / 1024.0)
        } else {
            "not built".to_string()
        }
    );

    if let Some(pid) = read_running_pid(paths) {
        let mem_str = match process_memory_stats(pid) {
            Some(ms) => match ms.private_kb {
                Some(priv_kb) => format!(
                    "WorkingSet {:.2} MB | Private {:.2} MB",
                    ms.working_set_kb as f64 / 1024.0,
                    priv_kb as f64 / 1024.0
                ),
                None => format!("RSS {:.2} MB", ms.working_set_kb as f64 / 1024.0),
            },
            None => "RAM unavailable".to_string(),
        };
        println!("Daemon:      RUNNING (PID {pid} | {mem_str})");
    } else {
        println!("Daemon:      STOPPED");
    }

    match read_port_info() {
        Some(info) => {
            let pages = fetch_targets(info.port, Duration::from_millis(1200))
                .map(filter_antigravity_pages)
                .map(|v| v.len())
                .unwrap_or(0);
            println!(
                "Antigravity: CDP port {} active ({} matching page(s)) [{}]",
                info.port,
                pages,
                info.port_file.display()
            );
        }
        None => {
            println!(
                "Antigravity: CDP port NOT found (expected at {}; override with AGY_PORT_FILE=/path/to/DevToolsActivePort)",
                resolve_port_file().display()
            );
        }
    }
}

pub fn install(paths: &AppPaths, no_startup: bool, watch_themes: bool) -> Result<()> {
    if !paths.payload_js.is_file() {
        println!("[install] Building dist/theme_payload.js...");
        let rep = build_payload(&BuildOptions {
            themes_path: paths.themes_json.clone(),
            engine_path: paths.engine_js.clone(),
            out_path: paths.payload_js.clone(),
        })?;
        println!(
            "[install] Built {} ({:.1} KB in {} ms).",
            rep.out_path.display(),
            rep.size_bytes as f64 / 1024.0,
            rep.elapsed_ms
        );
    }

    if let Some(old_pid) = stop_daemon(paths)? {
        println!("[install] Stopped previous daemon (PID {old_pid}).");
    }

    #[cfg(windows)]
    {
        install_windows(paths, no_startup, watch_themes)?;
    }
    #[cfg(target_os = "macos")]
    {
        install_macos(paths, no_startup, watch_themes)?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        install_linux(paths, no_startup, watch_themes)?;
    }
    Ok(())
}

pub fn uninstall(paths: &AppPaths) -> Result<()> {
    remove_autostart(paths);

    if let Some(pid) = stop_daemon(paths)? {
        println!("[uninstall] Stopped daemon (PID {pid}).");
    } else {
        println!("[uninstall] No running daemon found.");
    }

    match cleanup_open_pages() {
        Ok(n) if n > 0 => println!("[uninstall] Restored default UI on {n} open page(s)."),
        Ok(_) => println!("[uninstall] No active Antigravity pages needed UI cleanup."),
        Err(e) => println!("[uninstall] Skipped live page cleanup ({e})."),
    }

    println!("[uninstall] Custom theme engine cleanly removed.");
    Ok(())
}

#[cfg(windows)]
fn ps_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

#[cfg(windows)]
fn install_windows(paths: &AppPaths, no_startup: bool, watch_themes: bool) -> Result<()> {
    use std::process::Command;

    if paths.legacy_vbs.is_file() {
        let _ = fs::remove_file(&paths.legacy_vbs);
        println!("[install] Removed legacy silent-start.vbs.");
    }

    let daemon_exe = resolve_daemon_exe();
    let root_str = paths.root.to_string_lossy().to_string();
    let daemon_str = daemon_exe.to_string_lossy().to_string();
    let is_dedicated = is_dedicated_daemon_exe(&daemon_exe);

    let mut daemon_args = if is_dedicated {
        format!(r#"--root "{}""#, root_str)
    } else {
        format!(r#"daemon --root "{}""#, root_str)
    };
    if watch_themes {
        daemon_args.push_str(" --watch-themes");
    }

    let setup_persistence_block = if no_startup {
        String::new()
    } else {
        format!(
            r#"
$StartupDir = [Environment]::GetFolderPath('Startup')
$StartupLnk = Join-Path $StartupDir 'AntigravityCustomTheme.lnk'
$TaskName = {task_q}
$TaskRegistered = $false
try {{
    $Action = New-ScheduledTaskAction -Execute {daemon_q} -Argument {args_q} -WorkingDirectory {root_q}
    $Trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
    $Settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew
    Register-ScheduledTask -TaskName $TaskName -Action $Action -Trigger $Trigger -Settings $Settings -Description 'Antigravity Custom Theme Rust Daemon' -Force -ErrorAction Stop | Out-Null
    Start-ScheduledTask -TaskName $TaskName -ErrorAction Stop
    $TaskRegistered = $true
    Write-Host "[install] Windows Scheduled Task registered & started: $TaskName"
}} catch {{
    Write-Host "[install] Task Scheduler unavailable ($($_.Exception.Message)); falling back to Startup shortcut."
}}

if ($TaskRegistered) {{
    if (Test-Path $StartupLnk) {{
        Remove-Item $StartupLnk -Force -ErrorAction SilentlyContinue
        Write-Host "[install] Cleaned legacy Startup shortcut: $StartupLnk"
    }}
}} else {{
    $Sc = $WshShell.CreateShortcut($StartupLnk)
    $Sc.TargetPath = {daemon_q}
    $Sc.Arguments = {args_q}
    $Sc.WorkingDirectory = {root_q}
    $Sc.WindowStyle = 7
    $Sc.Description = 'Antigravity Custom Theme Rust Daemon'
    $Sc.Save()
    Write-Host "[install] Startup shortcut created: $StartupLnk"
}}
"#,
            task_q = ps_single_quote(WIN_TASK_NAME),
            daemon_q = ps_single_quote(&daemon_str),
            args_q = ps_single_quote(&daemon_args),
            root_q = ps_single_quote(&root_str),
        )
    };

    let ps_script = format!(
        r#"
$ErrorActionPreference = 'Stop'
$WshShell = New-Object -ComObject WScript.Shell
$SearchDirs = @(
    [Environment]::GetFolderPath('DesktopDirectory'),
    [Environment]::GetFolderPath('Programs'),
    [Environment]::GetFolderPath('Startup'),
    (Join-Path $env:APPDATA 'Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar')
) | Where-Object {{ $_ -and (Test-Path $_) }}

foreach ($Dir in $SearchDirs) {{
    Get-ChildItem -Path $Dir -Recurse -Filter '*.lnk' -ErrorAction SilentlyContinue | ForEach-Object {{
        try {{
            $Sc = $WshShell.CreateShortcut($_.FullName)
            if ($Sc.TargetPath -and ($Sc.TargetPath -imatch '\\Antigravity\.exe$')) {{
                if ($Sc.Arguments -notmatch '--remote-debugging-port') {{
                    $Sc.Arguments = ("$($Sc.Arguments) --remote-debugging-port=0").Trim()
                    $Sc.Save()
                    Write-Host "[install] Patched CDP flag on shortcut: $($_.FullName)"
                }}
            }}
        }} catch {{}}
    }}
}}
{setup_persistence_block}
"#
    );

    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &ps_script,
        ])
        .output()?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    if !stdout.trim().is_empty() {
        print!("{stdout}");
    }
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Windows shortcut/service setup failed: {stderr}").into());
    }

    let pid = if no_startup {
        start_daemon(paths, watch_themes)?
    } else {
        await_or_start_daemon(paths, watch_themes)?
    };

    let mem_note = format_pid_mem_note(pid);
    println!("[install] Rust daemon running silently (PID {pid}){mem_note}.");

    if read_port_info().is_none() {
        println!(
            "[install] Note: DevToolsActivePort not found yet. Quit Antigravity completely (System Tray -> Quit) and reopen from Start Menu."
        );
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn macos_plist_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("Library")
        .join("LaunchAgents")
        .join(format!("{SERVICE_LABEL}.plist"))
}

#[cfg(target_os = "macos")]
fn macos_gui_domain() -> Option<String> {
    let out = std::process::Command::new("id").arg("-u").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let uid = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if uid.is_empty() || !uid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(format!("gui/{uid}"))
}

#[cfg(target_os = "macos")]
fn bootout_macos_plist(plist_path: &Path) {
    let plist_s = plist_path.to_string_lossy();
    let ok = macos_gui_domain()
        .and_then(|dom| {
            std::process::Command::new("launchctl")
                .args(["bootout", &dom, plist_s.as_ref()])
                .output()
                .ok()
        })
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !ok {
        let _ = std::process::Command::new("launchctl")
            .args(["unload", plist_s.as_ref()])
            .output();
    }
}

#[cfg(target_os = "macos")]
fn install_macos(paths: &AppPaths, no_startup: bool, watch_themes: bool) -> Result<()> {
    use std::process::Command;

    if no_startup {
        stop_managed_service_if_any();
        let pid = start_daemon(paths, watch_themes)?;
        let mem_note = format_pid_mem_note(pid);
        println!("[install] Rust daemon running (PID {pid}){mem_note}.");
        if read_port_info().is_none() {
            println!(
                "[install] Note: DevToolsActivePort not found yet. Launch Antigravity with: open -a Antigravity --args --remote-debugging-port=0 (or set AGY_PORT_FILE)."
            );
        }
        return Ok(());
    }

    let daemon_exe = resolve_daemon_exe();
    let plist_path = macos_plist_path();
    let plist = render_macos_plist(
        &daemon_exe.to_string_lossy(),
        &paths.root.to_string_lossy(),
        &paths.log_file.to_string_lossy(),
        is_dedicated_daemon_exe(&daemon_exe),
        watch_themes,
    );
    atomic_write(&plist_path, plist.as_bytes())?;

    bootout_macos_plist(&plist_path);
    let plist_s = plist_path.to_string_lossy();
    let bootstrapped = macos_gui_domain()
        .and_then(|dom| {
            Command::new("launchctl")
                .args(["bootstrap", &dom, plist_s.as_ref()])
                .output()
                .ok()
        })
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !bootstrapped {
        let _ = Command::new("launchctl")
            .args(["load", "-w", plist_s.as_ref()])
            .output();
    }

    let pid = await_or_start_daemon(paths, watch_themes)?;
    let mem_note = format_pid_mem_note(pid);
    println!(
        "[install] LaunchAgent installed: {} (PID {pid}){mem_note}.",
        plist_path.display()
    );
    if read_port_info().is_none() {
        println!(
            "[install] Note: DevToolsActivePort not found yet. Launch Antigravity with: open -a Antigravity --args --remote-debugging-port=0 (or set AGY_PORT_FILE)."
        );
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn linux_systemd_unit_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(xdg).join("systemd").join("user")
    } else {
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        home.join(".config").join("systemd").join("user")
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn linux_user_applications_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(xdg).join("applications")
    } else {
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        home.join(".local").join("share").join("applications")
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn linux_system_applications_dirs() -> Vec<PathBuf> {
    let raw = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_string());
    raw.split(':')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| PathBuf::from(s).join("applications"))
        .collect()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn patch_linux_desktop_entries() {
    use std::collections::HashSet;
    use std::process::Command;

    let user_apps_dir = linux_user_applications_dir();
    let mut seen_names: HashSet<String> = HashSet::new();
    let mut any_written = false;

    for sys_dir in linux_system_applications_dirs() {
        let Ok(entries) = fs::read_dir(&sys_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name().to_string_lossy().into_owned();
            let lower = file_name.to_ascii_lowercase();
            if !lower.ends_with(".desktop")
                || !lower.contains("antigravity")
                || lower.contains("url-handler")
            {
                continue;
            }
            if !seen_names.insert(file_name.clone()) {
                continue;
            }
            let src_path = entry.path();
            if !src_path.is_file() {
                continue;
            }
            let dst_path = user_apps_dir.join(&file_name);
            if dst_path.is_file() {
                let existing = fs::read_to_string(&dst_path).unwrap_or_default();
                if !is_managed_desktop_copy(&existing) {
                    if !existing.contains("--remote-debugging-port") {
                        println!(
                            "[install] Skipped user-owned desktop override {} (add --remote-debugging-port=0 to its Exec= line manually).",
                            dst_path.display()
                        );
                    }
                    continue;
                }
            }
            let Ok(src_content) = fs::read_to_string(&src_path) else {
                continue;
            };
            if let Some(patched) = patch_desktop_entry_copy(&src_content) {
                if atomic_write(&dst_path, patched.as_bytes()).is_ok() {
                    println!(
                        "[install] Patched CDP flag in managed desktop override: {}",
                        dst_path.display()
                    );
                    any_written = true;
                }
            }
        }
    }

    if any_written {
        let _ = Command::new("update-desktop-database")
            .arg(&user_apps_dir)
            .output();
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn cleanup_linux_desktop_entries() {
    use std::process::Command;

    let user_apps_dir = linux_user_applications_dir();
    let Ok(entries) = fs::read_dir(&user_apps_dir) else {
        return;
    };
    let mut any_removed = false;
    for entry in entries.flatten() {
        let path = entry.path();
        let is_desktop = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("desktop"))
            .unwrap_or(false);
        if !is_desktop || !path.is_file() {
            continue;
        }
        if let Ok(content) = fs::read_to_string(&path) {
            if is_managed_desktop_copy(&content) && fs::remove_file(&path).is_ok() {
                println!(
                    "[uninstall] Removed managed desktop override: {}",
                    path.display()
                );
                any_removed = true;
            }
        }
    }
    if any_removed {
        let _ = Command::new("update-desktop-database")
            .arg(&user_apps_dir)
            .output();
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn install_linux(paths: &AppPaths, no_startup: bool, watch_themes: bool) -> Result<()> {
    use std::process::Command;

    patch_linux_desktop_entries();

    if no_startup {
        stop_managed_service_if_any();
        let pid = start_daemon(paths, watch_themes)?;
        let mem_note = format_pid_mem_note(pid);
        println!("[install] Rust daemon running (PID {pid}){mem_note}.");
        if read_port_info().is_none() {
            println!(
                "[install] Note: DevToolsActivePort not found yet. Quit Antigravity completely and relaunch from your app launcher (or run: antigravity --remote-debugging-port=0; override path via AGY_PORT_FILE)."
            );
        }
        return Ok(());
    }

    let daemon_exe = resolve_daemon_exe();
    let unit_path = linux_systemd_unit_dir().join(SYSTEMD_UNIT);
    let unit = render_systemd_unit(
        &daemon_exe.to_string_lossy(),
        &paths.root.to_string_lossy(),
        is_dedicated_daemon_exe(&daemon_exe),
        watch_themes,
    );
    atomic_write(&unit_path, unit.as_bytes())?;

    let _ = Command::new("systemctl")
        .args(["--user", "daemon-reload"])
        .output();
    let enabled = Command::new("systemctl")
        .args(["--user", "enable", SYSTEMD_UNIT])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    let restarted = if enabled {
        Command::new("systemctl")
            .args(["--user", "restart", SYSTEMD_UNIT])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    } else {
        false
    };

    let pid = await_or_start_daemon(paths, watch_themes)?;
    let mem_note = format_pid_mem_note(pid);
    if restarted {
        println!(
            "[install] systemd user service enabled & started: {SYSTEMD_UNIT} (PID {pid}){mem_note}."
        );
    } else {
        println!(
            "[install] systemd --user unavailable; started detached daemon (PID {pid}){mem_note}."
        );
    }

    if read_port_info().is_none() {
        println!(
            "[install] Note: DevToolsActivePort not found yet. Quit Antigravity completely and relaunch from your app launcher (or run: antigravity --remote-debugging-port=0; override path via AGY_PORT_FILE)."
        );
    }
    Ok(())
}

fn remove_autostart(paths: &AppPaths) {
    #[cfg(windows)]
    {
        use std::process::Command;
        let ps = format!(
            "$ErrorActionPreference = 'SilentlyContinue'; \
             if (Get-ScheduledTask -TaskName {t} -ErrorAction SilentlyContinue) {{ Stop-ScheduledTask -TaskName {t} -ErrorAction SilentlyContinue; Unregister-ScheduledTask -TaskName {t} -Confirm:$false -ErrorAction SilentlyContinue; Write-Host '[uninstall] Removed Windows Scheduled Task: {name}' }}; \
             $p = Join-Path ([Environment]::GetFolderPath('Startup')) 'AntigravityCustomTheme.lnk'; \
             if (Test-Path $p) {{ Remove-Item $p -Force; Write-Host \"[uninstall] Removed Startup shortcut: $p\" }}",
            t = ps_single_quote(WIN_TASK_NAME),
            name = WIN_TASK_NAME,
        );
        if let Ok(out) = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &ps])
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            if !text.trim().is_empty() {
                print!("{text}");
            }
        }
        if paths.legacy_vbs.is_file() {
            let _ = fs::remove_file(&paths.legacy_vbs);
            println!("[uninstall] Removed legacy silent-start.vbs.");
        }
    }

    #[cfg(target_os = "macos")]
    {
        let _ = paths;
        let plist = macos_plist_path();
        if plist.is_file() {
            bootout_macos_plist(&plist);
            let _ = fs::remove_file(&plist);
            println!("[uninstall] Removed LaunchAgent: {}", plist.display());
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = paths;
        let unit = linux_systemd_unit_dir().join(SYSTEMD_UNIT);
        if unit.is_file() {
            let _ = std::process::Command::new("systemctl")
                .args(["--user", "disable", "--now", SYSTEMD_UNIT])
                .output();
            let _ = fs::remove_file(&unit);
            let _ = std::process::Command::new("systemctl")
                .args(["--user", "daemon-reload"])
                .output();
            println!("[uninstall] Removed systemd user service: {}", unit.display());
        }
        cleanup_linux_desktop_entries();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemd_unit_quotes_exec_and_keeps_workdir_unquoted_with_spaces_and_percent() {
        let root = "/home/fahmi/Downloads/LAB GITHUB/100% Theme";
        let exe = "/home/fahmi/Downloads/LAB GITHUB/target/release/agy-theme-daemon";

        let unit = render_systemd_unit(exe, root, true, false);
        assert!(unit.contains(
            "WorkingDirectory=/home/fahmi/Downloads/LAB GITHUB/100%% Theme\n"
        ));
        assert!(unit.contains(
            "ExecStart=\"/home/fahmi/Downloads/LAB GITHUB/target/release/agy-theme-daemon\" --root \"/home/fahmi/Downloads/LAB GITHUB/100%% Theme\"\n"
        ));
        assert!(!unit.contains("WorkingDirectory=\""));
        assert!(!unit.contains(" daemon "));
        assert!(!unit.contains("--watch-themes"));

        let fallback_unit = render_systemd_unit(
            "/opt/My \"App\"/agy-theme",
            "/tmp/a\nb%c",
            false,
            true,
        );
        assert!(fallback_unit.contains("WorkingDirectory=/tmp/ab%%c\n"));
        assert!(fallback_unit.contains(
            "ExecStart=\"/opt/My \\\"App\\\"/agy-theme\" daemon --root \"/tmp/ab%%c\" --watch-themes\n"
        ));
    }

    #[test]
    fn macos_plist_escapes_xml_and_handles_dedicated_vs_cli_fallback() {
        let plist = render_macos_plist(
            "/Users/a & b/LAB <1>/agy-theme",
            "/Users/a & b/root's \"dir\"",
            "/Users/a & b/daemon.log",
            false,
            true,
        );
        assert!(plist.contains("<string>io.antigravity.custom-theme</string>"));
        assert!(plist.contains("<string>/Users/a &amp; b/LAB &lt;1&gt;/agy-theme</string>"));
        assert!(plist.contains("<string>daemon</string>"));
        assert!(plist.contains("<string>--root</string>"));
        assert!(plist.contains("<string>/Users/a &amp; b/root&apos;s &quot;dir&quot;</string>"));
        assert!(plist.contains("<string>--watch-themes</string>"));
        assert!(plist.contains("<string>/Users/a &amp; b/daemon.log</string>"));

        let dedicated = render_macos_plist(
            "/usr/local/bin/agy-theme-daemon",
            "/opt/agy",
            "/opt/agy/daemon.log",
            true,
            false,
        );
        assert!(!dedicated.contains("<string>daemon</string>"));
        assert!(!dedicated.contains("<string>--watch-themes</string>"));
    }

    #[test]
    fn desktop_exec_and_entry_patching_edge_cases() {
        // Basic %U field code
        assert_eq!(
            patch_desktop_exec_line("Exec=/usr/bin/antigravity %U").as_deref(),
            Some("Exec=/usr/bin/antigravity --remote-debugging-port=0 %U")
        );
        // Unquoted `--` separator before `%U`
        assert_eq!(
            patch_desktop_exec_line("Exec=/usr/bin/antigravity -- %U").as_deref(),
            Some("Exec=/usr/bin/antigravity --remote-debugging-port=0 -- %U")
        );
        // Literal `%%u` must NOT be treated as a field code
        assert_eq!(
            patch_desktop_exec_line("Exec=/usr/bin/antigravity --arg=%%u").as_deref(),
            Some("Exec=/usr/bin/antigravity --arg=%%u --remote-debugging-port=0")
        );
        // Quoted path with spaces and `%u` inside quotes
        assert_eq!(
            patch_desktop_exec_line("Exec=\"/opt/My %u App/antigravity\" %F").as_deref(),
            Some("Exec=\"/opt/My %u App/antigravity\" --remote-debugging-port=0 %F")
        );
        // Idempotent & empty & TryExec
        assert_eq!(
            patch_desktop_exec_line("Exec=/usr/bin/antigravity --remote-debugging-port=0 %U"),
            None
        );
        assert_eq!(patch_desktop_exec_line("Exec=   "), None);
        assert_eq!(patch_desktop_exec_line("TryExec=/usr/bin/antigravity"), None);

        // Full .desktop copy patching: [Desktop Entry] + [Desktop Action], preserves TryExec, adds marker once
        let sample = "[Desktop Entry]\nName=Antigravity\nTryExec=/usr/bin/antigravity\nExec=/usr/bin/antigravity %U\n\n[Desktop Action new-empty-window]\nName=New Empty Window\nExec=/usr/bin/antigravity --new-window %F\n\n[Other Section]\nExec=/usr/bin/untouched\n";
        assert!(!is_managed_desktop_copy(sample));

        let patched = patch_desktop_entry_copy(sample).expect("should patch desktop copy");
        assert!(is_managed_desktop_copy(&patched));
        assert!(patched.starts_with(DESKTOP_MANAGED_COPY_MARKER));
        assert!(patched.contains("TryExec=/usr/bin/antigravity\n"));
        assert!(patched.contains("Exec=/usr/bin/antigravity --remote-debugging-port=0 %U\n"));
        assert!(patched.contains("Exec=/usr/bin/antigravity --new-window --remote-debugging-port=0 %F\n"));
        assert!(patched.contains("[Other Section]\nExec=/usr/bin/untouched\n"));

        // Second pass must be idempotent (None)
        assert_eq!(patch_desktop_entry_copy(&patched), None);

        // User-owned override without marker is never detected as managed
        let user_owned = "# My custom desktop\n[Desktop Entry]\nExec=/usr/bin/antigravity\n";
        assert!(!is_managed_desktop_copy(user_owned));
    }

    #[test]
    fn is_dedicated_daemon_exe_matches_stem_case_insensitively() {
        assert!(is_dedicated_daemon_exe(Path::new("/usr/bin/agy-theme-daemon")));
        assert!(is_dedicated_daemon_exe(Path::new("AGY-THEME-DAEMON.EXE")));
        assert!(!is_dedicated_daemon_exe(Path::new("/usr/bin/agy-theme")));
    }
}
