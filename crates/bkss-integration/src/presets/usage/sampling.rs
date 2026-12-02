use std::io;
use sysinfo::{DiskRefreshKind, Disks, System};

use super::state::Usage;

pub(super) fn sample_cpu(system: &mut System) -> Usage {
    system.refresh_cpu_usage();
    Usage {
        used: 0,
        total: 100,
        percent: system.global_cpu_usage().clamp(0.0, 100.0),
    }
}

pub(super) fn sample_memory(system: &mut System) -> Usage {
    system.refresh_memory();
    Usage::from_parts(system.used_memory(), system.total_memory())
}

pub(super) fn sample_storage() -> Result<Usage, io::Error> {
    // Refreshing an existing list can retain the previous capacity if statvfs fails.
    let disks = Disks::new_with_refreshed_list_specifics(DiskRefreshKind::nothing().with_storage())
        .map_err(io::Error::other)?;
    let (total, available) = disks.iter().fold((0u64, 0u64), |(total, available), disk| {
        (
            total.saturating_add(disk.total_space()),
            available.saturating_add(disk.available_space()),
        )
    });
    Ok(Usage::from_parts(total.saturating_sub(available), total))
}
