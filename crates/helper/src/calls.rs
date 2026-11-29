// SPDX-License-Identifier: GPL-3.0-or-later

//! The calls under way, and the decision to end (docs/PROJEKT.md §3.5.5).
//! Both are behind one lock: once the helper has decided to end, no call
//! begins any more, and while a call is under way it does not decide so on
//! its own.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
pub struct Calls(Arc<Mutex<Count>>);

#[derive(Default)]
struct Count {
    under_way: usize,
    /// When the last one ended.
    last: Option<Instant>,
    ending: bool,
}

/// A call under way, from its beginning until its answer, with everything
/// it waits for in between, e.g. a password. Only with it does the hardware
/// take a job.
pub struct Call(Calls);

/// The helper has decided to end.
#[derive(Debug)]
pub struct Ending;

impl Calls {
    /// Begins a call, unless the helper has decided to end.
    pub fn begin(&self) -> Result<Call, Ending> {
        let mut count = self.lock();
        if count.ending {
            return Err(Ending);
        }
        count.under_way += 1;
        drop(count);
        Ok(Call(self.clone()))
    }

    /// Decides to end, whatever is under way.
    pub fn end(&self) {
        self.lock().ending = true;
    }

    /// Decides to end and says true, unless a call is under way or was less
    /// than `idle` ago.
    pub fn end_if_idle(&self, idle: Duration) -> bool {
        let mut count = self.lock();
        if count.under_way == 0 && count.last.is_none_or(|last| last.elapsed() >= idle) {
            count.ending = true;
        }
        count.ending
    }

    fn lock(&self) -> MutexGuard<'_, Count> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let mut count = self.0.lock();
        count.under_way -= 1;
        count.last = Some(Instant::now());
    }
}
