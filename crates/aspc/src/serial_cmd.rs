use airspace_proto::{ExitCode, Request, Response, SerialDoc};
use airspace_term::{Role, paint};
use std::fmt::Write as _;

use crate::cli::{PrintLogs, SerialCommand};
use crate::{Ctx, Done, Failure, Follow, submit_streaming};

pub fn serial(ctx: &Ctx, command: SerialCommand) -> Done {
    let repo_text = |repo: &crate::cli::RepoArg| -> Result<String, Failure> {
        Ok(ctx
            .repo(repo.repo.as_deref())?
            .to_string_lossy()
            .into_owned())
    };
    let request = match command {
        SerialCommand::List(repo) => {
            let response = ctx.request(Request::SerialList {
                repo: repo_text(&repo)?,
            })?;
            let Response::Serial(doc) = response else {
                return Err(Failure::new(
                    ExitCode::Internal,
                    "unexpected reply to serial_list",
                ));
            };
            if ctx.json {
                ctx.print_json(&Response::Serial(doc))?;
            } else {
                print!("{}", render_serial(&doc, ctx));
            }
            return Ok(ExitCode::Success);
        }
        SerialCommand::Add {
            step,
            unit,
            reason,
            evidence,
            note,
            repo,
        } => Request::SerialAdd {
            repo: repo_text(&repo)?,
            step,
            unit,
            reason,
            evidence,
            note,
        },
        SerialCommand::Remove { step, unit, repo } => Request::SerialRemove {
            repo: repo_text(&repo)?,
            step,
            unit,
        },
        SerialCommand::Dismiss { step, unit, repo } => Request::SerialDismiss {
            repo: repo_text(&repo)?,
            step,
            unit,
        },
        SerialCommand::Prove {
            submission,
            step,
            unit,
            runs,
            seed,
            repo,
        } => {
            let runs = match runs {
                Some(runs) => runs,
                None => ctx.config()?.gate.prove_runs,
            };
            if runs == 0 {
                return Err(Failure::usage("--runs must be at least 1"));
            }
            let request = Request::SerialProve {
                submission_token: Some(crate::submission_token(submission.token)?),
                repo: repo_text(&repo)?,
                step,
                unit,
                runs,
                seed,
                label: None,
                client: None,
            };
            let options = Follow {
                prove: Some((runs, seed)),
                ..Follow::plain(PrintLogs::Failed, None)
            };
            return submit_streaming(ctx, request, &options);
        }
    };
    let response = ctx.request(request)?;
    if ctx.json {
        ctx.print_json(&response)?;
    } else if let Response::Applied { detail, .. } = &response {
        println!("{detail}");
    }
    Ok(ExitCode::Success)
}

pub fn render_serial(doc: &SerialDoc, ctx: &Ctx) -> String {
    let mut text = format!(
        "{} · {} entries · {} pending\n",
        doc.repo,
        doc.entries.len(),
        doc.proposals.len()
    );
    for entry in &doc.entries {
        let _ = writeln!(
            text,
            "{} {} {}  {}",
            paint("■", Role::Waiting, ctx.out_level),
            entry.step,
            entry.unit,
            paint(
                &format!("since {} · {}", entry.since, entry.reason),
                Role::Label,
                ctx.out_level
            )
        );
    }
    for proposal in &doc.proposals {
        let _ = writeln!(
            text,
            "{} {} {}  {}",
            paint(Role::Waiting.glyph(), Role::Waiting, ctx.out_level),
            proposal.step,
            proposal.unit,
            paint(
                &format!("proposed by {} at {}", proposal.gate, proposal.observed_at),
                Role::Label,
                ctx.out_level
            )
        );
    }
    text
}
