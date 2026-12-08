#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-printer-queue-management: CUPS print-queue administration.
//!
//! Real implementation over the CUPS command line: `lpstat` queue/state
//! enumeration, `lpadmin` queue create/remove/default, `cupsenable`/
//! `cupsdisable`/`cupsaccept`/`cupsreject` state control, `lpinfo`
//! device/driver discovery, and `cancel` job control.
//!
//! Backend binaries are env-overridable: `SIGMAOS_LPSTAT`,
//! `SIGMAOS_LPADMIN`, `SIGMAOS_LPINFO`, `SIGMAOS_CANCEL`,
//! `SIGMAOS_CUPSENABLE`, `SIGMAOS_CUPSDISABLE`, `SIGMAOS_CUPSACCEPT`,
//! `SIGMAOS_CUPSREJECT`.

use std::io;
use std::process::{Command, Stdio};

/// Administrative state of a queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminState {
    /// `lpadmin -E` / enabled.
    Enabled,
    /// `lpadmin -D` / disabled.
    Disabled,
}

/// Job-processing state from `lpstat -p`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobState {
    /// `is idle`
    Idle,
    /// `is printing job N`
    Printing(u32),
    /// `is processing job N`
    Processing(u32),
    /// Any other reported state text.
    Other(String),
}

/// A CUPS queue.
#[derive(Debug, Clone, PartialEq)]
pub struct Queue {
    /// Queue name.
    pub name: String,
    /// Processing state.
    pub state: JobState,
    /// Enabled/disabled (lpadmin -E/-D).
    pub admin: AdminState,
    /// Accepting jobs (cupsaccept/cupsreject).
    pub accepting: bool,
    /// Device URI from `lpstat -v` when known.
    pub uri: Option<String>,
}

fn tool(env: &str, default: &str) -> String {
    std::env::var(env)
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn run(prog: &str, args: &[&str]) -> io::Result<std::process::Output> {
    Command::new(prog).args(args).stdin(Stdio::null()).output()
}

fn run_str(prog: &str, args: &[&str]) -> io::Result<String> {
    let out = run(prog, args)?;
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Parse one `lpstat -p` line:
/// `printer NAME is STATE[.][ enabled|disabled since|until ...]`
pub fn parse_lpstat_p(line: &str) -> Option<(String, JobState, AdminState)> {
    let line = line.trim();
    let rest = line.strip_prefix("printer ")?;
    let (name, rest) = rest.split_once(" is ")?;
    let name = name.trim().to_string();
    // State text ends at the first '.'; the admin clause follows.
    let (state_txt, admin_txt) = match rest.split_once('.') {
        Some((s, a)) => (s.trim(), a),
        None => (rest.trim(), ""),
    };
    let state = if state_txt == "idle" {
        JobState::Idle
    } else if let Some(job) = state_txt
        .strip_prefix("printing job ")
        .and_then(|n| n.trim().parse::<u32>().ok())
    {
        JobState::Printing(job)
    } else if let Some(job) = state_txt
        .strip_prefix("processing job ")
        .and_then(|n| n.trim().parse::<u32>().ok())
    {
        JobState::Processing(job)
    } else {
        JobState::Other(state_txt.to_string())
    };
    let admin = if admin_txt.trim_start().starts_with("disabled") {
        AdminState::Disabled
    } else {
        AdminState::Enabled
    };
    Some((name, state, admin))
}

/// Parse `lpstat -a` lines:
/// `NAME accepting requests since ...` / `NAME not accepting requests ...`
pub fn parse_lpstat_a(out: &str) -> Vec<(String, bool)> {
    let mut v = Vec::new();
    for line in out.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        // Name ends at first whitespace; rest tells accepting state.
        let Some((name, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let accepting = rest.trim_start().starts_with("accepting");
        v.push((name.to_string(), accepting));
    }
    v
}

/// Parse `lpstat -v` lines: `device for NAME: URI`
pub fn parse_lpstat_v(out: &str) -> Vec<(String, String)> {
    let mut v = Vec::new();
    for line in out.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("device for ") {
            if let Some((name, uri)) = rest.split_once(": ") {
                v.push((name.trim().to_string(), uri.trim().to_string()));
            }
        }
    }
    v
}

/// Enumerate all queues with merged state from `lpstat -p -a -v`.
pub fn list_queues() -> io::Result<Vec<Queue>> {
    let lpstat = tool("SIGMAOS_LPSTAT", "lpstat");
    let p = run_str(&lpstat, &["-p"])?;
    let a = run_str(&lpstat, &["-a"]).unwrap_or_default();
    let v = run_str(&lpstat, &["-v"]).unwrap_or_default();

    let accepting: std::collections::HashMap<String, bool> =
        parse_lpstat_a(&a).into_iter().collect();
    let uris: std::collections::HashMap<String, String> = parse_lpstat_v(&v).into_iter().collect();

    let mut queues = Vec::new();
    for line in p.lines() {
        let Some((name, state, admin)) = parse_lpstat_p(line) else {
            continue;
        };
        queues.push(Queue {
            accepting: accepting.get(&name).copied().unwrap_or(true),
            uri: uris.get(&name).cloned(),
            name,
            state,
            admin,
        });
    }
    Ok(queues)
}

/// Find a queue by name.
pub fn find_queue<'a>(queues: &'a [Queue], name: &str) -> Option<&'a Queue> {
    queues.iter().find(|q| q.name == name)
}

fn cups_ctl(tool_env: &str, default: &str, name: &str) -> io::Result<()> {
    let prog = tool(tool_env, default);
    let out = run(&prog, &[name])?;
    if out.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{prog} {name} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

/// Create a queue: `lpadmin -p NAME -E -v URI -m PPD` (or `-P ppd-file`).
pub fn add_queue(name: &str, uri: &str, ppd: &str) -> io::Result<()> {
    if name.is_empty() || uri.is_empty() || ppd.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "add: name, uri and ppd are required",
        ));
    }
    let lpadmin = tool("SIGMAOS_LPADMIN", "lpadmin");
    // `-m` takes a PPD model name; `-P` a file path. Use -P when the arg
    // looks like a path, else -m.
    let ppd_flag = if ppd.contains('/') { "-P" } else { "-m" };
    let out = run(&lpadmin, &["-p", name, "-E", "-v", uri, ppd_flag, ppd])?;
    if out.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "lpadmin failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

/// Remove a queue: `lpadmin -x NAME`.
pub fn remove_queue(name: &str) -> io::Result<()> {
    let lpadmin = tool("SIGMAOS_LPADMIN", "lpadmin");
    let out = run(&lpadmin, &["-x", name])?;
    if out.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "lpadmin -x failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

/// Set the system default queue: `lpadmin -d NAME`.
pub fn set_default(name: &str) -> io::Result<()> {
    let lpadmin = tool("SIGMAOS_LPADMIN", "lpadmin");
    let out = run(&lpadmin, &["-d", name])?;
    if out.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "lpadmin -d failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

/// Enable/disable job processing.
pub fn set_enabled(name: &str, enabled: bool) -> io::Result<()> {
    cups_ctl(
        if enabled {
            "SIGMAOS_CUPSENABLE"
        } else {
            "SIGMAOS_CUPSDISABLE"
        },
        if enabled { "cupsenable" } else { "cupsdisable" },
        name,
    )
}

/// Accept/reject new jobs.
pub fn set_accepting(name: &str, accepting: bool) -> io::Result<()> {
    cups_ctl(
        if accepting {
            "SIGMAOS_CUPSACCEPT"
        } else {
            "SIGMAOS_CUPSREJECT"
        },
        if accepting {
            "cupsaccept"
        } else {
            "cupsreject"
        },
        name,
    )
}

/// Cancel jobs: `cancel -a NAME` (all on queue) or a specific job id.
pub fn cancel(jobspec: &str) -> io::Result<()> {
    let cancel = tool("SIGMAOS_CANCEL", "cancel");
    let out = run(&cancel, &[jobspec])?;
    if out.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "cancel failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

/// `lpinfo -v` device URIs.
pub fn list_device_uris() -> io::Result<Vec<String>> {
    let lpinfo = tool("SIGMAOS_LPINFO", "lpinfo");
    let out = run_str(&lpinfo, &["-v"])?;
    Ok(out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect())
}

/// `lpinfo -m` driver/PPD list, optionally filtered by substring.
pub fn list_drivers(filter: Option<&str>) -> io::Result<Vec<String>> {
    let lpinfo = tool("SIGMAOS_LPINFO", "lpinfo");
    let out = run_str(&lpinfo, &["-m"])?;
    Ok(out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter(|l| filter.is_none_or(|f| l.to_ascii_lowercase().contains(&f.to_ascii_lowercase())))
        .map(str::to_string)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_lpstat_p_real() {
        let (n, s, a) = parse_lpstat_p(
            "printer Canon_MF240 is idle.  enabled since Monday 07 December 2026 02:05:45 PM",
        )
        .unwrap();
        assert_eq!(n, "Canon_MF240");
        assert_eq!(s, JobState::Idle);
        assert_eq!(a, AdminState::Enabled);

        let (_, s2, a2) =
            parse_lpstat_p("printer HP_Laser is printing job 42. disabled since Tue 01 Jan 2020")
                .unwrap();
        assert_eq!(s2, JobState::Printing(42));
        assert_eq!(a2, AdminState::Disabled);
        assert!(parse_lpstat_p("no system default destination").is_none());
    }

    #[test]
    fn parse_lpstat_a_v() {
        let a = parse_lpstat_a(
            "Canon_MF240 accepting requests since Monday\n\
             Old_Printer not accepting requests since Tuesday\n",
        );
        assert_eq!(
            a,
            vec![
                ("Canon_MF240".to_string(), true),
                ("Old_Printer".to_string(), false),
            ]
        );
        let v = parse_lpstat_v("device for Canon_MF240: socket://192.168.1.91:9100\n");
        assert_eq!(v[0].1, "socket://192.168.1.91:9100");
    }

    #[test]
    fn list_queues_stubbed() {
        let dir = std::env::temp_dir().join(format!("sigcups-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let stub = dir.join("lpstat");
        std::fs::write(
            &stub,
            "#!/bin/sh\ncase \"$1\" in\n\
             -p) echo \"printer TestPrinter is idle.  enabled since Mon 01 Jan 2024\";;\n\
             -a) echo \"TestPrinter accepting requests since Mon 01 Jan 2024\";;\n\
             -v) echo \"device for TestPrinter: ipp://printer.local/ipp\";;\n\
esac\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::env::set_var("SIGMAOS_LPSTAT", &stub);
        let qs = list_queues().unwrap();
        std::env::remove_var("SIGMAOS_LPSTAT");
        assert_eq!(qs.len(), 1);
        assert_eq!(qs[0].name, "TestPrinter");
        assert!(qs[0].accepting);
        assert_eq!(qs[0].uri.as_deref(), Some("ipp://printer.local/ipp"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_queue_rejects_empty() {
        assert!(add_queue("", "ipp://x", "drv").is_err());
        assert!(add_queue("q", "", "drv").is_err());
    }
}
