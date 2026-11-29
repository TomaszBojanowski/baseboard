// SPDX-License-Identifier: GPL-3.0-or-later

//! When reads that fail mean that a value is lost (docs/PROJEKT.md §3.5.6,
//! D116).

use super::driver::ReadError;

/// The reads of one value, one for each step of the supervision. A failed
/// one, whatever the error, is tried again in the next step; the third in a
/// row means that the value is lost. A temperature outside what can be is a
/// failed read too ([`ReadError::Invalid`]).
///
/// Only the steps count: two calls within a second can get the same failed
/// read from the driver. And only reads count: while the whole device is
/// away (a driver loaded again, D113) there is none.
#[derive(Debug, Clone, Default)]
pub struct FailedReads {
    in_a_row: u8,
}

impl FailedReads {
    const LOST: u8 = 3;

    /// Counts the read of a step and says whether the value is lost.
    pub fn count_step<T>(&mut self, read: &Result<T, ReadError>) -> bool {
        self.in_a_row = match read {
            Ok(_) => 0,
            Err(_) => self.in_a_row.saturating_add(1),
        };
        self.in_a_row >= Self::LOST
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn third_in_a_row() {
        let errors = [
            ReadError::Io,
            ReadError::TimedOut,
            ReadError::Missing,
            ReadError::Os(19),
            ReadError::Invalid {
                attribute: "temp1_input".into(),
                text: "-5000".into(),
            },
        ];
        // Any error counts, also a mixture.
        for first in 0..errors.len() {
            let mut reads = FailedReads::default();
            let mut step = |error: &ReadError| reads.count_step::<u8>(&Err(error.clone()));
            let of = |n: usize| &errors[(first + n) % errors.len()];
            assert!(!step(of(0)));
            assert!(!step(of(1)));
            assert!(step(of(2)));
            assert!(step(of(3)));
        }
    }

    #[test]
    fn a_good_read_begins_again() {
        let mut reads = FailedReads::default();
        let failed: Result<u8, _> = Err(ReadError::Io);
        for _ in 0..5 {
            assert!(!reads.count_step(&failed));
            assert!(!reads.count_step(&failed));
            assert!(!reads.count_step(&Ok(0_u8)));
        }
        // Lost for as long as it fails, and back.
        for step in 1..=300 {
            assert_eq!(reads.count_step(&failed), step >= 3, "{step}");
        }
        assert!(!reads.count_step(&Ok(0_u8)));
        assert!(!reads.count_step(&failed));
    }
}
