//! Typed errors, one per service.

use std::sync::Arc;

pub type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;

#[derive(Debug, Clone, thiserror::Error)]
pub enum StateError {
    #[error("unknown run {0:?}")]
    UnknownRun(String),
    #[error("invalid run name {0:?} (segments of [A-Za-z0-9_.-], at most 3, no '..')")]
    InvalidRunName(String),
    #[error("invalid record: {0}")]
    Obs(String),
    #[error("io: {0}")]
    Io(Arc<std::io::Error>),
}

impl From<std::io::Error> for StateError {
    fn from(e: std::io::Error) -> Self {
        StateError::Io(Arc::new(e))
    }
}
impl From<modgrad_obs::ObsError> for StateError {
    fn from(e: modgrad_obs::ObsError) -> Self {
        match e {
            modgrad_obs::ObsError::Io(io) => StateError::Io(Arc::new(io)),
            other => StateError::Obs(other.to_string()),
        }
    }
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum ReadError {
    #[error("unknown run {0:?}")]
    UnknownRun(String),
    #[error("run {run:?} has no key {key:?}")]
    UnknownKey { run: String, key: String },
    #[error("io: {0}")]
    Io(Arc<std::io::Error>),
    #[error("read task failed: {0}")]
    Join(String),
    #[error("this read is {cells} values (keys x rows), over {cap}; ask for fewer keys (?keys=a,b), a step range (?from=&to=) or a stride (?stride=)")]
    TooLarge { cells: usize, cap: usize },
    /// A whole-history read of a run bigger than the per-read cap (review r12).
    #[error("this run's history is {} MB on disk and no keys were asked for, over the {} MB one read may load; ask for fewer keys (?keys=a,b), a step range (?from=&to=) or a stride (?stride=)", bytes >> 20, cap >> 20)]
    LoadTooLarge { bytes: u64, cap: u64 },
    /// A read whose estimated memory is over the whole budget (review r13).
    #[error("this read would hold about {} MB in memory, over the {} MB the server spends on one; ask for fewer keys (?keys=a,b), a step range (?from=&to=) or a stride (?stride=)", bytes >> 20, cap >> 20)]
    Estimate { bytes: u64, cap: u64 },
    /// More distinct steps in range than one read holds (review r13).
    #[error("this run has {steps} distinct steps in the asked range, over the {cap} one read holds; ask for a step range (?from=&to=) or a stride (?stride=), and fewer keys (?keys=a,b)")]
    TooManySteps { steps: usize, cap: usize },
    /// The process-wide read budget stayed full for the whole wait (review r12).
    #[error("the server is busy reading other runs; retry in a few seconds")]
    Busy,
}

impl From<std::io::Error> for ReadError {
    fn from(e: std::io::Error) -> Self {
        ReadError::Io(Arc::new(e))
    }
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum IngestError {
    #[error(transparent)]
    State(#[from] StateError),
    #[error("overloaded: request shed")]
    Overloaded,
    #[error("timed out")]
    Timeout,
    #[error("ingest pipeline closed: {0}")]
    Closed(String),
}

impl IngestError {
    /// Recover a typed error from whatever the layer stack returned.
    pub fn classify(e: BoxError) -> IngestError {
        if e.is::<tower::load_shed::error::Overloaded>() {
            return IngestError::Overloaded;
        }
        if e.is::<tower::timeout::error::Elapsed>() {
            return IngestError::Timeout;
        }
        let e = match e.downcast::<IngestError>() {
            Ok(i) => return *i,
            Err(e) => e,
        };
        match e.downcast::<StateError>() {
            Ok(s) => IngestError::State(*s),
            Err(e) => IngestError::Closed(e.to_string()),
        }
    }
}
