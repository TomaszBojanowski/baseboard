// SPDX-License-Identifier: GPL-3.0-or-later

//! The one owner of the hardware (docs/PROJEKT.md §3.5.5): a thread that has
//! the board to itself and does one job after another, in the order they
//! came. Everything that touches sysfs is a job of it, so two calls never
//! interleave on a channel, and a slow read holds up no other answer.
//!
//! The thread is the supervision loop too: it alone tells systemd that the
//! helper is alive, so a loop that hangs is noticed (B13). The last thing
//! it does is to give the fans back (B3 a).

use std::num::NonZeroUsize;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use zruntime::mpmc;

use crate::board::Board;
use crate::calls::Call;
use crate::watchdog::Watchdog;

type Job = Box<dyn FnOnce(&mut Board) + Send>;

enum Message {
    Job(Job),
    End,
}

/// The way to the owner.
#[derive(Clone)]
pub struct Hardware {
    messages: mpsc::Sender<Message>,
}

/// The owner is gone and the job was not done.
#[derive(Debug)]
pub struct Gone;

impl Hardware {
    /// Starts the owner of `board`, whose loop has a step every `tick`.
    pub fn start(
        mut board: Board,
        tick: Duration,
        watchdog: Watchdog,
    ) -> std::io::Result<(Self, JoinHandle<()>)> {
        let (messages, received) = mpsc::channel();
        let owner = std::thread::Builder::new()
            .name("hardware".into())
            .spawn(move || {
                run(&mut board, &received, tick, &watchdog);
                // No job comes any more.
                drop(received);
                board.give_back();
            })?;
        Ok((Self { messages }, owner))
    }

    /// Has the owner do `job` for `call` and waits for what it gives.
    pub async fn ask<T: Send + 'static>(
        &self,
        _call: &Call,
        job: impl FnOnce(&mut Board) -> T + Send + 'static,
    ) -> Result<T, Gone> {
        let (answer, answered) = mpmc::bounded(NonZeroUsize::MIN);
        let job = move |board: &mut Board| {
            // A caller that does not wait any more needs no answer.
            let _ = answer.try_send(job(board));
        };
        let message = Message::Job(Box::new(job));
        self.messages.send(message).map_err(|_| Gone)?;
        // A job that is dropped undone closes the channel.
        answered.recv().await.map_err(|_| Gone)
    }

    /// Has the owner end after the jobs it has got so far.
    pub fn end(&self) {
        // An owner that is gone has ended.
        let _ = self.messages.send(Message::End);
    }
}

/// The loop: jobs as they come, and a step every `tick`, however many jobs
/// there are.
fn run(board: &mut Board, messages: &mpsc::Receiver<Message>, tick: Duration, watchdog: &Watchdog) {
    let mut step = Instant::now();
    loop {
        let now = Instant::now();
        if now >= step {
            watchdog.ping();
            step = now + tick;
        }
        match messages.recv_timeout(step - now) {
            Ok(Message::Job(job)) => job(board),
            Ok(Message::End) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}
