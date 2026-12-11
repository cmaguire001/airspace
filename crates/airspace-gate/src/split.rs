use std::time::Duration;

/// Packs `units` into shards of about `shard_target` by longest-processing-time-first: the
/// longest unit goes to the least-loaded shard, ties to the shard with fewer units, then the
/// lower index. The count is `ceil(total / shard_target)` clamped to `1..=min(units, max_shards)`;
/// each shard keeps its units in input order.
pub fn split_units(
    units: &[String],
    duration: &dyn Fn(&str) -> Duration,
    shard_target: Duration,
    max_shards: u32,
) -> Vec<Vec<String>> {
    split_within(units, duration, shard_target, 1, max_shards, true)
}

pub(crate) fn split_within(
    units: &[String],
    duration: &dyn Fn(&str) -> Duration,
    shard_target: Duration,
    min_shards: u32,
    max_shards: u32,
    longest_first: bool,
) -> Vec<Vec<String>> {
    if units.is_empty() {
        return Vec::new();
    }
    let durations: Vec<u128> = units.iter().map(|unit| duration(unit).as_nanos()).collect();
    let total: u128 = durations.iter().sum();
    let target = shard_target.as_nanos();
    let wanted = if target == 0 {
        u32::MAX
    } else {
        u32::try_from(total.div_ceil(target)).unwrap_or(u32::MAX)
    };
    let unit_count = u32::try_from(units.len()).unwrap_or(u32::MAX);
    let upper = unit_count.min(max_shards.max(1));
    let count = wanted.clamp(min_shards.clamp(1, upper), upper);

    let mut order: Vec<usize> = (0..units.len()).collect();
    if longest_first {
        order.sort_by(|&a, &b| durations[b].cmp(&durations[a]));
    }

    let bins = usize::try_from(count).unwrap_or(usize::MAX);
    let mut loads = vec![0u128; bins];
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); bins];
    for index in order {
        let bin = (0..bins)
            .min_by_key(|&bin| (loads[bin], members[bin].len(), bin))
            .unwrap_or(0);
        loads[bin] += durations[index];
        members[bin].push(index);
    }
    members
        .into_iter()
        .map(|mut indices| {
            indices.sort_unstable();
            indices
                .into_iter()
                .map(|index| units[index].clone())
                .collect()
        })
        .collect()
}
