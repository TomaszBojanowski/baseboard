// SPDX-License-Identifier: GPL-3.0-or-later

//! Fan control (docs/PROJEKT.md §5.5): the driver layer, which reads what
//! the `nct6683` driver reports for each channel, the curve model, which
//! computes what the board's controller does with a curve, the model of
//! the Fans page, when failed reads mean that a value is lost, and the
//! safety rules that need no hardware.

pub mod curve;
pub mod driver;
pub mod page;
pub mod reads;
pub mod rules;
