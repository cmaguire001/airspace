use std::borrow::Borrow;
use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::Timestamp;
use serde::{Deserialize, Deserializer, Serialize, de};
use toml::Spanned;

use crate::{CpuList, HostFacts, parse_duration, parse_percent, parse_size};

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

#[derive(Clone, Debug, PartialEq)]
pub struct MachineConfig {
    pub cpu: CpuConfig,
    pub memory: MemoryConfig,
    pub pressure: PressureConfig,
    pub queue: QueueConfig,
    pub profile: ProfileConfig,
    pub profiles: BTreeMap<String, Profile>,
    pub dashboard: DashboardConfig,
    pub ports: PortConfig,
    pub resources: ResourceConfig,
    pub gate: GateConfig,
    pub stop: StopConfig,
    pub sampler: SamplerConfig,
    pub enforcement: EnforcementConfig,
    pub route: RouteConfig,
}

impl MachineConfig {
    pub fn resolve(raw: Option<&str>, host: impl Borrow<HostFacts>) -> Result<Self, ConfigError> {
        Self::resolve_with_state_dir(raw, host.borrow(), &state_dir())
    }

    pub fn resolve_with_state_dir(
        raw: Option<&str>,
        host: &HostFacts,
        state_dir: &Path,
    ) -> Result<Self, ConfigError> {
        let raw = raw.unwrap_or_default();
        let table: MachineTable = toml::from_str(raw).map_err(|error| ConfigError {
            line: line_at(raw, error.span().map_or(0, |span| span.start)),
            detail: error.to_string(),
        })?;
        let cpu = table.cpu.resolve(host.threads);
        let memory = table.memory.resolve(host.mem_total);
        let builtin = Profile {
            keep_cpus: CpuList::default(),
            max_threads: host.threads.saturating_sub(cpu.headroom_threads),
            margin: memory.desktop_cushion,
            new_work: NewWork::Start,
            priority: BTreeMap::new(),
        };
        let mut profile_tables = table.profiles;
        let desk = profile_tables
            .remove("desk")
            .unwrap_or_default()
            .resolve(&builtin, &builtin);
        let mut profiles: BTreeMap<_, _> = profile_tables
            .into_iter()
            .map(|(name, dials)| (name, dials.resolve(&desk, &builtin)))
            .collect();
        profiles.insert("desk".into(), desk);
        let default = if let Some(default) = table.profile.default {
            if !profiles.contains_key(default.get_ref()) {
                return Err(ConfigError {
                    line: line_at(raw, default.span().start),
                    detail: format!(
                        "profile.default names unknown profile {:?}",
                        default.get_ref()
                    ),
                });
            }
            default.into_inner()
        } else {
            "desk".into()
        };

        Ok(Self {
            cpu,
            memory,
            pressure: table.pressure.resolve(),
            queue: table.queue.resolve(),
            profile: ProfileConfig { default },
            profiles,
            dashboard: table.dashboard.resolve(state_dir),
            ports: table.ports.resolve(),
            resources: table.resources.resolve(),
            gate: table.gate.resolve(host.threads),
            stop: table.stop.resolve(),
            sampler: table.sampler.resolve(),
            enforcement: table.enforcement.resolve(),
            route: table.route.resolve(),
        })
    }

    pub fn profile(&self, name: &str) -> Option<&Profile> {
        self.profiles.get(name)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfigError {
    line: usize,
    detail: String,
}

impl ConfigError {
    pub fn line(&self) -> usize {
        self.line
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "machine.toml line {}: {}", self.line, self.detail)
    }
}

impl std::error::Error for ConfigError {}

fn line_at(raw: &str, offset: usize) -> usize {
    raw.as_bytes()[..offset]
        .split(|&byte| byte == b'\n')
        .count()
}

fn state_dir() -> PathBuf {
    let get = |name| {
        env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    get("AIRSPACE_STATE_DIR").unwrap_or_else(|| {
        get("XDG_STATE_HOME")
            .unwrap_or_else(|| get("HOME").unwrap_or_default().join(".local/state"))
            .join("airspace")
    })
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct MachineTable {
    cpu: CpuTable,
    memory: MemoryTable,
    pressure: PressureTable,
    queue: QueueTable,
    profile: ProfileSelection,
    profiles: BTreeMap<String, ProfileTable>,
    dashboard: DashboardTable,
    ports: PortTable,
    resources: ResourceTable,
    gate: GateTable,
    stop: StopTable,
    sampler: SamplerTable,
    enforcement: EnforcementTable,
    route: RouteTable,
}

macro_rules! config_table {
    (
        $config:ident, $table:ident $(, $context:ident: $context_ty:ty)? {
            $($key:ident: $ty:ty $(as $input:ty)? => $resolve:expr,)*
        }
    ) => {
        #[derive(Clone, Debug, PartialEq)]
        pub struct $config {
            $(pub $key: $ty,)*
        }

        #[derive(Default, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        struct $table {
            $($key: Option<config_table!(@input $ty $(as $input)?)>,)*
        }

        impl $table {
            fn resolve(self $(, $context: $context_ty)?) -> $config {
                let Self { $($key,)* } = self;
                $config { $($key: $resolve,)* }
            }
        }
    };
    (@input $ty:ty as $input:ty) => { $input };
    (@input $ty:ty) => { $ty };
}

config_table! {
    CpuConfig, CpuTable, threads: u32 {
        headroom_threads: u32 as Auto<u32> => auto(headroom_threads, (threads / 16).max(1)),
        window: Duration as Time => value(window, Duration::from_secs(10)),
        start_charge: Duration as Time => value(start_charge, Duration::from_secs(10)),
    }
}

config_table! {
    MemoryConfig, MemoryTable, total: u64 {
        mode: MemoryMode => mode.unwrap_or(MemoryMode::Shadow),
        desktop_cushion: u64 as Auto<Size> => auto(desktop_cushion, percent_bytes(total, 7).max(2 * GIB)),
        growth_horizon: Duration as Time => value(growth_horizon, Duration::from_secs(5)),
        sample_interval: Duration as Time => value(sample_interval, Duration::from_millis(250)),
        idle_sample_interval: Duration as Time => value(idle_sample_interval, Duration::from_secs(1)),
        startup_settle: Duration as Time => value(startup_settle, Duration::from_secs(2)),
        large_cutoff: u64 as Auto<Size> => auto(large_cutoff, percent_bytes(total, 13).max(4 * GIB)),
        unknown_estimate: u64 as Auto<Size> => auto(unknown_estimate, percent_bytes(total, 7).max(GIB)),
        estimate_percentile: u32 as Percentile => value(estimate_percentile, 95),
        estimate_margin: f64 as Percent => value(estimate_margin, 0.15),
        estimate_margin_min: u64 as Size => value(estimate_margin_min, 256 * MIB),
        history_runs: u32 => history_runs.unwrap_or(100),
        min_runs_for_tail: u32 => min_runs_for_tail.unwrap_or(40),
        cap_margin: f64 as Percent => value(cap_margin, 0.25),
        cap_margin_min: u64 as Size => value(cap_margin_min, 512 * MIB),
        retry_factor: f64 as RetryFactor => value(retry_factor, 1.25),
        cap_retries: u32 => cap_retries.unwrap_or(1),
    }
}

config_table! {
    PressureConfig, PressureTable {
        window: Duration as Time => value(window, Duration::from_secs(2)),
        pause_some: f64 as Percent => value(pause_some, 0.05),
        urgent_full: f64 as Percent => value(urgent_full, 0.02),
        stop_some: f64 as Percent => value(stop_some, 0.10),
        stop_windows: u32 => stop_windows.unwrap_or(2),
        resume_some: f64 as Percent => value(resume_some, 0.02),
        resume_windows: u32 => resume_windows.unwrap_or(2),
    }
}

config_table! {
    QueueConfig, QueueTable {
        backfill_age_limit: Duration as Time => value(backfill_age_limit, Duration::from_secs(600)),
        client_grace: Duration as Time => value(client_grace, Duration::from_secs(30)),
        ready_hold: Duration as Time => value(ready_hold, Duration::from_secs(120)),
        result_retention: Duration as Time => value(result_retention, Duration::from_secs(86_400)),
        max_requeues: u32 => max_requeues.unwrap_or(3),
    }
}

config_table! {
    DashboardConfig, DashboardTable, state_dir: &Path {
        enabled: bool => enabled.unwrap_or(true),
        listen: SocketAddr => listen.unwrap_or_else(|| SocketAddr::from((Ipv4Addr::LOCALHOST, 7461))),
        lan: Option<SocketAddr> as Lan => value(lan, None),
        token_file: PathBuf as TokenFile => match token_file {
            Some(TokenFile(path)) if path != Path::new("auto") => path,
            _ => state_dir.join("dashboard.token"),
        },
    }
}

config_table! {
    PortConfig, PortTable {
        range: RangeInclusive<u16> as Ports => value(range, 20_000..=29_999),
    }
}

config_table! {
    ResourceConfig, ResourceTable {
        setup_timeout: Duration as Time => value(setup_timeout, Duration::from_secs(300)),
        teardown_timeout: Duration as Time => value(teardown_timeout, Duration::from_secs(120)),
        idle_teardown: Duration as Time => value(idle_teardown, Duration::from_secs(600)),
    }
}

config_table! {
    GateConfig, GateTable, threads: u32 {
        shard_target: Duration as Time => value(shard_target, Duration::from_secs(60)),
        max_shards: u32 as Auto<u32> => auto(max_shards, threads.saturating_mul(2)),
        unknown_unit_duration: Duration as Time => value(unknown_unit_duration, Duration::from_secs(5)),
        default_timeout: Duration as Time => value(default_timeout, Duration::from_secs(1800)),
        guard: Guard => guard.unwrap_or(Guard::Write),
        guard_max_units: u32 => guard_max_units.unwrap_or(16),
        prove_runs: u32 => prove_runs.unwrap_or(3),
    }
}

config_table! {
    StopConfig, StopTable {
        grace: Duration as Time => value(grace, Duration::from_secs(10)),
    }
}

config_table! {
    SamplerConfig, SamplerTable {
        history_interval: Duration as Time => value(history_interval, Duration::from_secs(60)),
        rotate_bytes: u64 as Size => value(rotate_bytes, 64 * MIB),
    }
}

config_table! {
    EnforcementConfig, EnforcementTable {
        mode: EnforcementMode => mode.unwrap_or(EnforcementMode::Auto),
        recheck: Duration as Time => value(recheck, Duration::from_secs(30)),
        conflicts: Vec<Conflict> => conflicts.unwrap_or_else(|| vec![Conflict {
            name: "dp-referee".into(),
            socket: "$XDG_RUNTIME_DIR/dp-referee/dp-referee.sock".into(),
        }]),
    }
}

config_table! {
    RouteConfig, RouteTable {
        enabled: bool => enabled.unwrap_or(true),
        heavy: Vec<String> => heavy.unwrap_or_default(),
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Conflict {
    pub name: String,
    pub socket: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MemoryMode {
    Shadow,
    Enforce,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EnforcementMode {
    Auto,
    Advisory,
    Cgroup,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Guard {
    Write,
    Report,
    Off,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileConfig {
    pub default: String,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ProfileSelection {
    default: Option<Spanned<String>>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub keep_cpus: CpuList,
    pub max_threads: u32,
    pub margin: u64,
    pub new_work: NewWork,
    pub priority: BTreeMap<String, Priority>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ProfileTable {
    keep_cpus: Option<CpuList>,
    max_threads: Option<Auto<u32>>,
    margin: Option<Auto<Size>>,
    new_work: Option<NewWork>,
    priority: Option<BTreeMap<String, Priority>>,
}

impl ProfileTable {
    fn resolve(self, desk: &Profile, builtin: &Profile) -> Profile {
        Profile {
            keep_cpus: self.keep_cpus.unwrap_or_else(|| desk.keep_cpus.clone()),
            max_threads: self.max_threads.map_or(desk.max_threads, |threads| {
                auto(Some(threads), builtin.max_threads)
            }),
            margin: self
                .margin
                .map_or(desk.margin, |margin| auto(Some(margin), builtin.margin)),
            new_work: self.new_work.unwrap_or(desk.new_work),
            priority: self.priority.unwrap_or_else(|| desk.priority.clone()),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NewWork {
    Start,
    HoldHeavy,
    HoldAll,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Priority {
    Low,
    Normal,
    High,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ActiveProfile {
    pub name: String,
    pub source: ProfileSource,
    pub until: Option<Timestamp>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProfileSource {
    Default,
    Set,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Holds {
    pub starts: Option<StartsHold>,
    pub threads: BTreeMap<String, ThreadsHold>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct StartsHold {
    pub until: Option<Timestamp>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ThreadsHold {
    pub threads: u32,
    pub until: Timestamp,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Auto<T> {
    Explicit(T),
    Keyword(AutoKeyword),
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum AutoKeyword {
    Auto,
}

fn value<T: Into<U>, U>(input: Option<T>, default: U) -> U {
    input.map_or(default, Into::into)
}

fn auto<T: Into<U>, U>(input: Option<Auto<T>>, default: U) -> U {
    match input {
        Some(Auto::Explicit(value)) => value.into(),
        Some(Auto::Keyword(AutoKeyword::Auto)) | None => default,
    }
}

fn percent_bytes(total: u64, percent: u64) -> u64 {
    total / 100 * percent + total % 100 * percent / 100
}

macro_rules! config_value {
    ($name:ident($ty:ty), $input:ty, $parse:expr) => {
        struct $name($ty);

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let input = <$input>::deserialize(deserializer)?;
                ($parse)(input).map(Self).map_err(de::Error::custom)
            }
        }

        impl From<$name> for $ty {
            fn from(value: $name) -> Self {
                value.0
            }
        }
    };
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SizeInput {
    Bytes(u64),
    Text(String),
}

config_value!(Size(u64), SizeInput, |input| match input {
    SizeInput::Bytes(bytes) => Ok(bytes),
    SizeInput::Text(text) => parse_size(&text),
});
config_value!(Time(Duration), String, |text: String| parse_duration(&text));
config_value!(Percent(f64), String, |text: String| parse_percent(&text));
config_value!(Percentile(u32), u32, |value| {
    if (1..=100).contains(&value) {
        Ok(value)
    } else {
        Err("estimate_percentile must be between 1 and 100")
    }
});
config_value!(RetryFactor(f64), f64, |value: f64| {
    if value.is_finite() && value > 0.0 {
        Ok(value)
    } else {
        Err("retry_factor must be finite and positive")
    }
});
config_value!(Lan(Option<SocketAddr>), String, |value: String| {
    if value.is_empty() {
        Ok(None)
    } else {
        value.parse::<SocketAddr>().map(Some)
    }
});
config_value!(Ports(RangeInclusive<u16>), String, |text: String| {
    parse_ports(&text)
});
config_value!(TokenFile(PathBuf), String, |value: String| {
    if value.is_empty() {
        Err("token_file must be a path or auto")
    } else {
        Ok(PathBuf::from(value))
    }
});

fn parse_ports(text: &str) -> Result<RangeInclusive<u16>, &'static str> {
    let invalid = "expected a port range between 1 and 65535";
    let (start, end) = text.split_once('-').ok_or(invalid)?;
    let start = start.parse::<u16>().map_err(|_| invalid)?;
    let end = end.parse::<u16>().map_err(|_| invalid)?;
    if start == 0 || start > end {
        return Err(invalid);
    }
    Ok(start..=end)
}
