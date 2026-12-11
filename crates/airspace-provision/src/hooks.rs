use std::fmt;

const RESERVED_PREFIX: &str = "AIRSPACE_";

/// What a finished setup hook left behind; `exit_code` is `None` when it timed out or was killed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HookOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
}

impl HookOutput {
    pub(crate) fn into_env(self) -> Result<Vec<(String, String)>, HookError> {
        match self.exit_code {
            Some(0) => parse_hook_output(&self.stdout),
            exit_code => Err(HookError::Failed { exit_code }),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HookError {
    Failed { exit_code: Option<i32> },
    ReservedKey { line: usize, key: String },
    MissingEquals { line: usize },
    EmptyKey { line: usize },
    Template { message: String },
}

impl fmt::Display for HookError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failed {
                exit_code: Some(code),
            } => write!(f, "setup hook exited {code}"),
            Self::Failed { exit_code: None } => f.write_str("setup hook timed out or was killed"),
            Self::ReservedKey { line, key } => {
                write!(f, "hook output line {line}: {key} is reserved for airspace")
            }
            Self::MissingEquals { line } => {
                write!(f, "hook output line {line} is not KEY=VALUE")
            }
            Self::EmptyKey { line } => write!(f, "hook output line {line} has an empty key"),
            Self::Template { message } => f.write_str(message),
        }
    }
}

impl std::error::Error for HookError {}

/// Reads the `KEY=VALUE` lines a setup hook prints, in order. The value is everything after the
/// first `=`.
pub fn parse_hook_output(stdout: &str) -> Result<Vec<(String, String)>, HookError> {
    let mut env = Vec::new();
    for (index, line) in stdout.lines().enumerate() {
        let line_no = index + 1;
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(HookError::MissingEquals { line: line_no });
        };
        if key.is_empty() {
            return Err(HookError::EmptyKey { line: line_no });
        }
        if key.starts_with(RESERVED_PREFIX) {
            return Err(HookError::ReservedKey {
                line: line_no,
                key: key.to_owned(),
            });
        }
        env.push((key.to_owned(), value.to_owned()));
    }
    Ok(env)
}
