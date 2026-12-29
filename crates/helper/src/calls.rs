// SPDX-License-Identifier: GPL-3.0-or-later

//! The calls under way, and the decision to end (docs/PROJEKT.md §3.5.5).
//! Both are behind one lock: once the helper has decided to end, no call
//! begins any more, and while a call is under way or the supervision has
//! work it does not decide so on its own.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use zruntime::sync::mpmc;

#[derive(Clone, Default)]
pub struct Calls(Arc<Mutex<Count>>);

#[derive(Default)]
struct Count {
    under_way: usize,
    /// The supervision has something to do.
    work: bool,
    /// Who wants to know that.
    told: Vec<mpmc::Sender<bool>>,
    /// When the last call or the work ended.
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

    /// Whether the supervision has work: the helper does not end for want
    /// of calls then (D91).
    pub fn work(&self, work: bool) {
        let mut count = self.lock();
        if count.work == work {
            return;
        }
        if !work {
            count.last = Some(Instant::now());
        }
        count.work = work;
        for told in &count.told {
            // Somebody who does not want to know any more.
            let _ = told.try_send(work);
        }
    }

    /// Whether the supervision has work, now and at each change.
    pub fn watch_work(&self) -> mpmc::Receiver<bool> {
        let (told, changes) = mpmc::unbounded();
        let mut count = self.lock();
        let _ = told.try_send(count.work);
        count.told.push(told);
        changes
    }

    /// Decides to end, whatever is under way.
    pub fn end(&self) {
        self.lock().ending = true;
    }

    /// Decides to end and says true, unless there is work, or a call is
    /// under way, or one of them was less than `idle` ago.
    pub fn end_if_idle(&self, idle: Duration) -> bool {
        let mut count = self.lock();
        let quiet = count.under_way == 0 && !count.work;
        if quiet && count.last.is_none_or(|last| last.elapsed() >= idle) {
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
