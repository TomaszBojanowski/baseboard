// SPDX-License-Identifier: GPL-3.0-or-later

//! The one owner of the hardware (docs/PROJEKT.md §3.5.5): a thread that has
//! the channels to itself and does one job after another, in the order they
//! came. Everything that touches sysfs is a job of it, so two calls never
//! interleave on a channel, and a slow read holds up no other answer.
//!
//! The thread is the supervision loop too: it alone tells systemd that the
//! helper is alive, so a loop that hangs is noticed (B13). The last thing
//! it does is to give the fans back (B3 a).

use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use baseboard_core::fans::driver::DriverLevel;
use zruntime::sync::mpmc;

use crate::calls::{Call, Calls};
use crate::control::{Control, Event, Lost, Reason, State};
use crate::watchdog::Watchdog;

type Job = Box<dyn FnOnce(&mut Control) + Send>;

enum Message {
    Job(Job),
    /// A job that changes something, which waits while the supervision
    /// rests (D115).
    Change(Job),
    End,
}

/// What has happened to the channels, for the bus.
#[derive(Debug, Clone)]
pub enum News {
    Changed(State),
    Lost(String, Lost),
    EmergencyEntered {
        /// The key of the temperature.
        sensor: String,
        value: f64,
        threshold: f64,
    },
    EmergencyCleared,
    /// What is said of the emergency.
    Emergency(Option<Reason>),
    DriverLevel(DriverLevel),
}

/// The way to the owner.
#[derive(Clone)]
pub struct Hardware {
    messages: mpsc::Sender<Message>,
    calls: Calls,
}

/// The owner is gone and the job was not done.
#[derive(Debug)]
pub struct Gone;

impl Hardware {
    /// Starts the owner of `control`, whose loop has a step every `tick`.
    /// It tells `calls` whether it has something to supervise, which keeps
    /// the process. The news end with it.
    pub fn start(
        mut control: Control,
        calls: Calls,
        tick: Duration,
        watchdog: Watchdog,
    ) -> std::io::Result<(Self, mpmc::Receiver<News>, JoinHandle<()>)> {
        let (messages, received) = mpsc::channel();
        let (tell, news) = mpmc::unbounded();
        calls.work(control.works());
        let its_calls = calls.clone();
        let owner = std::thread::Builder::new()
            .name("hardware".into())
            .spawn(move || {
                run(&mut control, &its_calls, &received, &tell, tick, &watchdog);
                // No job comes any more.
                drop(received);
                // No news of this: the name that goes says it, and the app
                // tells an end from a restart by what was controlled (D105).
                control.give_back();
            })?;
        Ok((Self { messages, calls }, news, owner))
    }

    /// Has the owner do `job` for `call` and waits for what it gives.
    pub async fn ask<T: Send + 'static>(
        &self,
        _call: &Call,
        job: impl FnOnce(&mut Control) -> T + Send + 'static,
    ) -> Result<T, Gone> {
        self.post(Message::Job, job).await
    }

    /// The same for a job that changes something.
    pub async fn change<T: Send + 'static>(
        &self,
        _call: &Call,
        job: impl FnOnce(&mut Control) -> T + Send + 'static,
    ) -> Result<T, Gone> {
        self.post(Message::Change, job).await
    }

    /// Tells the owner what happens to the computer, and waits until it has
    /// done what that needs. No call is behind it.
    pub async fn tell(&self, news: impl FnOnce(&mut Control) + Send + 'static) -> Result<(), Gone> {
        self.post(Message::Job, news).await
    }

    /// Has the owner end after the jobs it has got so far.
    pub fn end(&self) {
        // An owner that is gone has ended.
        let _ = self.messages.send(Message::End);
    }

    async fn post<T: Send + 'static>(
        &self,
        kind: fn(Job) -> Message,
        job: impl FnOnce(&mut Control) -> T + Send + 'static,
    ) -> Result<T, Gone> {
        let (answer, answered) = mpmc::bounded(NonZeroUsize::MIN);
        let calls = self.calls.clone();
        let job = move |control: &mut Control| {
            let result = job(control);
            // Before the answer, which ends the call.
            calls.work(control.works());
            // A caller that does not wait any more needs no answer.
            let _ = answer.try_send(result);
        };
        self.messages.send(kind(Box::new(job))).map_err(|_| Gone)?;
        // A job that is dropped undone closes the channel.
        answered.recv().await.map_err(|_| Gone)
    }
}

/// The loop: jobs as they come, and a step every `tick`, however many jobs
/// there are.
fn run(
    control: &mut Control,
    calls: &Calls,
    messages: &mpsc::Receiver<Message>,
    tell: &mpmc::Sender<News>,
    tick: Duration,
    watchdog: &Watchdog,
) {
    let mut step = Instant::now();
    let mut waiting: VecDeque<Job> = VecDeque::new();
    loop {
        let now = Instant::now();
        if now >= step {
            watchdog.ping();
            control.step(now);
            calls.work(control.works());
            step = now + tick;
        }
        while !control.rests()
            && let Some(job) = waiting.pop_front()
        {
            job(control);
        }
        tell_news(control, tell);
        match messages.recv_timeout(step.saturating_duration_since(Instant::now())) {
            Ok(Message::Job(job)) => job(control),
            Ok(Message::Change(job)) => waiting.push_back(job),
            Ok(Message::End) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Passes on what has happened, with the state as it is now.
fn tell_news(control: &mut Control, tell: &mpmc::Sender<News>) {
    for event in control.take_events() {
        let news = match event {
            Event::Changed(key) => match control.state(&key) {
                Some(state) => News::Changed(state),
                None => continue,
            },
            Event::Lost(key, lost) => News::Lost(key, lost),
            Event::EmergencyEntered {
                sensor,
                value,
                threshold,
            } => News::EmergencyEntered {
                sensor,
                value,
                threshold,
            },
            Event::EmergencyCleared => News::EmergencyCleared,
            Event::Emergency => News::Emergency(control.emergency()),
            Event::DriverLevel => News::DriverLevel(control.board().level()),
        };
        // Nobody may be there to tell it.
        let _ = tell.try_send(news);
    }
}
