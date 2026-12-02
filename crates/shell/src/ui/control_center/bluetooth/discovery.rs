use std::{
    cell::{Cell, RefCell},
    future::{Future, poll_fn},
    rc::Rc,
    task::{Poll, Waker},
    time::Duration,
};

use bkss_integration::{BluetoothError, BluetoothState, DispatchError, Operation, OperationError};
use gpui::{App, Global};

pub(super) type BluetoothOperation = Operation<(), BluetoothError>;

// BlueZ discovery sessions are shared by this shell's panels on every output.
pub(super) struct ActiveDiscovery(pub(super) Rc<Discovery>);

impl Global for ActiveDiscovery {}

impl ActiveDiscovery {
    pub(super) fn clear(discovery: &Rc<Discovery>, cx: &mut App) {
        if cx
            .try_global::<Self>()
            .is_some_and(|current| Rc::ptr_eq(&current.0, discovery))
        {
            cx.remove_global::<Self>();
            cx.refresh_windows();
        }
    }
}

pub(super) struct DiscoveryOwner(pub(super) Rc<Discovery>);

impl Drop for DiscoveryOwner {
    fn drop(&mut self) {
        self.0.release_owner(None);
    }
}

pub(super) struct Discovery {
    pub(super) adapter: String,
    started: Cell<bool>,
    release: RefCell<DiscoveryRelease>,
}

enum DiscoveryRelease {
    Held(Option<Waker>),
    Requested(Option<BluetoothOperation>),
    Retry(Option<Waker>),
    Ended,
}

impl Discovery {
    pub(super) fn new(adapter: String) -> Self {
        Self {
            adapter,
            started: Cell::new(false),
            release: RefCell::new(DiscoveryRelease::Held(None)),
        }
    }

    pub(super) fn is_stopping(&self) -> bool {
        matches!(*self.release.borrow(), DiscoveryRelease::Requested(_))
    }

    pub(super) fn needs_retry(&self) -> bool {
        matches!(*self.release.borrow(), DiscoveryRelease::Retry(_))
    }

    pub(super) fn is_ended(&self) -> bool {
        matches!(*self.release.borrow(), DiscoveryRelease::Ended)
    }

    pub(super) fn release_owner(&self, after: Option<BluetoothOperation>) {
        if matches!(*self.release.borrow(), DiscoveryRelease::Held(_)) {
            self.request_stop(after);
        }
    }

    pub(super) fn request_stop(&self, after: Option<BluetoothOperation>) {
        let mut release = self.release.borrow_mut();
        if let DiscoveryRelease::Held(waiter) | DiscoveryRelease::Retry(waiter) = &mut *release {
            let waiter = waiter.take();
            *release = DiscoveryRelease::Requested(after);
            drop(release);
            if let Some(waiter) = waiter {
                waiter.wake();
            }
        }
    }

    pub(super) fn adapter_unavailable(&self, state: &BluetoothState) -> bool {
        // Discovering is shared by all clients; a snapshot does not identify our session.
        self.started.get()
            && !self.is_ended()
            && !state
                .adapters
                .iter()
                .any(|adapter| adapter.path == self.adapter && adapter.powered)
    }

    pub(super) fn end(&self) {
        match self.release.replace(DiscoveryRelease::Ended) {
            DiscoveryRelease::Held(Some(waiter)) | DiscoveryRelease::Retry(Some(waiter)) => {
                waiter.wake()
            }
            _ => {}
        }
    }

    pub(super) async fn run<T: Future<Output = ()>>(
        &self,
        start: BluetoothOperation,
        mut stop: impl FnMut() -> Result<BluetoothOperation, DispatchError>,
        mut delay: impl FnMut(Duration) -> T,
        mut retry_needed: impl FnMut(),
    ) -> Option<&'static str> {
        if start.await.is_err() {
            return Some("機器を検索できません");
        }
        self.started.set(true);
        // Do not attempt a Stop until Start has actually completed, even if the panel is gone.
        loop {
            let after = poll_fn(|cx| match &mut *self.release.borrow_mut() {
                DiscoveryRelease::Held(waiter) | DiscoveryRelease::Retry(waiter) => {
                    *waiter = Some(cx.waker().clone());
                    Poll::Pending
                }
                DiscoveryRelease::Requested(after) => Poll::Ready(Some(after.take())),
                DiscoveryRelease::Ended => Poll::Ready(None),
            })
            .await?;
            if let Some(after) = after {
                let _ = after.await;
            }
            let mut backoff = [20, 50, 100, 200, 400].into_iter();
            while !self.is_ended() {
                match stop() {
                    Ok(operation) => match operation.await {
                        Ok(())
                        | Err(
                            OperationError::Inactive
                            | OperationError::Backend(BluetoothError::Inactive),
                        ) => return None,
                        Err(OperationError::Backend(_)) => break,
                    },
                    Err(DispatchError::Busy) => {
                        let Some(wait) = backoff.next() else { break };
                        delay(Duration::from_millis(wait)).await;
                    }
                    Err(DispatchError::Inactive) => return None,
                }
            }
            if self.is_ended() {
                return None;
            }
            *self.release.borrow_mut() = DiscoveryRelease::Retry(None);
            retry_needed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc, sync::Arc};
    #[gpui::test]
    fn closing_during_queued_discovery_waits_for_start_and_reserves_until_cleanup(
        cx: &mut gpui::TestAppContext,
    ) {
        use futures_lite::future::{block_on, poll_once};
        use std::{
            cell::Cell,
            pin::pin,
            sync::atomic::{AtomicBool, Ordering},
        };

        let scan = Rc::new(Discovery::new("/adapter".into()));
        let owner = DiscoveryOwner(scan.clone());
        cx.update(|cx| cx.set_global(ActiveDiscovery(scan.clone())));
        let started = Arc::new(AtomicBool::new(false));
        let start_gate = started.clone();
        let admitted = Arc::new(AtomicBool::new(false));
        let stop_calls = Cell::new(0);
        let mut task = pin!(scan.run(
            Box::pin(poll_fn(move |_| {
                if start_gate.load(Ordering::Relaxed) {
                    Poll::Ready(Ok(()))
                } else {
                    Poll::Pending
                }
            })),
            || {
                let calls = stop_calls.get();
                stop_calls.set(calls + 1);
                if calls == 0 {
                    return Err(DispatchError::Busy);
                }
                let stop_gate = admitted.clone();
                Ok(Box::pin(poll_fn(move |_| {
                    if stop_gate.load(Ordering::Relaxed) {
                        Poll::Ready(Ok(()))
                    } else {
                        Poll::Pending
                    }
                })))
            },
            |_| std::future::ready(()),
            || panic!("a transient Busy should not need a manual retry"),
        ));

        drop(owner);
        block_on(async {
            assert!(poll_once(task.as_mut()).await.is_none());
            assert_eq!(
                stop_calls.get(),
                0,
                "Stop must not queue before Start replies"
            );
            assert!(cx.update(|cx| cx.has_global::<ActiveDiscovery>()));

            started.store(true, Ordering::Relaxed);
            assert!(poll_once(task.as_mut()).await.is_none());
            assert_eq!(stop_calls.get(), 2, "Stop retries admission after Busy");
            assert!(cx.update(|cx| cx.has_global::<ActiveDiscovery>()));

            admitted.store(true, Ordering::Relaxed);
            assert_eq!(poll_once(task.as_mut()).await, Some(None));
        });
        cx.update(|cx| {
            ActiveDiscovery::clear(&scan, cx);
            assert!(!cx.has_global::<ActiveDiscovery>());
            let replacement = Rc::new(Discovery::new("/adapter".into()));
            cx.set_global(ActiveDiscovery(replacement.clone()));
            ActiveDiscovery::clear(&scan, cx);
            assert!(Rc::ptr_eq(&cx.global::<ActiveDiscovery>().0, &replacement));
        });
    }

    #[gpui::test]
    fn failed_discovery_cleanup_keeps_ownership_until_an_explicit_retry(
        cx: &mut gpui::TestAppContext,
    ) {
        use futures_lite::future::{block_on, poll_once};
        use std::{future::ready, pin::pin};

        for busy in [false, true] {
            let discovery = Rc::new(Discovery::new("/adapter".into()));
            let owner = DiscoveryOwner(discovery.clone());
            cx.update(|cx| cx.set_global(ActiveDiscovery(discovery.clone())));
            let stop_calls = Cell::new(0);
            let retry_needed = Cell::new(0);
            let can_stop = Cell::new(false);
            let mut task = pin!(discovery.run(
                Box::pin(ready(Ok(()))),
                || {
                    stop_calls.set(stop_calls.get() + 1);
                    if can_stop.get() {
                        Ok(Box::pin(ready(Ok(()))))
                    } else if busy {
                        Err(DispatchError::Busy)
                    } else {
                        Ok(Box::pin(ready(Err(OperationError::Backend(
                            BluetoothError::Bus {
                                operation: "test stop",
                                source: Box::new(zbus::Error::Failure("test stop failed".into())),
                            },
                        )))))
                    }
                },
                |_| ready(()),
                || retry_needed.set(retry_needed.get() + 1),
            ));
            discovery.request_stop(None);
            block_on(async {
                assert!(poll_once(task.as_mut()).await.is_none());
                assert_eq!(retry_needed.get(), 1);
                let failed_calls = if busy { 6 } else { 1 };
                assert_eq!(stop_calls.get(), failed_calls);

                drop(owner);
                assert!(poll_once(task.as_mut()).await.is_none());
                assert_eq!(
                    stop_calls.get(),
                    failed_calls,
                    "closing does not spin on failure"
                );
                let reopened = cx.update(|cx| cx.global::<ActiveDiscovery>().0.clone());
                assert!(Rc::ptr_eq(&reopened, &discovery));
                assert!(reopened.needs_retry());

                can_stop.set(true);
                reopened.request_stop(None);
                assert_eq!(poll_once(task.as_mut()).await, Some(None));
                assert_eq!(stop_calls.get(), failed_calls + 1);
            });
            cx.update(|cx| {
                ActiveDiscovery::clear(&discovery, cx);
                assert!(!cx.has_global::<ActiveDiscovery>());
            });
        }
    }
}
