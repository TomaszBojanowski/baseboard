// SPDX-License-Identifier: GPL-3.0-or-later

//! The reads that failed, for the journal (docs/PROJEKT.md §3.5.6, B15).

use std::collections::BTreeSet;

use baseboard_core::fans::driver::ReadError;

use crate::control::State;

/// A missing attribute is how the driver is (EZ Conn has no mode), so the
/// journal gets it once, until it is there. Every other failed read goes
/// there each time.
#[derive(Default)]
pub struct Reads {
    missing: BTreeSet<(&'static str, String)>,
}

impl Reads {
    /// The lines for the reads of `states`: one for each failed one, and
    /// one for the attributes that are missing now.
    pub fn journal(&mut self, states: &[State]) -> Vec<String> {
        let mut lines = Vec::new();
        let mut missing = Vec::new();
        for state in states {
            let errors = [
                ("mode", failed(state.mode.as_ref())),
                ("duty", failed(state.duty.as_ref())),
            ];
            for (what, error) in errors {
                let read = (what, state.key.clone());
                if error != Some(&ReadError::Missing) {
                    self.missing.remove(&read);
                }
                match error {
                    None => {}
                    Some(ReadError::Missing) => {
                        if self.missing.insert(read) {
                            missing.push(format!("{what} of {}", state.key));
                        }
                    }
                    Some(error) => {
                        lines.push(format!("cannot read the {what} of {}: {error}", state.key));
                    }
                }
            }
        }
        if !missing.is_empty() {
            let missing = missing.join(", ");
            lines.push(format!("the driver does not have: {missing}"));
        }
        lines
    }
}

fn failed<T>(read: Option<&Result<T, ReadError>>) -> Option<&ReadError> {
    read?.as_ref().err()
}

#[cfg(test)]
mod tests {
    use baseboard_core::fans::driver::Mode;

    use super::*;

    fn state(key: &str, mode: Result<Mode, ReadError>, duty: Result<u8, ReadError>) -> State {
        State {
            key: key.into(),
            mode: Some(mode),
            duty: Some(duty),
            target: None,
            emergency: false,
            lost: None,
        }
    }

    #[test]
    fn every_failed_read() {
        let mut reads = Reads::default();
        let invalid = ReadError::Invalid {
            attribute: "pwm16".into(),
            text: "x".into(),
        };
        let states = [
            state("cpu1", Ok(Mode::Auto), Ok(98)),
            state("sys1", Err(ReadError::Io), Err(ReadError::TimedOut)),
            state("sys2", Err(ReadError::Os(19)), Err(invalid)),
        ];
        let lines = [
            "cannot read the mode of sys1: EIO, refused by the controller".to_owned(),
            "cannot read the duty of sys1: ETIMEDOUT, no answer of the controller".to_owned(),
            format!(
                "cannot read the mode of sys2: {}",
                std::io::Error::from_raw_os_error(19)
            ),
            "cannot read the duty of sys2: unexpected value in pwm16: \"x\"".to_owned(),
        ];
        // Each time, not only the first.
        for _ in 0..4 {
            assert_eq!(reads.journal(&states), lines);
        }
        let good = [state("sys1", Ok(Mode::Auto), Ok(0))];
        assert!(reads.journal(&good).is_empty());
        // Without the device there is no read.
        let none = State {
            mode: None,
            duty: None,
            ..state("sys1", Ok(Mode::Auto), Ok(0))
        };
        assert!(reads.journal(&[none]).is_empty());
    }

    /// Once, in one line, and again when it was there meanwhile.
    #[test]
    fn missing_attributes() {
        let mut reads = Reads::default();
        let missing = [
            state("cpu1", Err(ReadError::Missing), Ok(98)),
            state("sys1", Err(ReadError::Missing), Err(ReadError::Missing)),
        ];
        let line = "the driver does not have: mode of cpu1, mode of sys1, duty of sys1";
        assert_eq!(reads.journal(&missing), [line]);
        assert!(reads.journal(&missing).is_empty());
        let back = [state("sys1", Ok(Mode::Auto), Err(ReadError::Io))];
        let line = "cannot read the duty of sys1: EIO, refused by the controller";
        assert_eq!(reads.journal(&back), [line]);
        let line = "the driver does not have: mode of sys1, duty of sys1";
        assert_eq!(reads.journal(&missing), [line]);
    }
}
