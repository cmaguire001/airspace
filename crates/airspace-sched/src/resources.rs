use std::ops::RangeInclusive;
use std::path::PathBuf;

use airspace_model::{JobId, RequestId};

use crate::{Need, NeedKind};

/// Answers whether a TCP port is free on the host right now.
pub trait PortProbe {
    fn is_free(&self, port: u16) -> bool;
}

impl<F: Fn(u16) -> bool> PortProbe for F {
    fn is_free(&self, port: u16) -> bool {
        self(port)
    }
}

/// Resources are declared per repository, so two repos' `mysql` are different resources.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ResourceKey {
    pub repo: Option<PathBuf>,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceKind {
    Capacity(u32),
    Pool(u32),
    Ports(u16),
}

/// One resource a job uses; `exact_base` asks for the same port block an earlier run had.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResourceUse {
    pub name: String,
    pub kind: ResourceKind,
    pub exact_base: Option<u16>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Holder {
    pub job: JobId,
    pub request: RequestId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Grant {
    Capacity,
    Pool,
    Ports { base: u16, count: u16 },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Lease {
    pub resource: String,
    pub grant: Grant,
}

/// A refused lease: what the waiting job needs, and whether the resource as declared can ever
/// satisfy it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Refusal {
    pub need: Need,
    pub never_fits: bool,
}

#[derive(Clone, Debug)]
struct Held {
    key: ResourceKey,
    holder: Holder,
    grant: Grant,
}

#[derive(Clone, Debug)]
pub struct ResourceBook {
    ports: RangeInclusive<u16>,
    held: Vec<Held>,
}

impl ResourceBook {
    pub fn new(ports: RangeInclusive<u16>) -> Self {
        Self {
            ports,
            held: Vec::new(),
        }
    }

    pub fn set_port_range(&mut self, ports: RangeInclusive<u16>) {
        self.ports = ports;
    }

    pub fn lease(
        &mut self,
        holder: &Holder,
        key: &ResourceKey,
        kind: ResourceKind,
        probe: &dyn PortProbe,
    ) -> Result<Lease, Refusal> {
        match kind {
            ResourceKind::Capacity(total) => self.lease_slot(holder, key, total, Grant::Capacity),
            ResourceKind::Pool(total) => self.lease_slot(holder, key, total, Grant::Pool),
            ResourceKind::Ports(count) => {
                let base = self.find_block(count, probe).ok_or_else(|| Refusal {
                    need: self.ports_need(key, count),
                    never_fits: count == 0 || u32::from(count) > self.port_count(),
                })?;
                Ok(self.insert(holder, key, Grant::Ports { base, count }))
            }
        }
    }

    /// Leases the block of `count` ports starting at `base`, as a repro of an earlier shard needs.
    pub fn lease_exact(
        &mut self,
        holder: &Holder,
        key: &ResourceKey,
        count: u16,
        base: u16,
        probe: &dyn PortProbe,
    ) -> Result<Lease, Refusal> {
        let in_range = count > 0
            && self.ports.contains(&base)
            && base
                .checked_add(count - 1)
                .is_some_and(|end| self.ports.contains(&end));
        if !in_range {
            return Err(Refusal {
                need: self.ports_need(key, count),
                never_fits: true,
            });
        }
        if self.block_conflict(base, count, probe).is_some() {
            return Err(Refusal {
                need: self.ports_need(key, count),
                never_fits: false,
            });
        }
        Ok(self.insert(holder, key, Grant::Ports { base, count }))
    }

    /// Records a lease a plan already granted, without consulting the probe again.
    pub(crate) fn commit(&mut self, holder: &Holder, key: &ResourceKey, grant: Grant) {
        self.insert(holder, key, grant);
    }

    pub fn release(&mut self, job: &JobId) -> Vec<Lease> {
        let (released, kept) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(|held| &held.holder.job == job);
        self.held = kept;
        released
            .into_iter()
            .map(|held: Held| Lease {
                resource: held.key.name,
                grant: held.grant,
            })
            .collect()
    }

    pub fn holders(&self, key: &ResourceKey) -> Vec<&Holder> {
        self.held
            .iter()
            .filter(|held| &held.key == key)
            .map(|held| &held.holder)
            .collect()
    }

    pub fn leases_of(&self, job: &JobId) -> Vec<Lease> {
        self.held
            .iter()
            .filter(|held| &held.holder.job == job)
            .map(|held| Lease {
                resource: held.key.name.clone(),
                grant: held.grant,
            })
            .collect()
    }

    fn lease_slot(
        &mut self,
        holder: &Holder,
        key: &ResourceKey,
        total: u32,
        grant: Grant,
    ) -> Result<Lease, Refusal> {
        let holders = self.holders(key);
        let used = u32::try_from(holders.len()).unwrap_or(u32::MAX);
        if used < total {
            return Ok(self.insert(holder, key, grant));
        }
        Err(Refusal {
            need: Need {
                kind: NeedKind::Resource,
                name: Some(key.name.clone()),
                need: 1,
                free: u64::from(total.saturating_sub(used)),
                total: u64::from(total),
                holder: holders.first().map(|holder| holder.request.clone()),
            },
            never_fits: total == 0,
        })
    }

    fn insert(&mut self, holder: &Holder, key: &ResourceKey, grant: Grant) -> Lease {
        self.held.push(Held {
            key: key.clone(),
            holder: holder.clone(),
            grant,
        });
        Lease {
            resource: key.name.clone(),
            grant,
        }
    }

    fn port_count(&self) -> u32 {
        u32::from(*self.ports.end()).saturating_sub(u32::from(*self.ports.start())) + 1
    }

    fn leased_ports(&self) -> impl Iterator<Item = RangeInclusive<u32>> + '_ {
        self.held.iter().filter_map(|held| match held.grant {
            Grant::Ports { base, count } if count > 0 => {
                Some(u32::from(base)..=u32::from(base) + u32::from(count) - 1)
            }
            _ => None,
        })
    }

    fn find_block(&self, count: u16, probe: &dyn PortProbe) -> Option<u16> {
        if count == 0 {
            return None;
        }
        let end = u32::from(*self.ports.end());
        let mut base = u32::from(*self.ports.start());
        while base + u32::from(count) - 1 <= end {
            let candidate = u16::try_from(base).ok()?;
            match self.block_conflict(candidate, count, probe) {
                None => return Some(candidate),
                Some(taken) => base = taken + 1,
            }
        }
        None
    }

    /// The highest port in `base..base + count` that is leased or probed busy.
    fn block_conflict(&self, base: u16, count: u16, probe: &dyn PortProbe) -> Option<u32> {
        let block = u32::from(base)..=u32::from(base) + u32::from(count) - 1;
        let leased = self
            .leased_ports()
            .filter(|range| range.start() <= block.end() && block.start() <= range.end())
            .map(|range| *range.end().min(block.end()))
            .max();
        if leased.is_some() {
            return leased;
        }
        block
            .rev()
            .find(|&port| u16::try_from(port).is_ok_and(|port| !probe.is_free(port)))
    }

    fn ports_need(&self, key: &ResourceKey, count: u16) -> Need {
        let leased: u32 = self
            .leased_ports()
            .map(|range| range.end() - range.start() + 1)
            .sum();
        let total = self.port_count();
        Need {
            kind: NeedKind::Resource,
            name: Some(key.name.clone()),
            need: u64::from(count),
            free: u64::from(total.saturating_sub(leased)),
            total: u64::from(total),
            holder: None,
        }
    }
}
