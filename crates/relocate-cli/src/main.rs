//! `relocate` — command-line front end to relocate-core.

use clap::{Args, Parser, Subcommand};
use relocate_core::execute::{undo_conflicts, Progress};
use relocate_core::plan::{ChangeKind, Mode, Options, Plan};
use relocate_core::{journal, Env, Hooks, Os, UndoOptions};
use std::collections::BTreeSet;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "relocate",
    version,
    about = "Move a project folder and keep your AI coding tools' history attached to it"
)]
struct Cli {
    /// Use this directory as the home folder (testing against a copy of the stores).
    #[arg(long, global = true, env = "RELOCATE_HOME")]
    home: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args, Clone)]
struct PlanArgs {
    /// Current project folder (with --repair: where it used to be).
    old: PathBuf,
    /// New project folder path.
    new: PathBuf,
    /// The folder was already moved by hand; only fix the tools' history.
    #[arg(long)]
    repair: bool,
    /// Only update index/metadata paths, not paths inside chat transcripts.
    #[arg(long)]
    no_deep: bool,
    /// Comma-separated adapter ids (claude-code, claude-desktop, codex, vscode, copilot-cli).
    #[arg(long, value_delimiter = ',')]
    only: Option<Vec<String>>,
    /// Proceed although CLI tools (not VS Code / Claude app) are running.
    #[arg(long)]
    ignore_running: bool,
    /// Machine-readable output.
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Show what would change (dry run).
    Plan(PlanArgs),
    /// Move the folder and update the tools' history.
    Move {
        #[command(flatten)]
        args: PlanArgs,
        /// Do not ask for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// List past moves.
    History {
        #[arg(long)]
        json: bool,
    },
    /// Undo a past move.
    Undo {
        journal_id: String,
        /// Restore even if a tool wrote to a file after the move (those writes are lost).
        #[arg(long)]
        force: bool,
        #[arg(long)]
        ignore_running: bool,
    },
    /// Show which tools are installed.
    Detect {
        #[arg(long)]
        json: bool,
    },
}

fn env_for(home: &Option<PathBuf>) -> Env {
    match home {
        Some(h) => {
            let mut e = Env::fake(h, Os::current());
            e.processes = None; // still check the real running tools
            e
        }
        None => Env::real(),
    }
}

fn options(a: &PlanArgs) -> Result<Options, String> {
    let include = match &a.only {
        None => None,
        Some(v) => {
            let known: BTreeSet<String> = relocate_core::adapters::all()
                .iter()
                .map(|a| a.id().to_string())
                .collect();
            let set: BTreeSet<String> = v
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if let Some(bad) = set.iter().find(|s| !known.contains(*s)) {
                return Err(format!(
                    "unknown tool `{bad}`; known: {}",
                    known.into_iter().collect::<Vec<_>>().join(", ")
                ));
            }
            Some(set)
        }
    };
    Ok(Options {
        deep_rewrite: !a.no_deep,
        mode: if a.repair {
            Mode::RepairOnly
        } else {
            Mode::Move
        },
        include,
        ignore_running: a.ignore_running,
        force_copy: false,
    })
}

fn print_plan(p: &Plan) {
    println!("{} → {}", p.mapping.old, p.mapping.new);
    println!(
        "mode: {}, transcripts: {}",
        match p.options.mode {
            Mode::Move => "move",
            Mode::RepairOnly => "repair history only",
        },
        if p.options.deep_rewrite {
            "updated"
        } else {
            "left as-is"
        }
    );
    println!();
    for a in &p.adapters {
        let state = if !a.detection.installed {
            "not found".to_string()
        } else if !a.included {
            "excluded".to_string()
        } else if let Some(e) = &a.error {
            format!("scan failed: {e}")
        } else {
            format!(
                "{} session(s), {} change(s)",
                a.sessions_found, a.change_count
            )
        };
        println!("  {:<20} {}", a.display_name, state);
        for c in p.changes.iter().filter(|c| c.adapter == a.id) {
            let tag = match &c.kind {
                ChangeKind::RenamePath { .. } => "rename",
                ChangeKind::RewriteFile { .. } => "edit",
                ChangeKind::SqliteUpdate { .. } => "db",
                ChangeKind::MergeDir { .. } => "merge",
                ChangeKind::LateBound { .. } => "later",
            };
            println!("      [{tag}] {}", c.summary);
        }
        for w in &a.warnings {
            println!("      ! {}", w.message);
        }
    }
    for w in &p.warnings {
        println!("  ! {}", w.message);
    }
    if !p.blockers.is_empty() {
        println!();
        for b in &p.blockers {
            let o = if b.overridable && p.options.ignore_running {
                " (ignored)"
            } else if b.overridable {
                " (override with --ignore-running)"
            } else {
                ""
            };
            println!("  ✗ {}{}", b.message, o);
        }
    }
}

fn confirm(q: &str) -> bool {
    eprint!("{q} [y/N] ");
    let _ = std::io::stderr().flush();
    let mut s = String::new();
    let _ = std::io::stdin().lock().read_line(&mut s);
    matches!(s.trim(), "y" | "Y" | "yes")
}

fn run(cli: Cli) -> Result<ExitCode, String> {
    let env = env_for(&cli.home);
    match cli.cmd {
        Cmd::Plan(a) => {
            let o = options(&a)?;
            let p = relocate_core::plan(&env, &a.old, &a.new, &o).map_err(|e| e.to_string())?;
            if a.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&p).map_err(|e| e.to_string())?
                );
            } else {
                print_plan(&p);
            }
            Ok(if p.is_blocked() {
                ExitCode::from(2)
            } else {
                ExitCode::SUCCESS
            })
        }
        Cmd::Move { args, yes } => {
            let o = options(&args)?;
            let p =
                relocate_core::plan(&env, &args.old, &args.new, &o).map_err(|e| e.to_string())?;
            if !args.json {
                print_plan(&p);
            }
            if p.is_blocked() {
                return Err("blocked by the problems above; nothing was changed".into());
            }
            if !yes && !confirm("Proceed?") {
                return Err("cancelled; nothing was changed".into());
            }
            let mut cb = |pr: Progress| match pr {
                Progress::Phase { name } => eprintln!("» {name}"),
                Progress::Step {
                    done,
                    total,
                    summary,
                } if done < total => eprintln!("  [{}/{}] {}", done + 1, total, summary),
                Progress::Copy {
                    files_done,
                    files_total,
                } if files_done % 500 == 0 || files_done == files_total => {
                    eprintln!("  copied {files_done}/{files_total} files")
                }
                _ => {}
            };
            let mut hooks = Hooks {
                fail_after_step: None,
                progress: Some(&mut cb),
                cancel: None,
            };
            let rep = relocate_core::execute(&env, &p, &mut hooks).map_err(|e| e.to_string())?;
            if args.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&rep).map_err(|e| e.to_string())?
                );
            } else {
                for w in &rep.warnings {
                    println!("  ! {}", w.message);
                }
                println!("Done. Undo with: relocate undo {}", rep.journal_id);
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::History { json } => {
            let list = journal::list(&env).map_err(|e| e.to_string())?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?
                );
            } else if list.is_empty() {
                println!("No moves yet.");
            } else {
                for m in list {
                    println!(
                        "{}  {:<12} {} → {}",
                        m.id,
                        format!("{:?}", m.status),
                        m.old,
                        m.new
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Undo {
            journal_id,
            force,
            ignore_running,
        } => {
            let c = undo_conflicts(&env, &journal_id).map_err(|e| e.to_string())?;
            for m in &c {
                eprintln!("  ! {m}");
            }
            let r = relocate_core::undo(
                &env,
                &journal_id,
                &UndoOptions {
                    force,
                    ignore_running,
                },
            )
            .map_err(|e| e.to_string())?;
            println!(
                "Undone {} ({} steps reversed).",
                r.journal_id, r.steps_reversed
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Detect { json } => {
            let d = relocate_core::scan::detect_all(&env);
            if json {
                let v: Vec<_> = d
                    .iter()
                    .map(|(id, name, det)| serde_json::json!({"id": id, "displayName": name, "detection": det}))
                    .collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?
                );
            } else {
                for (_, name, det) in d {
                    println!(
                        "  {:<20} {}",
                        name,
                        if det.installed {
                            det.data_dir
                                .map(|p| p.display().to_string())
                                .unwrap_or_default()
                        } else {
                            "not found".into()
                        }
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("relocate: {e}");
            ExitCode::FAILURE
        }
    }
}
