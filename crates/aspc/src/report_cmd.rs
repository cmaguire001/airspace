use airspace_proto::{ExitCode, Response};
use airspace_store::summarise;
use airspace_term::render_report;
use jiff::Timestamp;

use crate::{Ctx, Done, Failure};

pub fn report(ctx: &Ctx, days: u32) -> Done {
    let history = summarise(&ctx.paths.state_dir, days, Timestamp::now()).map_err(|error| {
        Failure::new(
            ExitCode::Internal,
            format!("history {}: {error}", ctx.paths.state_dir.display()),
        )
    })?;
    if ctx.json {
        ctx.print_json(&Response::History(Box::new(history)))?;
    } else {
        println!("{}", render_report(&history, ctx.out_level));
    }
    Ok(ExitCode::Success)
}
