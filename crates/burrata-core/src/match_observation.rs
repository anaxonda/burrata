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
