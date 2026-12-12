use std::path::{Component, Path};
use std::process::Command;

use airspace_decl::{RepoDecl, load_repo};
use airspace_lint::{Finding, lint_file};
use airspace_proto::{ExitCode, Severity};
use airspace_term::{Role, paint};

use crate::cli::LintArgs;
use crate::{Ctx, Done, Failure, decl_failure};

pub fn lint(ctx: &Ctx, args: &LintArgs) -> Done {
    let repo = ctx.repo(args.repo.as_deref())?;
    let decl = load_repo(&repo).map_err(|error| decl_failure(&error))?;
    let allowed = allowed_rules(decl.as_ref());
    let mut findings = Vec::new();
    if args.paths.is_empty() {
        let base = args.base.as_deref().unwrap_or("HEAD");
        let mut files = git_paths(
            &repo,
            &[
                "diff",
                "--name-only",
                "--diff-filter=ACMR",
                "-z",
                "--end-of-options",
                base,
                "--",
            ],
        )?;
        files.extend(git_paths(
            &repo,
            &["ls-files", "--others", "--exclude-standard", "-z"],
        )?);
        files.sort();
        files.dedup();
        for file in files {
            findings.extend(lint_path(&repo, &file, &allowed)?);
        }
    } else {
        for path in &args.paths {
            let absolute = ctx.cwd.join(path);
            let text = std::fs::read_to_string(&absolute)
                .map_err(|error| Failure::usage(format!("{}: {error}", path.display())))?;
            findings.extend(lint_file(path, &text, &allowed));
        }
    }
    if ctx.json {
        ctx.print_json(&findings)?;
    } else {
        for finding in &findings {
            println!("{}", finding_line(finding, ctx));
        }
    }
    Ok(
        if findings
            .iter()
            .any(|finding| finding.severity == Severity::Error)
        {
            ExitCode::LintFailed
        } else {
            ExitCode::Success
        },
    )
}

fn finding_line(finding: &Finding, ctx: &Ctx) -> String {
    let (word, role) = match finding.severity {
        Severity::Error => ("error", Role::Failed),
        Severity::Warning => ("warning", Role::Waiting),
    };
    format!(
        "{}:{}:{}: {} {}: {}",
        finding.path,
        finding.line,
        finding.col,
        paint(word, role, ctx.out_level),
        finding.rule,
        finding.message
    )
}

fn allowed_rules(decl: Option<&RepoDecl>) -> Vec<String> {
    decl.map(|decl| decl.lint.allow.clone()).unwrap_or_default()
}

/// Findings in untracked test files, which `git diff` against a base never lists.
pub fn untracked_findings(repo: &Path, decl: Option<&RepoDecl>) -> Result<Vec<Finding>, Failure> {
    let allowed = allowed_rules(decl);
    let mut findings = Vec::new();
    for file in git_paths(repo, &["ls-files", "--others", "--exclude-standard", "-z"])? {
        findings.extend(lint_path(repo, &file, &allowed)?);
    }
    Ok(findings)
}

fn lint_path(repo: &Path, file: &str, allowed: &[String]) -> Result<Vec<Finding>, Failure> {
    if !airspace_lint::is_test_file(file)
        || !Path::new(file)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Ok(Vec::new());
    }
    match std::fs::read_to_string(repo.join(file)) {
        Ok(text) => Ok(lint_file(file, &text, allowed)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(Failure::new(ExitCode::Internal, format!("{file}: {error}"))),
    }
}

fn git_paths(repo: &Path, args: &[&str]) -> Result<Vec<String>, Failure> {
    let output = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .map_err(|error| Failure::new(ExitCode::Internal, format!("git: {error}")))?;
    if !output.status.success() {
        return Err(Failure::usage(format!(
            "git {}: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .filter_map(|path| std::str::from_utf8(path).ok().map(str::to_owned))
        .collect())
}
