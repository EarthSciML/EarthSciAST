//! Which shaped parameters with a value a build leaves as run-time inputs
//! ([`ProblemOptions::runtime_array_parameters`], API_SPEC §5.8).
//!
//! [`ProblemOptions::runtime_array_parameters`]: super::ProblemOptions::runtime_array_parameters

use std::collections::BTreeSet;

/// Which shaped parameters with a value and no `update` a build keeps as
/// run-time inputs ([`crate::SlotKind::ArrayParameter`] forcing slots, seeded
/// with that value) instead of baking into the program as build-time data.
///
/// - [`RuntimeArrayParameters::None`] (`false`, the default): every one is
///   baked.
/// - [`RuntimeArrayParameters::All`] (`true`): every one is a run-time input.
/// - [`RuntimeArrayParameters::Named`]: the named ones are run-time inputs
///   and every other one is baked exactly as with `None`. A name that is not
///   a shaped parameter with a value and no `update` is refused, by name.
///
/// Whichever is chosen, the program evaluated with its default forcing set
/// computes, bit for bit, what the program built with `None` computes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum RuntimeArrayParameters {
    /// Every shaped parameter with a value is baked.
    #[default]
    None,
    /// Every shaped parameter with a value is a run-time input.
    All,
    /// These shaped parameters are run-time inputs; the rest are baked.
    Named(BTreeSet<String>),
}

impl RuntimeArrayParameters {
    /// The named parameters as run-time inputs, the rest baked.
    pub fn named<I, S>(names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        RuntimeArrayParameters::Named(names.into_iter().map(Into::into).collect())
    }

    /// Whether the shaped parameter `name` is kept as a run-time input.
    pub fn keeps(&self, name: &str) -> bool {
        match self {
            RuntimeArrayParameters::None => false,
            RuntimeArrayParameters::All => true,
            RuntimeArrayParameters::Named(n) => n.contains(name),
        }
    }

    /// Whether any shaped parameter may be kept as a run-time input.
    pub fn any(&self) -> bool {
        match self {
            RuntimeArrayParameters::None => false,
            RuntimeArrayParameters::All => true,
            RuntimeArrayParameters::Named(n) => !n.is_empty(),
        }
    }
}

impl From<bool> for RuntimeArrayParameters {
    fn from(all: bool) -> Self {
        if all {
            RuntimeArrayParameters::All
        } else {
            RuntimeArrayParameters::None
        }
    }
}

impl From<BTreeSet<String>> for RuntimeArrayParameters {
    fn from(names: BTreeSet<String>) -> Self {
        RuntimeArrayParameters::Named(names)
    }
}

impl From<Vec<String>> for RuntimeArrayParameters {
    fn from(names: Vec<String>) -> Self {
        RuntimeArrayParameters::named(names)
    }
}

impl From<&[&str]> for RuntimeArrayParameters {
    fn from(names: &[&str]) -> Self {
        RuntimeArrayParameters::named(names.iter().copied())
    }
}
