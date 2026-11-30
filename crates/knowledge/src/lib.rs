//! `wsp-knowledge`: the knowledge formats of docs/knowledge-layers.md, phase 1
//! (files only). A document with its front matter ([`Doc`]), a scope's Layer 1
//! (its premises and its routing [`Card`]), the [`lint`] over a set of files,
//! and the [`Scope`] a document lives in.
//!
//! It depends on `wsp-base` and `serde_json` alone, does no IO and reads no
//! clock: every function takes text and gives back values, so the caller reads
//! and writes the files. See `MAP.md`.

pub mod doc;
pub mod layer1;
pub mod lint;
pub mod scope;

pub use doc::{Doc, Layer, Status, KEYS};
pub use layer1::{words, Authority, Card, Route, Source, CARD_ROWS, PREMISES, PREMISES_WORDS, ROUTING};
pub use lint::{lint, File, Finding, Rule};
pub use scope::Scope;
