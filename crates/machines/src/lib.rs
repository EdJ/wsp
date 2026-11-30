//! `wsp-machines`: the machines of docs/state-core.md section 3, each a pure
//! [`Domain`](wsp_store_contract::Domain) (`decide`, `evolve`) over the
//! contract's types. Section 6's crate: it depends on `wsp-store-contract`
//! alone and does no IO, reads no clock and keeps no state of its own; a
//! backend's `apply` runs it. See `MAP.md`.
//!
//! Step 2 brings the orders machine ([`orders::Orders`], 3.1). The seats, rows
//! and lists machines come with steps 3 and 4. The hub's identity machine and
//! its tokens are the hub's own, in its own repository.
//!
//! [`mandate`] holds the agent's mandate's own guards (wsp-654) and the
//! agent's rule, what `agent:<user>` may do and read under it (wsp-647): pure
//! functions rather than a `Domain`, since the mandate lives on its person's
//! wsp and in no `State`.
//!
//! [`knowledge::Knowledge`] decides who sets a scope's knowledge repo and who
//! moves its head (wsp-662): the scope's owner, and the instance.

pub mod knowledge;
pub mod mandate;
pub mod orders;

pub use knowledge::Knowledge;
pub use orders::{Orders, ATTEMPTS};
