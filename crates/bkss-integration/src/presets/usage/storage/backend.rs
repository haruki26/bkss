use std::io;
use sysinfo::{DiskRefreshKind, Disks};

use super::super::state::Usage;

pub fn sample() -> Result<Usage, io::Error> {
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
