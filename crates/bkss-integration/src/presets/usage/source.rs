use crate::base::worker::{self, Cancellation};
use crate::{Source, SourceDescriptor, SourcePublisher};
use gpui::App;
use std::{io, time::Duration};
use sysinfo::System;

use super::{
    sampling::{sample_cpu, sample_memory, sample_storage},
    state::{Usage, UsageKind},
};

const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const CPU_INITIAL_INTERVAL: Duration = Duration::from_millis(200);

pub struct UsageSource {
    kind: UsageKind,
}

impl UsageSource {
    /// Declares a usage source with a one-second internal sampling interval.
    pub fn new(kind: UsageKind) -> SourceDescriptor<Self> {
        SourceDescriptor::new(Self { kind })
    }
}

impl Source for UsageSource {
    type Key = UsageKind;
    type Value = Usage;
    type Error = io::Error;
    type Guard = worker::WorkerGuard;

    fn key(&self) -> Self::Key {
        self.kind
    }

    fn start(
        &self,
        publisher: SourcePublisher<Self>,
        cx: &mut App,
    ) -> Result<Self::Guard, Self::Error> {
        let (sender, bridge) = publisher.thread_bridge(|value| value, |error| error, cx);
        let kind = self.kind;
        worker::spawn_worker(
            "bkss-usage",
            bridge,
            sender,
            move |publisher, cancellation| {
                futures_lite::future::block_on(run(kind, publisher, cancellation))
            },
        )
    }
}

async fn run(
    kind: UsageKind,
    publisher: crate::ThreadPublisher<Usage, io::Error>,
    cancellation: Cancellation,
) -> Result<(), io::Error> {
    if cancellation.is_cancelled() {
        return Ok(());
    }

    match kind {
        UsageKind::Cpu | UsageKind::Memory => {
            let mut system = System::new().map_err(io::Error::other)?;
            if kind == UsageKind::Cpu {
                system.refresh_cpu_usage();
                if !wait_or_cancel(CPU_INITIAL_INTERVAL, &cancellation).await {
                    return Ok(());
                }
            }
            publish_samples(
                || {
                    Ok(if kind == UsageKind::Cpu {
                        sample_cpu(&mut system)
                    } else {
                        sample_memory(&mut system)
                    })
                },
                publisher,
                cancellation,
            )
            .await
        }
        UsageKind::Storage => publish_samples(sample_storage, publisher, cancellation).await,
    }
}

async fn publish_samples(
    mut sample: impl FnMut() -> Result<Usage, io::Error>,
    publisher: crate::ThreadPublisher<Usage, io::Error>,
    cancellation: Cancellation,
) -> Result<(), io::Error> {
    loop {
        let usage = sample()?;
        if publisher.publish(usage).is_err()
            || !wait_or_cancel(SAMPLE_INTERVAL, &cancellation).await
        {
            return Ok(());
        }
    }
}

async fn wait_or_cancel(interval: Duration, cancellation: &Cancellation) -> bool {
    futures_lite::future::race(
        async {
            async_io::Timer::after(interval).await;
        },
        cancellation.cancelled(),
    )
    .await;
    !cancellation.is_cancelled()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampling_wait_observes_timer_and_cancellation() {
        futures_lite::future::block_on(async {
            let (sender, cancellation) = worker::cancellation_channel();
            assert!(wait_or_cancel(Duration::ZERO, &cancellation).await);
            let (elapsed, ()) = futures_lite::future::zip(
                wait_or_cancel(Duration::from_secs(60), &cancellation),
                async {
                    futures_lite::future::yield_now().await;
                    drop(sender);
                },
            )
            .await;
            assert!(!elapsed);
            assert!(!wait_or_cancel(Duration::ZERO, &cancellation).await);
        });
    }
}
