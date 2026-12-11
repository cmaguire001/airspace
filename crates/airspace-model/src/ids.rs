use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::JobKind;

macro_rules! string_id {
    ($type:ident) => {
        #[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $type(pub String);

        impl $type {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $type {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

string_id!(JobId);
string_id!(RequestId);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestKind {
    Run,
    Gate,
}

impl RequestKind {
    const fn prefix(self) -> char {
        match self {
            Self::Run => 'r',
            Self::Gate => 'g',
        }
    }
}

pub trait IdSource: Send + Sync {
    fn request_id(&self, kind: RequestKind) -> RequestId;
    fn job_id(&self, kind: JobKind) -> JobId;
}

#[derive(Debug, Default)]
pub struct CounterIds(AtomicU64);

impl CounterIds {
    fn next(&self, prefix: char) -> String {
        let count = self.0.fetch_add(1, Ordering::Relaxed) + 1;
        format!("{prefix}-{count:04}")
    }
}

impl IdSource for CounterIds {
    fn request_id(&self, kind: RequestKind) -> RequestId {
        RequestId(self.next(kind.prefix()))
    }

    fn job_id(&self, _kind: JobKind) -> JobId {
        JobId(self.next('j'))
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct WallIds;

impl WallIds {
    fn next(prefix: char) -> String {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let count = COUNTER.fetch_add(1, Ordering::Relaxed) + 1;
        let now = Timestamp::now();
        format!("{prefix}-{}-{count:04}", now.strftime("%Y%m%dT%H%M%S"))
    }
}

impl IdSource for WallIds {
    fn request_id(&self, kind: RequestKind) -> RequestId {
        RequestId(Self::next(kind.prefix()))
    }

    fn job_id(&self, _kind: JobKind) -> JobId {
        JobId(Self::next('j'))
    }
}
