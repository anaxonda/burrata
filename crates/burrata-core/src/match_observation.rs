//! Observation boundary for recording-match work.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MatchPhase {
    Prepare,
    Assess,
}

pub trait MatchObserver {
    fn observe<T>(&self, phase: MatchPhase, operation: impl FnOnce() -> T) -> T;
}

pub struct NoopMatchObserver;

impl MatchObserver for NoopMatchObserver {
    fn observe<T>(&self, _phase: MatchPhase, operation: impl FnOnce() -> T) -> T {
        operation()
    }
}

type ScopedObserver = fn(MatchPhase, &mut dyn FnMut());

std::thread_local! {
    static OBSERVER: std::cell::Cell<Option<ScopedObserver>> = const { std::cell::Cell::new(None) };
}

/// Observes synchronous matcher phases within this call on the current thread.
/// The observer must invoke each supplied phase operation exactly once.
pub fn with_match_observer<T>(observer: ScopedObserver, operation: impl FnOnce() -> T) -> T {
    struct Restore(Option<ScopedObserver>);

    impl Drop for Restore {
        fn drop(&mut self) {
            OBSERVER.with(|slot| slot.set(self.0));
        }
    }

    let _restore = Restore(OBSERVER.with(|slot| slot.replace(Some(observer))));
    operation()
}

pub(crate) fn observe_match<T>(phase: MatchPhase, operation: impl FnOnce() -> T) -> T {
    let Some(observer) = OBSERVER.with(std::cell::Cell::get) else {
        return operation();
    };
    let mut operation = Some(operation);
    let mut result = None;
    observer(phase, &mut || {
        result = Some(operation.take().expect("observer invoked phase twice")());
    });
    result.expect("observer skipped phase")
}

#[cfg(test)]
mod tests {
    use super::*;

    std::thread_local! {
        static PHASES: std::cell::RefCell<Vec<MatchPhase>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    fn record(phase: MatchPhase, operation: &mut dyn FnMut()) {
        PHASES.with(|phases| phases.borrow_mut().push(phase));
        operation();
    }

    fn silent(_: MatchPhase, operation: &mut dyn FnMut()) {
        operation();
    }

    #[test]
    fn nested_scope_and_panic_restore_the_previous_observer() {
        let result = with_match_observer(record, || {
            let _ = std::panic::catch_unwind(|| {
                with_match_observer(silent, || {
                    observe_match(MatchPhase::Assess, || panic!("test unwind"));
                });
            });
            observe_match(MatchPhase::Prepare, || 7)
        });

        assert_eq!(result, 7);
        observe_match(MatchPhase::Assess, || ());
        PHASES.with(|phases| assert_eq!(*phases.borrow(), [MatchPhase::Prepare]));
    }
}
