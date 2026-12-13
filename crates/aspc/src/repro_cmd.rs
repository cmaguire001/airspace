use airspace_proto::Request;

use crate::cli::ReproArgs;
use crate::{Ctx, Done, Follow, submit_streaming};

pub fn repro(ctx: &Ctx, args: ReproArgs) -> Done {
    let request = Request::SubmitRepro {
        submission_token: Some(crate::submission_token(args.submission.token)?),
        id: args.id,
        step: args.step,
        shard: args.shard,
        label: None,
    };
    submit_streaming(ctx, request, &Follow::plain(args.print_logs, args.report))
}
