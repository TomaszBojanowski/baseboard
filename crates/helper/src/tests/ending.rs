// SPDX-License-Identifier: GPL-3.0-or-later

//! The decision to end, and the calls around it (docs/PROJEKT.md §3.5.5).

use std::sync::mpsc;
use std::time::{Duration, Instant};

use baseboard_core::helper::{INTERFACE, NAME, PATH};
use zbus::names::OwnedUniqueName;
use zruntime::sync::mpmc;

use super::{Fields, Helper, Tree, V1, call, control, live, owned, shown};
use crate::calls::Calls;
use crate::life::{self, End};
use crate::service::Error;

const STOPPING: &str = "me.bojanowski.Baseboard.Error.Stopping";

/// The name of the D-Bus error.
fn error(result: &zbus::Result<zbus::Message>) -> String {
    match result {
        Err(zbus::Error::MethodError(name, ..)) => name.to_string(),
        other => panic!("no error of a call: {other:?}"),
    }
}

/// Every call is refused once the helper has decided to end; what needs no
/// hardware still has its answer.
#[test]
fn refused_after_the_decision() {
    let tree = Tree::new(V1, &[]);
    let Some(helper) = Helper::start("refused_after_the_decision", control(&tree)) else {
        return;
    };
    helper.state();
    assert!(helper.calls.end_if_idle(Duration::ZERO));
    for method in ["GetChannels", "GetState"] {
        assert_eq!(error(&helper.call(INTERFACE, method)), STOPPING, "{method}");
    }
    let properties = helper.properties();
    let properties = shown(&properties);
    assert_eq!(properties["ApiVersion"], "u 2");
    assert!(!properties.contains_key("DriverLevel"), "{properties:?}");
}

/// While a call is under way there is no decision, and once there is one, no
/// call begins.
#[test]
fn decision_and_calls() {
    let calls = Calls::default();
    let first = calls.begin().ok().unwrap();
    let second = calls.begin().ok().unwrap();
    assert!(!calls.end_if_idle(Duration::ZERO));
    drop(first);
    assert!(!calls.end_if_idle(Duration::ZERO));
    // Not decided: calls still begin. They end now, so it is not idle yet.
    let third = calls.begin().ok().unwrap();
    drop((second, third));
    assert!(!calls.end_if_idle(Duration::from_secs(60)));
    drop(calls.begin().ok().unwrap());
    assert!(calls.end_if_idle(Duration::ZERO));
    assert!(calls.begin().is_err());
    // Without any call so far.
    let calls = Calls::default();
    assert!(calls.end_if_idle(Duration::from_secs(60)));
    assert!(calls.begin().is_err());
    // The supervision has work (D91); the time begins when it has none.
    let calls = Calls::default();
    calls.work(true);
    assert!(!calls.end_if_idle(Duration::ZERO));
    calls.work(true);
    drop(calls.begin().ok().unwrap());
    assert!(!calls.end_if_idle(Duration::ZERO));
    calls.work(false);
    assert!(!calls.end_if_idle(Duration::from_secs(60)));
    assert!(calls.end_if_idle(Duration::ZERO));
}

/// SIGTERM ends the wait at once, also while a call is under way, and then
/// no call begins.
#[test]
fn terminated_at_once() {
    let tree = Tree::new(V1, &[]);
    let Some(helper) = Helper::start("terminated_at_once", control(&tree)) else {
        return;
    };
    let call = helper.calls.begin().ok().unwrap();
    let (tell, terminated) = mpsc::channel();
    tell.send(()).unwrap();
    let idle = Duration::from_secs(60);
    let end = life::wait(&helper.server, &helper.calls, &terminated, idle, idle);
    assert_eq!(end, End::Terminated);
    assert!(helper.calls.begin().is_err());
    drop(call);
}

/// A call that reaches the process after it has given up its name, e.g. by
/// its unique name, is never done.
#[test]
fn nothing_is_done_after_the_name_is_gone() {
    let tree = Tree::new(V1, &[]);
    let control = control(&tree);
    let Some(helper) = Helper::start("nothing_is_done_after_the_name_is_gone", control) else {
        return;
    };
    let Helper {
        client,
        server,
        calls,
        bus,
    } = helper;
    let process: OwnedUniqueName = server.unique_name().unwrap().to_owned();
    let running = live(server, calls, Duration::from_millis(300));
    let start = Instant::now();
    while owned(&client, NAME) {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(2));
    }
    let late = zbus::block_on(client.call_method(
        Some(process.as_str()),
        PATH,
        Some(INTERFACE),
        "GetState",
        &(),
    ));
    assert_eq!(error(&late), STOPPING);
    running.join().unwrap();
    drop(bus);
}

/// A method that waits for a password, as polkit does, and nothing else.
struct Password {
    calls: Calls,
    typed: mpmc::Receiver<()>,
}

#[zbus::interface(name = "me.bojanowski.Baseboard.Test")]
impl Password {
    async fn ask(&self) -> Result<bool, Error> {
        let _call = self.calls.begin()?;
        Ok(self.typed.recv().await.is_ok())
    }
}

/// A call that waits longer than the helper stays without a call keeps it:
/// there is no traffic, but somebody is typing a password.
#[test]
fn a_password_is_waited_for() {
    let tree = Tree::new(V1, &[]);
    let Some(helper) = Helper::start("a_password_is_waited_for", control(&tree)) else {
        return;
    };
    let Helper {
        client,
        server,
        calls,
        bus,
    } = helper;
    let (password, typed) = mpmc::unbounded();
    let prompt = Password {
        calls: calls.clone(),
        typed,
    };
    let added = zbus::block_on(server.object_server().at("/password", prompt));
    assert!(added.unwrap().is_none());
    let idle = Duration::from_millis(400);
    let running = live(server, calls, idle);
    let waiting = {
        let client = client.clone();
        std::thread::spawn(move || {
            zbus::block_on(client.call_method(
                Some(NAME),
                "/password",
                Some("me.bojanowski.Baseboard.Test"),
                "Ask",
                &(),
            ))
        })
    };
    std::thread::sleep(idle * 4);
    assert!(!waiting.is_finished() && !running.is_finished());
    assert!(owned(&client, NAME), "the helper left while a call waited");
    password.try_send(()).unwrap();
    let answer: bool = waiting
        .join()
        .unwrap()
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert!(answer);
    // The time without a call begins with the answer.
    let states: Vec<Fields> = call(&client, INTERFACE, "GetState")
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert_eq!(states.len(), 7);
    running.join().unwrap();
    assert!(!owned(&client, NAME));
    drop(bus);
}
