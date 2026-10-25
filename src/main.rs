// This map and the mode table below are the code that compiles and dispatches.
mod brief; // Markdown frontmatter and the prompt body
mod cli; // Arguments, pinned adapters and watchdog settings
mod client; // ACP v1 callbacks, connection and watchdog
mod configuration; // Advertised mode, model and effort selection
mod events; // Full bidirectional wire log and permission audit
mod git; // Before/after repository diff snapshots
mod policy; // Per-brief permission matching and path confinement
mod processes; // Process table snapshots, tracking, spinning and cleanup
mod reply; // Reopened session lifetime and cumulative turn artifacts
mod runner; // Run and reply lifetime, watchdog, cancellation and artifacts
mod status; // State transitions and atomic status/handover publication
mod turns; // Same-session continuations after policy rejection

use std::error::Error;

type MainResult<Output> = Result<Output, Box<dyn Error + Send + Sync>>;

struct Mode {
    name: &'static str,
    arguments: &'static str,
    summary: &'static str,
    run: fn(&[String]) -> MainResult<()>,
}

const MODES: &[Mode] = &[
    Mode {
        name: "run",
        arguments: "<brief.md> --repo <dir>",
        summary: "Run one brief through ACP v1 and write its handover, status and events",
        run: run_brief,
    },
    Mode {
        name: "doctor",
        arguments: "[--data-dir <dir>] [--kill]",
        summary: "Find and optionally stop processes left by previous runs",
        run: processes::doctor,
    },
    Mode {
        name: "reply",
        arguments: "<status.json> <message.md>",
        summary: "Continue an existing ACP session",
        run: reply_message,
    },
];

fn main() -> MainResult<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let Some(first) = arguments.first() else {
        print!("{}", help());
        return Ok(());
    };
    if first == "--help" || first == "-h" {
        print!("{}", help());
        return Ok(());
    }
    for mode in MODES {
        if first == mode.name {
            return (mode.run)(&arguments[1..]);
        }
    }
    Err(format!("unknown mode {first:?}; see --help").into())
}

fn reply_message(arguments: &[String]) -> MainResult<()> {
    if arguments.len() < 2 {
        return Err("reply requires <status.json> <message.md>; see --help".into());
    }
    let (options, status) = cli::Options::reply(
        arguments[0].clone().into(),
        arguments[1].clone().into(),
        &arguments[2..],
    )?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(reply::run(options, status))
}

fn run_brief(arguments: &[String]) -> MainResult<()> {
    if arguments == ["--help"] || arguments == ["-h"] {
        print!("{}", help());
        return Ok(());
    }
    let options = cli::Options::parse(arguments)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(runner::run(options))
}

fn help() -> String {
    let mut text = String::from("kratt-v5 — one brief, one ACP v1 turn\n\nModes:\n");
    for mode in MODES {
        text.push_str(&format!(
            "  {} {}\n    {}\n",
            mode.name, mode.arguments, mode.summary
        ));
    }
    text.push_str(cli::FLAGS);
    text
}

#[cfg(test)]
mod tests {
    #[test]
    fn help_lists_modes_and_flags() {
        let help = super::help();
        for flag in [
            "run",
            "doctor",
            "reply",
            "--agent",
            "--repo",
            "--effort",
            "--data-dir",
            "--mode",
            "--out",
            "--idle-limit-secs",
            "--total-limit-secs",
            "--sample-secs",
            "--spin-cpu",
            "--spin-secs",
        ] {
            assert!(help.contains(flag), "{flag}");
        }
    }
}
