#![forbid(unsafe_code)]
//! SigmaOS-printer-queue-management — CUPS queue administration CLI.
//!
//! Commands:
//!   list                    — queues with state/admin/accepting/uri
//!   add <name> <uri> <ppd>  — create queue (lpadmin -p -E -v -m/-P)
//!   remove <name>           — lpadmin -x
//!   enable|disable <name>   — cupsenable/cupsdisable
//!   accept|reject <name>    — cupsaccept/cupsreject
//!   default <name>          — lpadmin -d
//!   cancel <job|printer>    — cancel
//!   devices                 — lpinfo -v
//!   drivers [substr]        — lpinfo -m [filtered]

use std::process::ExitCode;

use printer_queue_management::{
    add_queue, find_queue, list_device_uris, list_drivers, list_queues, remove_queue,
    set_accepting, set_default, set_enabled, AdminState, JobState,
};

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-printers: {msg}");
    ExitCode::FAILURE
}

const USAGE: &str = "usage: sigmaos-printers <command>\n\
         \n\
         commands:\n\
         \x20 list\n\
         \x20 add <name> <device-uri> <ppd-or-model>\n\
         \x20 remove <name>\n\
         \x20 enable <name> | disable <name>\n\
         \x20 accept <name> | reject <name>\n\
         \x20 default <name>\n\
         \x20 cancel <job-id-or--a printer>\n\
         \x20 devices\n\
         \x20 drivers [filter]";

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

fn help() -> ! {
    println!("{USAGE}");
    std::process::exit(0);
}

fn state_str(q: &printer_queue_management::Queue) -> String {
    let job = match &q.state {
        JobState::Idle => "idle".to_string(),
        JobState::Printing(n) => format!("printing job {n}"),
        JobState::Processing(n) => format!("processing job {n}"),
        JobState::Other(s) => s.clone(),
    };
    let admin = match q.admin {
        AdminState::Enabled => "enabled",
        AdminState::Disabled => "disabled",
    };
    let acc = if q.accepting {
        "accepting"
    } else {
        "rejecting"
    };
    format!("{job}, {admin}, {acc}")
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        help();
    }
    let Some((cmd, rest)) = args.split_first() else {
        usage();
    };
    match cmd.as_str() {
        "list" => match list_queues() {
            Ok(qs) => {
                if qs.is_empty() {
                    println!("no queues configured");
                }
                for q in &qs {
                    let uri = q.uri.as_deref().unwrap_or("-");
                    println!("{:<24} {:<38} {}", q.name, uri, state_str(q));
                }
                ExitCode::SUCCESS
            }
            Err(e) => fail(format!("lpstat failed: {e}")),
        },
        "add" => {
            let (Some(name), Some(uri), Some(ppd)) = (rest.first(), rest.get(1), rest.get(2))
            else {
                return fail("usage: add <name> <device-uri> <ppd-or-model>");
            };
            match add_queue(name, uri, ppd) {
                Ok(()) => {
                    println!("added queue {name}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "remove" => {
            let Some(name) = rest.first() else {
                return fail("usage: remove <name>");
            };
            match remove_queue(name) {
                Ok(()) => {
                    println!("removed queue {name}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "enable" | "disable" | "accept" | "reject" => {
            let Some(name) = rest.first() else {
                return fail(format!("usage: {cmd} <name>"));
            };
            let queues = match list_queues() {
                Ok(q) => q,
                Err(e) => return fail(format!("lpstat failed: {e}")),
            };
            if find_queue(&queues, name).is_none() {
                return fail(format!("no such queue: {name}"));
            }
            let res = match cmd.as_str() {
                "enable" => set_enabled(name, true),
                "disable" => set_enabled(name, false),
                "accept" => set_accepting(name, true),
                _ => set_accepting(name, false),
            };
            match res {
                Ok(()) => {
                    println!("{cmd} {name}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "default" => {
            let Some(name) = rest.first() else {
                return fail("usage: default <name>");
            };
            match set_default(name) {
                Ok(()) => {
                    println!("default queue: {name}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "cancel" => {
            // Supports `cancel <job>` and `cancel -a <printer>`.
            if rest.is_empty() {
                return fail("usage: cancel <job-id> | cancel -a <printer>");
            }
            let prog = std::env::var("SIGMAOS_CANCEL").unwrap_or_else(|_| "cancel".into());
            let spec = if rest[0] == "-a" {
                let Some(p) = rest.get(1) else {
                    return fail("usage: cancel -a <printer>");
                };
                format!("-a {p}")
            } else {
                rest[0].clone()
            };
            let argv: Vec<&str> = spec
                .split_once(' ')
                .map(|(f, s)| vec![f, s])
                .unwrap_or_else(|| vec![spec.as_str()]);
            match std::process::Command::new(prog).args(&argv).status() {
                Ok(s) if s.success() => {
                    println!("cancelled {spec}");
                    ExitCode::SUCCESS
                }
                Ok(s) => fail(format!("cancel exited {s}")),
                Err(e) => fail(format!("cancel failed: {e}")),
            }
        }
        "devices" => match list_device_uris() {
            Ok(uris) => {
                for u in &uris {
                    println!("{u}");
                }
                ExitCode::SUCCESS
            }
            Err(e) => fail(format!("lpinfo -v failed: {e}")),
        },
        "drivers" => match list_drivers(rest.first().map(String::as_str)) {
            Ok(d) => {
                for x in d.iter().take(50) {
                    println!("{x}");
                }
                ExitCode::SUCCESS
            }
            Err(e) => fail(format!("lpinfo -m failed: {e}")),
        },
        _ => usage(),
    }
}
