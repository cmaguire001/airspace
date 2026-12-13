use std::io::{self, IsTerminal as _, Write as _};
use std::time::{Duration, Instant};

use airspace_model::parse_duration;
use airspace_proto::{ExitCode, StatusDoc};
use airspace_term::{render_board, render_board_with_headroom, render_connecting, render_offline};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{Errno, read};
use rustix::termios::{OptionalActions, Termios, tcgetattr, tcgetwinsize, tcsetattr};

use crate::render::{STATUS_BUDGET, read_status, status_config};
use crate::{Ctx, Done, Failure};

const DEFAULT_WIDTH: usize = 120;

pub fn top(ctx: &Ctx, interval: &str, once: bool) -> Done {
    let interval = parse_duration(interval)
        .map_err(|error| Failure::usage(format!("--interval {interval}: {error}")))?;
    if interval.is_zero() || Timespec::try_from(interval).is_err() {
        return Err(Failure::usage(
            "--interval must be a positive, representable duration",
        ));
    }
    let stdout = io::stdout();
    let first = if ctx.no_local {
        Some(
            read_status(&ctx.socket, Instant::now() + STATUS_BUDGET)
                .map_err(|_| ctx.local_refused())?,
        )
    } else {
        None
    };
    let result = if once || !stdout.is_terminal() {
        let frame = first
            .or_else(|| read_status(&ctx.socket, Instant::now() + STATUS_BUDGET).ok())
            .map_or_else(
                || render_offline(0, None, ctx.out_level),
                |status| board(ctx, &status, &stdout),
            );
        writeln!(stdout.lock(), "{frame}")
    } else {
        live(ctx, interval, stdout, first)
    };
    result.map_err(|error| Failure::new(ExitCode::Internal, format!("top: {error}")))?;
    Ok(ExitCode::Success)
}

fn board(ctx: &Ctx, status: &StatusDoc, stdout: &io::Stdout) -> String {
    let width = tcgetwinsize(stdout)
        .ok()
        .map(|size| usize::from(size.ws_col))
        .filter(|width| *width != 0)
        .unwrap_or(DEFAULT_WIDTH);
    status_config(&ctx.paths, status).map_or_else(
        || render_board(status, width, ctx.out_level),
        |config| {
            render_board_with_headroom(status, width, ctx.out_level, config.cpu.headroom_threads)
        },
    )
}

fn live(
    ctx: &Ctx,
    interval: Duration,
    stdout: io::Stdout,
    mut first: Option<Box<StatusDoc>>,
) -> io::Result<()> {
    let mut terminal = Terminal::enter(io::stdin(), stdout)?;
    terminal.draw(&render_connecting(ctx.out_level))?;
    let started = Instant::now();
    let mut last_good = None;
    loop {
        let refresh = Instant::now();
        let frame = if let Some(status) = first
            .take()
            .or_else(|| read_status(&ctx.socket, refresh + interval.min(STATUS_BUDGET)).ok())
        {
            let frame = board(ctx, &status, &terminal.stdout);
            last_good = Some((Instant::now(), status.sampled_at));
            frame
        } else {
            let (since, time) = last_good.as_ref().map_or((started, None), |(since, time)| {
                (*since, Some(time.as_str()))
            });
            render_offline(since.elapsed().as_secs(), time, ctx.out_level)
        };
        terminal.draw(&frame)?;
        if terminal.wait(refresh, interval)? {
            return Ok(());
        }
    }
}

struct Terminal {
    stdin: io::Stdin,
    stdout: io::Stdout,
    original: Option<Termios>,
}

impl Terminal {
    fn enter(stdin: io::Stdin, stdout: io::Stdout) -> io::Result<Self> {
        let original = stdin.is_terminal().then(|| tcgetattr(&stdin)).transpose()?;
        let mut terminal = Self {
            stdin,
            stdout,
            original,
        };
        if let Some(original) = &terminal.original {
            let mut raw = original.clone();
            raw.make_raw();
            tcsetattr(&terminal.stdin, OptionalActions::Now, &raw)?;
        }
        terminal.write(b"\x1b[?1049h\x1b[?25l")?;
        Ok(terminal)
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut out = self.stdout.lock();
        out.write_all(bytes)?;
        out.flush()
    }

    fn draw(&mut self, frame: &str) -> io::Result<()> {
        self.write(format!("\x1b[H\x1b[J{}", frame.replace('\n', "\r\n")).as_bytes())
    }

    fn wait(&self, refresh: Instant, interval: Duration) -> io::Result<bool> {
        let mut input = [PollFd::new(&self.stdin, PollFlags::IN)];
        loop {
            let remaining = interval.saturating_sub(refresh.elapsed());
            let timeout = Timespec::try_from(remaining).expect("interval was checked");
            match poll(&mut input, Some(&timeout)) {
                Ok(0) => return Ok(false),
                Err(Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
                Ok(_) => {}
            }
            let mut keys = [0u8; 64];
            match read(&self.stdin, &mut keys) {
                Ok(0) => return Ok(true),
                Ok(count) if keys[..count].iter().any(|key| matches!(key, b'q' | 3)) => {
                    return Ok(true);
                }
                Ok(_) | Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
            if remaining.is_zero() {
                return Ok(false);
            }
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if let Some(original) = &self.original {
            let _ = tcsetattr(&self.stdin, OptionalActions::Now, original);
        }
        let _ = self.write(b"\x1b[?25h\x1b[?1049l");
    }
}
