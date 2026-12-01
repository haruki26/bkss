use bkss_core::{MountedBinding, ReactiveSubscription, SourceState};
use gpui::{App, Context};

pub struct Live<T: Clone + 'static> {
    binding: MountedBinding<T>,
    _subscription: ReactiveSubscription,
}

impl<T: Clone + 'static> Live<T> {
    pub fn new<Owner: 'static>(binding: MountedBinding<T>, cx: &mut Context<Owner>) -> Self {
        Self::observe(binding, cx, |_, _, _| {})
    }

    pub fn observe<Owner: 'static>(
        binding: MountedBinding<T>,
        cx: &mut Context<Owner>,
        mut on_change: impl FnMut(&mut Owner, &SourceState<T>, &mut Context<Owner>) + 'static,
    ) -> Self {
        let subscription = binding.reactive().observe(cx, move |owner, state, cx| {
            on_change(owner, state, cx);
            cx.notify();
        });
        Self {
            binding,
            _subscription: subscription,
        }
    }

    pub fn get(&self, cx: &App) -> Option<T> {
        match self.binding.reactive().get(cx) {
            SourceState::Loading => None,
            SourceState::Ready(value) => Some(value),
        }
    }
}
