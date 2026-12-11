#![deny(unsafe_code)]

mod hooks;
mod pool;

pub use hooks::{HookError, HookOutput, parse_hook_output};
pub use pool::{
    Acquire, Hook, InstanceRecord, Pools, SetupResult, Teardown, instance_name, repo_slug,
};
