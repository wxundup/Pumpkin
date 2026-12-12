//! The translator for 26.2 clients. `translate.rs` is built once for each version, over that
//! version's tables.

#[rustfmt::skip]
#[path = "tables_26_2.rs"]
pub mod tables;
#[expect(
    clippy::duplicate_mod,
    reason = "built once per client version over its tables"
)]
#[path = "translate.rs"]
mod translate;

pub use translate::{clientbound, serverbound};
