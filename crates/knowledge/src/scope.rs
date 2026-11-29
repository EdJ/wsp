//! The scope a document lives in: a person's private one, a group's, or the
//! org's.
//!
//! The first two are the contract's `WorkspaceId` (`wsp-store-contract`,
//! `id.rs`) and are written as it writes them: `private`, and `shared:<name>`
//! for a group, which is a shared workspace. This crate does not link the
//! contract, so it reads that text and does not hold the type. The contract
//! has no workspace for the org, so `org` is this crate's alone: it is neither
//! of the contract's two forms, so no workspace reads as it.

use crate::layer1::Authority;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// A person's own scope (`private`). It has no name, as the contract's
    /// private workspace has none: it never leaves its owner's machine.
    Private,
    /// A group's scope, the shared workspace of that name (`shared:<name>`).
    /// Any string is a name, as in the contract.
    Group(String),
    /// The org's scope (`org`).
    Org,
}

impl Scope {
    /// The word a routing card writes for this scope as an authority.
    pub fn authority(&self) -> Authority {
        match self {
            Scope::Private => Authority::Personal,
            Scope::Group(_) => Authority::Group,
            Scope::Org => Authority::Org,
        }
    }
}

impl std::fmt::Display for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Scope::Private => f.write_str("private"),
            Scope::Group(name) => write!(f, "shared:{name}"),
            Scope::Org => f.write_str("org"),
        }
    }
}

impl std::str::FromStr for Scope {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "private" => Ok(Scope::Private),
            "org" => Ok(Scope::Org),
            _ => match s.strip_prefix("shared:") {
                Some(name) => Ok(Scope::Group(name.to_string())),
                None => Err(format!("not a scope: `{s}` (`private`, `shared:<name>` or `org`)")),
            },
        }
    }
}
