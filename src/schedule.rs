/// Supported cadences for generated OS-native cleanup schedules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "frontend", derive(clap::ValueEnum))]
pub enum ScheduleCadence {
    /// Run once per day.
    Daily,
    /// Run once per week.
    Weekly,
}

fn xml_escape(input: &str) -> String {
    let mut escaped = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            other => escaped.push(other),
        }
    }
    escaped
}

fn format_systemd_exec_path(bin_path: &str) -> String {
    let escaped_spec = bin_path.replace('%', "%%").replace('$', "$$");
    if escaped_spec
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '$'))
    {
        let escaped = escaped_spec.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    } else {
        escaped_spec
    }
}

fn powershell_escape_single_quoted(input: &str) -> String {
    input.replace('\'', "''")
}

/// Renders a macOS `launchd` XML plist template that runs `dust --all --dry-run`.
pub fn render_macos_launchd(cadence: ScheduleCadence, bin_path: &str) -> String {
    let escaped_bin = xml_escape(bin_path);
    let calendar_interval = match cadence {
        ScheduleCadence::Daily => {
            "        <key>Hour</key>\n        <integer>9</integer>\n        <key>Minute</key>\n        <integer>0</integer>"
        }
        ScheduleCadence::Weekly => {
            "        <key>Weekday</key>\n        <integer>0</integer>\n        <key>Hour</key>\n        <integer>9</integer>\n        <key>Minute</key>\n        <integer>0</integer>"
        }
    };

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- Save to ~/Library/LaunchAgents/com.dust.cleanup.plist and load with:
     launchctl load -w ~/Library/LaunchAgents/com.dust.cleanup.plist
     Switch from dry-run to trash mode once you are satisfied with the preview. -->
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.dust.cleanup</string>
    <key>ProgramArguments</key>
    <array>
        <string>{escaped_bin}</string>
        <string>--all</string>
        <string>--dry-run</string>
    </array>
    <key>StartCalendarInterval</key>
    <dict>
{calendar_interval}
    </dict>
    <key>StandardOutPath</key>
    <string>/tmp/dust-cleanup.out.log</string>
    <key>StandardErrorPath</key>
    <string>/tmp/dust-cleanup.err.log</string>
</dict>
</plist>
"#
    )
}

/// Renders Linux `systemd` user `.service` and `.timer` unit templates that run `dust --all --dry-run`.
pub fn render_linux_systemd(cadence: ScheduleCadence, bin_path: &str) -> String {
    let exec_bin = format_systemd_exec_path(bin_path);
    let on_calendar = match cadence {
        ScheduleCadence::Daily => "daily",
        ScheduleCadence::Weekly => "weekly",
    };

    format!(
        r#"# Save the service unit to ~/.config/systemd/user/dust-cleanup.service
# and the timer unit to ~/.config/systemd/user/dust-cleanup.timer, then enable with:
#   systemctl --user daemon-reload
#   systemctl --user enable --now dust-cleanup.timer
# Replace --dry-run with --trash --yes once you are satisfied with the preview.

# --- dust-cleanup.service ---
[Unit]
Description=Dust scheduled cache cleanup (dry-run)

[Service]
Type=oneshot
ExecStart={exec_bin} --all --dry-run

# --- dust-cleanup.timer ---
[Unit]
Description=Run Dust cache cleanup ({on_calendar})

[Timer]
OnCalendar={on_calendar}
Persistent=true

[Install]
WantedBy=timers.target
"#
    )
}

/// Renders a Windows Task Scheduler PowerShell script that registers a `dust --all --dry-run` task.
pub fn render_windows_task_scheduler(cadence: ScheduleCadence, bin_path: &str) -> String {
    let escaped_bin = powershell_escape_single_quoted(bin_path);
    let trigger = match cadence {
        ScheduleCadence::Daily => "New-ScheduledTaskTrigger -Daily -At 9am",
        ScheduleCadence::Weekly => "New-ScheduledTaskTrigger -Weekly -DaysOfWeek Sunday -At 9am",
    };

    format!(
        r#"# Run in PowerShell to register a scheduled Dust dry-run task.
# Replace --dry-run with --trash --yes once you are satisfied with the preview.
$Action = New-ScheduledTaskAction -Execute '{escaped_bin}' -Argument '--all --dry-run'
$Trigger = {trigger}
Register-ScheduledTask -TaskName 'DustCleanup' -Action $Action -Trigger $Trigger -Description 'Dust scheduled cache cleanup (dry-run)'
"#
    )
}

/// Renders the schedule template for the current target operating system.
pub fn render_current_os_schedule(cadence: ScheduleCadence, bin_path: &str) -> String {
    #[cfg(target_os = "macos")]
    {
        render_macos_launchd(cadence, bin_path)
    }
    #[cfg(target_os = "windows")]
    {
        render_windows_task_scheduler(cadence, bin_path)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        render_linux_systemd(cadence, bin_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_launchd_template_contains_plist_dry_run_and_cadence() {
        let daily = render_macos_launchd(ScheduleCadence::Daily, "/usr/local/bin/dust");
        assert!(daily.contains("<?xml version=\"1.0\""));
        assert!(daily.contains("<plist version=\"1.0\">"));
        assert!(daily.contains("<string>/usr/local/bin/dust</string>"));
        assert!(daily.contains("<string>--all</string>"));
        assert!(daily.contains("<string>--dry-run</string>"));
        assert!(daily.contains("<key>StartCalendarInterval</key>"));
        assert!(!daily.contains("<key>Weekday</key>"));

        let weekly = render_macos_launchd(ScheduleCadence::Weekly, "/usr/local/bin/dust");
        assert!(weekly.contains("<key>Weekday</key>"));
        assert!(weekly.contains("<string>--dry-run</string>"));
    }

    #[test]
    fn linux_systemd_template_contains_service_timer_dry_run_and_cadence() {
        let daily = render_linux_systemd(ScheduleCadence::Daily, "/home/dev/.local/bin/dust");
        assert!(daily.contains("[Unit]"));
        assert!(daily.contains("[Service]"));
        assert!(daily.contains("[Timer]"));
        assert!(daily.contains("/home/dev/.local/bin/dust"));
        assert!(daily.contains("--all --dry-run"));
        assert!(daily.contains("OnCalendar=daily"));

        let weekly = render_linux_systemd(ScheduleCadence::Weekly, "/home/dev/.local/bin/dust");
        assert!(weekly.contains("OnCalendar=weekly"));
        assert!(weekly.contains("--all --dry-run"));
    }

    #[test]
    fn windows_task_scheduler_template_contains_powershell_dry_run_and_cadence() {
        let daily = render_windows_task_scheduler(
            ScheduleCadence::Daily,
            r"C:\Users\dev\.cargo\bin\dust.exe",
        );
        assert!(daily.contains("Register-ScheduledTask"));
        assert!(daily.contains(r"C:\Users\dev\.cargo\bin\dust.exe"));
        assert!(daily.contains("--all --dry-run"));
        assert!(daily.contains("-Daily"));

        let weekly = render_windows_task_scheduler(
            ScheduleCadence::Weekly,
            r"C:\Users\dev\.cargo\bin\dust.exe",
        );
        assert!(weekly.contains("Register-ScheduledTask"));
        assert!(weekly.contains("--all --dry-run"));
        assert!(weekly.contains("-Weekly"));
    }

    #[test]
    fn current_os_schedule_matches_platform_renderer() {
        let rendered = render_current_os_schedule(ScheduleCadence::Daily, "/bin/dust");
        assert!(rendered.contains("--dry-run"));
        #[cfg(target_os = "macos")]
        assert!(rendered.contains("<plist version=\"1.0\">"));
        #[cfg(target_os = "linux")]
        assert!(rendered.contains("OnCalendar=daily"));
        #[cfg(target_os = "windows")]
        assert!(rendered.contains("Register-ScheduledTask"));
    }

    #[test]
    fn escaping_handles_spaces_quotes_percent_dollar_and_xml_chars() {
        assert_eq!(
            xml_escape(r#"/opt/a&b/<c>"d"'e'"#),
            "/opt/a&amp;b/&lt;c&gt;&quot;d&quot;&apos;e&apos;"
        );
        let plist = render_macos_launchd(ScheduleCadence::Daily, "/Users/a&b/my bin/dust");
        assert!(plist.contains("<string>/Users/a&amp;b/my bin/dust</string>"));

        assert_eq!(
            format_systemd_exec_path("/opt/100%/dust"),
            "/opt/100%%/dust"
        );
        assert_eq!(
            format_systemd_exec_path("/opt/my bin/dust"),
            "\"/opt/my bin/dust\""
        );
        assert_eq!(
            format_systemd_exec_path("/opt/o'hare/$home/100%/dust"),
            "\"/opt/o'hare/$$home/100%%/dust\""
        );
        assert_eq!(
            format_systemd_exec_path(r#"/opt/a"b\c/dust"#),
            r#""/opt/a\"b\\c/dust""#
        );

        assert_eq!(
            powershell_escape_single_quoted(r"C:\Users\O'Hare\bin\dust.exe"),
            r"C:\Users\O''Hare\bin\dust.exe"
        );
        let ps = render_windows_task_scheduler(
            ScheduleCadence::Daily,
            r"C:\Users\O'Hare\My Apps\dust.exe",
        );
        assert!(ps.contains(r"-Execute 'C:\Users\O''Hare\My Apps\dust.exe'"));
    }
}
