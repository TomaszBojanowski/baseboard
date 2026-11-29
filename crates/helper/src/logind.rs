// SPDX-License-Identifier: GPL-3.0-or-later

//! What logind says of the computer (docs/PROJEKT.md §3.5.5, B3 d, B12): it
//! is about to sleep or to be off. While the supervision has work, logind
//! waits a moment for the helper before either (D115).

use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use zbus::export::futures_core::Stream;
use zbus::{Connection, Message, MessageStream, OwnedFd};
use zruntime::{Shared, SharedRuntime, Task};

use crate::calls::Calls;
use crate::control::Control;
use crate::hardware::Hardware;

const NAME: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";

/// What follows logind, until it is stopped.
pub struct Following(Vec<Task<(), Shared>>);

impl Following {
    /// Lets go of the connection.
    pub fn stop(self) {
        for task in self.0 {
            zbus::block_on(task.cancel());
        }
    }
}

/// Follows logind from now on. Without logind nothing happens but a line in
/// the journal.
pub async fn follow(
    connection: &Connection,
    hardware: &Hardware,
    calls: &Calls,
) -> zbus::Result<Following> {
    let runtime = SharedRuntime::current()?;
    let inhibitor = Inhibitor {
        connection: connection.clone(),
        held: Arc::default(),
    };
    let mut tasks = Vec::new();
    for member in ["PrepareForSleep", "PrepareForShutdown"] {
        let rule = format!(
            "type='signal',sender='{NAME}',path='{PATH}',interface='{MANAGER}',member='{member}'"
        );
        let signals = MessageStream::for_match_rule(rule.as_str(), connection, None).await?;
        let listen = listen(signals, member, hardware.clone(), inhibitor.clone());
        tasks.push(runtime.spawn(member, listen));
    }
    let work = calls.watch_work();
    let keep = async move {
        while let Ok(work) = work.recv().await {
            inhibitor.update(|held| held.wanted = work).await;
        }
    };
    tasks.push(runtime.spawn("inhibitor", keep));
    Ok(Following(tasks))
}

async fn listen(
    mut signals: MessageStream,
    member: &'static str,
    hardware: Hardware,
    inhibitor: Inhibitor,
) {
    while let Some(Ok(signal)) = next(&mut signals).await {
        let Some(begins) = preparing(&signal, &inhibitor.connection).await else {
            continue;
        };
        let news = move |control: &mut Control| match (member, begins) {
            ("PrepareForSleep", true) => control.sleep(Instant::now()),
            ("PrepareForSleep", false) => control.wake(Instant::now()),
            (_, true) => control.shut_down(),
            (_, false) => {}
        };
        if hardware.tell(news).await.is_err() {
            return;
        }
        inhibitor.update(|held| held.preparing = begins).await;
    }
}

pub async fn next(signals: &mut MessageStream) -> Option<zbus::Result<Message>> {
    std::future::poll_fn(|context| Pin::new(&mut *signals).poll_next(context)).await
}

/// What the signal says; `None` when it is not from logind. The bus lets
/// anybody send a signal to the helper alone, and one that says that the
/// computer is about to sleep stops the supervision.
async fn preparing(signal: &Message, connection: &Connection) -> Option<bool> {
    let bus = "org.freedesktop.DBus";
    let path = "/org/freedesktop/DBus";
    let reply = connection
        .call_method(Some(bus), path, Some(bus), "GetNameOwner", &NAME)
        .await
        .ok()?;
    let owner: String = reply.body().deserialize().ok()?;
    if signal.header().sender()?.as_str() != owner {
        eprintln!("a signal of logind that is not from logind");
        return None;
    }
    signal.body().deserialize().ok()
}

/// The file that makes logind wait as long as it is open.
#[derive(Clone)]
struct Inhibitor {
    connection: Connection,
    held: Arc<Mutex<Held>>,
}

#[derive(Default)]
struct Held {
    /// The supervision has work.
    wanted: bool,
    /// Logind is waiting already, and the helper has done its part.
    preparing: bool,
    file: Option<OwnedFd>,
}

impl Held {
    fn missing(&self) -> bool {
        self.wanted && !self.preparing && self.file.is_none()
    }
}

impl Inhibitor {
    async fn update(&self, change: impl FnOnce(&mut Held)) {
        let missing = {
            let mut held = self.lock();
            change(&mut held);
            if !held.wanted || held.preparing {
                held.file = None;
            }
            held.missing()
        };
        if !missing {
            return;
        }
        match self.take().await {
            Ok(file) => {
                let mut held = self.lock();
                // Meanwhile it may have become another.
                if held.missing() {
                    held.file = Some(file);
                }
            }
            Err(error) => eprintln!("logind does not wait before sleep and shutdown: {error}"),
        }
    }

    async fn take(&self) -> zbus::Result<OwnedFd> {
        let why = "Fans are in manual mode";
        let reply = self
            .connection
            .call_method(
                Some(NAME),
                PATH,
                Some(MANAGER),
                "Inhibit",
                &("shutdown:sleep", "Baseboard", why, "delay"),
            )
            .await?;
        reply.body().deserialize()
    }

    fn lock(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
