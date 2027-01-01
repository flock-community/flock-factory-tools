//! `factory queue service` (DESIGN §3): what makes the system start the queue at boot or login and
//! after a crash. It is printed and not installed: what starts by itself is the person's to decide.

use std::fmt::Write as _;
use std::path::Path;

/// A service file, and how it is put in place.
pub(crate) struct Service {
    /// The file.
    pub file: String,
    /// The commands, with what each does.
    pub how: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum System {
    Systemd,
    Launchd,
}

impl System {
    pub(crate) fn here() -> System {
        match cfg!(target_os = "macos") {
            true => System::Launchd,
            false => System::Systemd,
        }
    }
}

/// The service of the queue of `repo`, run by `program` in the login shell `shell`, whose profile has the
/// settings of this machine.
pub(crate) fn service(
    system: System,
    repo: &Path,
    program: &Path,
    shell: &str,
) -> Result<Service, String> {
    let text = |path: &Path| {
        let text = path.to_str().unwrap_or("\\");
        // Each is quoted by a shell and by the service's own file, both with rules of their own.
        let odd = |c: char| c.is_control() || "'\"\\%$`<>&!".contains(c);
        match text.contains(odd) {
            true => Err(format!(
                "{}: a service can't have a path with quotes or other special characters",
                path.display()
            )),
            false => Ok(text.to_string()),
        }
    };
    let (dir, program, shell) = (text(repo)?, text(program)?, text(Path::new(shell))?);
    let name: String = repo
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let run = format!("exec '{program}' queue run --unattended");
    let mut how = String::new();
    let file = match system {
        System::Systemd => {
            let unit = format!("factory-{name}.service");
            let _ = write!(
                how,
                "Put it in place, start it, and have it start at boot without a login:\n\
                 \x20 mkdir -p ~/.config/systemd/user\n\
                 \x20 factory queue service > ~/.config/systemd/user/{unit}\n\
                 \x20 systemctl --user daemon-reload\n\
                 \x20 systemctl --user enable --now {unit}\n\
                 \x20 loginctl enable-linger\n\
                 What it prints: journalctl --user -u {unit} -f\n\
                 Start it again after `factory queue stop --undo`: systemctl --user start {unit}\n\
                 Take it away: systemctl --user disable --now {unit}\n"
            );
            // KillMode: the queue passes the stop on, so that each run is left to go on.
            format!(
                "[Unit]\n\
                 Description=Factory queue of {dir}\n\
                 StartLimitIntervalSec=0\n\
                 \n\
                 [Service]\n\
                 WorkingDirectory={dir}\n\
                 ExecStart=\"{shell}\" -lc \"{run}\"\n\
                 Restart=on-failure\n\
                 RestartSec=30\n\
                 KillMode=mixed\n\
                 TimeoutStopSec=120\n\
                 \n\
                 [Install]\n\
                 WantedBy=default.target\n"
            )
        }
        System::Launchd => {
            let label = format!("community.flock.factory.{name}");
            let plist = format!("~/Library/LaunchAgents/{label}.plist");
            let _ = write!(
                how,
                "Put it in place and start it; from then on it starts when you log in:\n\
                 \x20 mkdir -p ~/Library/LaunchAgents\n\
                 \x20 factory queue service > {plist}\n\
                 \x20 launchctl bootstrap gui/$(id -u) {plist}\n\
                 What it prints: tail -f '{dir}/.factory/queue.log'\n\
                 Start it again after `factory queue stop --undo`: launchctl kickstart gui/$(id -u)/{label}\n\
                 Take it away: launchctl bootout gui/$(id -u)/{label}, and remove the file\n"
            );
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                 <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
                 <plist version=\"1.0\">\n\
                 <dict>\n\
                 \x20 <key>Label</key><string>{label}</string>\n\
                 \x20 <key>ProgramArguments</key>\n\
                 \x20 <array><string>{shell}</string><string>-lc</string><string>{run}</string></array>\n\
                 \x20 <key>WorkingDirectory</key><string>{dir}</string>\n\
                 \x20 <key>RunAtLoad</key><true/>\n\
                 \x20 <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>\n\
                 \x20 <key>ThrottleInterval</key><integer>30</integer>\n\
                 \x20 <key>ExitTimeOut</key><integer>120</integer>\n\
                 \x20 <key>StandardOutPath</key><string>{dir}/.factory/queue.log</string>\n\
                 \x20 <key>StandardErrorPath</key><string>{dir}/.factory/queue.log</string>\n\
                 </dict>\n\
                 </plist>\n"
            )
        }
    };
    Ok(Service { file, how })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(system: System, repo: &str) -> Result<Service, String> {
        service(
            system,
            Path::new(repo),
            Path::new("/home/ann/.cargo/bin/factory"),
            "/bin/bash",
        )
    }

    #[test]
    fn systemd_starts_it_again_after_a_crash_and_not_after_a_stop() {
        let made = of(System::Systemd, "/home/ann/price service").unwrap();
        for line in [
            "WorkingDirectory=/home/ann/price service",
            "ExecStart=\"/bin/bash\" -lc \"exec '/home/ann/.cargo/bin/factory' queue run --unattended\"",
            "Restart=on-failure",
            "WantedBy=default.target",
        ] {
            assert!(
                made.file.lines().any(|l| l == line),
                "{line}\n{}",
                made.file
            );
        }
        assert!(
            made.how.contains("factory-price-service.service"),
            "{}",
            made.how
        );
    }

    #[test]
    fn launchd_gets_a_list_it_can_read() {
        let made = of(System::Launchd, "/Users/ann/price").unwrap();
        assert!(made.file.contains("<key>SuccessfulExit</key><false/>"));
        if cfg!(target_os = "macos") {
            let path = std::env::temp_dir().join(format!("factory-{}.plist", std::process::id()));
            std::fs::write(&path, &made.file).unwrap();
            let lint = std::process::Command::new("plutil")
                .arg("-lint")
                .arg(&path)
                .output();
            std::fs::remove_file(&path).unwrap();
            let lint = lint.unwrap();
            assert!(lint.status.success(), "{lint:?}\n{}", made.file);
        }
    }

    #[test]
    fn a_path_that_could_say_something_else_is_refused() {
        for repo in [
            "/home/a'b",
            "/home/$(id)",
            "/home/a%h",
            "/home/a\nb",
            "/home/<x>",
        ] {
            for system in [System::Systemd, System::Launchd] {
                assert!(of(system, repo).is_err(), "{repo}");
            }
        }
    }
}
