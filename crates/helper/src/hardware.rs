// SPDX-License-Identifier: GPL-3.0-or-later

//! The one owner of the hardware (docs/PROJEKT.md §3.5.5): a thread that has
//! the board to itself and does one job after another, in the order they
//! came. Everything that touches sysfs is a job of it, so two calls never
//! interleave on a channel, and a slow read holds up no other answer.
//!
//! The thread is the supervision loop too: it alone tells systemd that the
//! helper is alive, so a loop that hangs is noticed (B13).

use std::num::NonZeroUsize;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use zruntime::mpmc;

use crate::board::Board;
use crate::calls::Call;
use crate::watchdog::Watchdog;

type Job = Box<dyn FnOnce(&Board) + Send>;

/// The way to the owner.
pub struct Hardware {
    jobs: mpsc::Sender<Job>,
}

/// The owner is gone and the job was not done.
#[derive(Debug)]
pub struct Gone;

impl Hardware {
    /// Starts the owner of `board`, whose loop has a step every `tick`. It
    /// ends when the way to it does.
    pub fn start(board: Board, tick: Duration, watchdog: Watchdog) -> std::io::Result<Self> {
        let (jobs, received) = mpsc::channel();
        std::thread::Builder::new()
            .name("hardware".into())
            .spawn(move || run(&board, &received, tick, &watchdog))?;
        Ok(Self { jobs })
    }

    /// Has the owner do `job` for `call` and waits for what it gives.
    pub async fn ask<T: Send + 'static>(
        &self,
        _call: &Call,
        job: impl FnOnce(&Board) -> T + Send + 'static,
    ) -> Result<T, Gone> {
        let (answer, answered) = mpmc::bounded(NonZeroUsize::MIN);
        let job = move |board: &Board| {
            // A caller that does not wait any more needs no answer.
            let _ = answer.try_send(job(board));
        };
        self.jobs.send(Box::new(job)).map_err(|_| Gone)?;
        // A job that is dropped undone closes the channel.
        answered.recv().await.map_err(|_| Gone)
    }
}

/// The loop: jobs as they come, and a step every `tick`, however many jobs
/// there are.
fn run(board: &Board, jobs: &mpsc::Receiver<Job>, tick: Duration, watchdog: &Watchdog) {
    let mut step = Instant::now();
    loop {
        let now = Instant::now();
        if now >= step {
            watchdog.ping();
            step = now + tick;
        }
        match jobs.recv_timeout(step - now) {
            Ok(job) => job(board),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}
