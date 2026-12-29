//! Keeps the machine from sleeping while agents work on the server.
//!
//! On Linux this holds a logind inhibitor through `systemd-inhibit` for as long
//! as there is work. The lid switch is included when the session may inhibit
//! it; otherwise only sleep and idle are blocked.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct KeepAwake {
    child: Option<Child>,
    /// The inhibitor failed with the lid switch included.
    without_lid: bool,
    unavailable: bool,
    started: Option<Instant>,
}

impl KeepAwake {
    /// Holds or releases the inhibitor so that it matches `busy`.
    pub fn set(&mut self, busy: bool) {
        if !busy {
            self.release();
            return;
        }
        if self.unavailable {
            return;
        }
        if let Some(child) = self.child.as_mut() {
            match child.try_wait() {
                Ok(None) => return,
                Ok(Some(_)) | Err(_) => {
                    // A quick exit means the inhibitor was refused.
                    let quick = self
                        .started
                        .is_some_and(|started| started.elapsed() < Duration::from_secs(2));
                    self.child = None;
                    if quick && !self.without_lid {
                        self.without_lid = true;
                    } else if quick {
                        self.unavailable = true;
                        eprintln!("[host] could not keep the machine awake: systemd-inhibit refused");
                        return;
                    }
                }
            }
        }
        self.start();
    }

    #[must_use]
    pub fn active(&self) -> bool {
        self.child.is_some()
    }

    #[cfg(target_os = "linux")]
    fn start(&mut self) {
        let what = if self.without_lid {
            "sleep:idle"
        } else {
            "sleep:idle:handle-lid-switch"
        };
        let spawned = Command::new("systemd-inhibit")
            .arg(format!("--what={what}"))
            .args(["--who=Akerflux", "--why=Agents are working", "--mode=block"])
            .args(["sleep", "infinity"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match spawned {
            Ok(child) => {
                self.child = Some(child);
                self.started = Some(Instant::now());
            }
            Err(error) => {
                self.unavailable = true;
                eprintln!("[host] could not keep the machine awake: {error}");
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn start(&mut self) {
        self.unavailable = true;
    }

    fn release(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        self.release();
    }
}
