//! Permission scopes and the authenticated actor.

use std::collections::BTreeSet;

use crate::error::{Error, Result};

/// A permission granted to a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// Read foods, recipes, meals and nutrients.
    FoodsRead,
    /// Create and edit foods, recipes, meals and nutrients.
    FoodsWrite,
    /// Read diary entries and summaries.
    DiaryRead,
    /// Log and edit diary entries.
    DiaryWrite,
    /// Read goals.
    GoalsRead,
    /// Set goals.
    GoalsWrite,
    /// Read body metrics.
    BodyRead,
    /// Record body metrics.
    BodyWrite,
    /// Delete records (always combined with a write scope for the record type).
    Delete,
    /// Export all data.
    Export,
    /// Import data.
    Import,
    /// Manage tokens, clients, backups and audit log.
    Admin,
}

impl Scope {
    /// Every scope, in display order.
    pub const ALL: [Self; 12] = [
        Self::FoodsRead,
        Self::FoodsWrite,
        Self::DiaryRead,
        Self::DiaryWrite,
        Self::GoalsRead,
        Self::GoalsWrite,
        Self::BodyRead,
        Self::BodyWrite,
        Self::Delete,
        Self::Export,
        Self::Import,
        Self::Admin,
    ];

    /// Wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FoodsRead => "foods:read",
            Self::FoodsWrite => "foods:write",
            Self::DiaryRead => "diary:read",
            Self::DiaryWrite => "diary:write",
            Self::GoalsRead => "goals:read",
            Self::GoalsWrite => "goals:write",
            Self::BodyRead => "body:read",
            Self::BodyWrite => "body:write",
            Self::Delete => "delete",
            Self::Export => "data:export",
            Self::Import => "data:import",
            Self::Admin => "admin",
        }
    }

    /// Human-readable description shown on the consent page.
    pub fn description(self) -> &'static str {
        match self {
            Self::FoodsRead => "Read your food library, recipes and saved meals",
            Self::FoodsWrite => "Create and edit foods, recipes and saved meals",
            Self::DiaryRead => "Read your food diary, nutrition summaries and trends",
            Self::DiaryWrite => "Log and edit food diary entries",
            Self::GoalsRead => "Read your nutrition and weight goals",
            Self::GoalsWrite => "Set nutrition and weight goals",
            Self::BodyRead => "Read your body weight and other body metrics",
            Self::BodyWrite => "Record body weight and other body metrics",
            Self::Delete => "Delete records (destructive changes still need confirmation)",
            Self::Export => "Export all of your nutrition data",
            Self::Import => "Import nutrition data",
            Self::Admin => {
                "Full access, including all permissions and management of tokens, connected clients, backups and the audit log"
            }
        }
    }

    fn parse_one(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.as_str() == raw)
    }
}

/// Default scopes offered to assistants when none are requested.
pub const DEFAULT_ASSISTANT_SCOPES: &str = "read write delete";

/// A set of scopes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopeSet(BTreeSet<Scope>);

impl ScopeSet {
    /// Parses a space- or comma-separated scope string, expanding `read`, `write` and `all`.
    pub fn parse(raw: &str) -> Result<Self> {
        let mut set = BTreeSet::new();
        for word in raw
            .split([' ', ','])
            .map(str::trim)
            .filter(|w| !w.is_empty())
        {
            match word {
                "read" => set.extend(
                    Scope::ALL
                        .into_iter()
                        .filter(|s| s.as_str().ends_with(":read")),
                ),
                "write" => set.extend(
                    Scope::ALL
                        .into_iter()
                        .filter(|s| s.as_str().ends_with(":write")),
                ),
                "all" => set.extend(Scope::ALL),
                other => {
                    let scope = Scope::parse_one(other)
                        .ok_or_else(|| Error::validation(format!("unknown scope `{other}`")))?;
                    set.insert(scope);
                }
            }
        }
        Ok(Self(set))
    }

    /// Every scope.
    pub fn all() -> Self {
        Self(Scope::ALL.into_iter().collect())
    }

    /// Whether the set grants `scope` (`admin` grants everything).
    pub fn contains(&self, scope: Scope) -> bool {
        self.0.contains(&scope) || self.0.contains(&Scope::Admin)
    }

    /// Scopes present in both sets.
    pub fn intersect(&self, other: &Self) -> Self {
        Self(self.0.intersection(&other.0).copied().collect())
    }

    pub(crate) fn from_checkbox_values(values: &[String]) -> Option<Self> {
        values
            .iter()
            .map(|value| Scope::parse_one(value))
            .collect::<Option<_>>()
            .map(Self)
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterates the scopes.
    pub fn iter(&self) -> impl Iterator<Item = Scope> + '_ {
        self.0.iter().copied()
    }
}

impl std::fmt::Display for ScopeSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let words: Vec<_> = self.0.iter().map(|s| s.as_str()).collect();
        f.write_str(&words.join(" "))
    }
}

/// The authenticated caller of an operation.
#[derive(Debug, Clone)]
pub struct Actor {
    /// Token id, or `cli` for local administration.
    pub id: String,
    /// Display label (token or client name).
    pub label: String,
    /// Granted scopes.
    pub scopes: ScopeSet,
}

impl Actor {
    /// An internal component acting without user scopes (audit attribution only).
    pub fn system(component: &str) -> Self {
        Self {
            id: format!("system:{component}"),
            label: component.to_owned(),
            scopes: ScopeSet::default(),
        }
    }

    /// The local administrator (CLI), with every scope.
    pub fn local() -> Self {
        Self {
            id: "cli".into(),
            label: "local administrator".into(),
            scopes: ScopeSet::all(),
        }
    }

    /// Fails with [`Error::Forbidden`] unless `scope` is granted.
    pub fn require(&self, scope: Scope) -> Result<()> {
        if self.scopes.contains(scope) {
            Ok(())
        } else {
            Err(Error::Forbidden(scope.as_str().to_owned()))
        }
    }

    /// Audit label, e.g. `Claude (tok_abc)`.
    pub fn audit_name(&self) -> String {
        format!("{} ({})", self.label, self.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_aliases() {
        let set = ScopeSet::parse("read diary:write").unwrap();
        assert!(set.contains(Scope::BodyRead));
        assert!(set.contains(Scope::DiaryWrite));
        assert!(!set.contains(Scope::FoodsWrite));
        assert!(!set.contains(Scope::Delete));
        assert!(ScopeSet::parse("bogus").is_err());
    }

    #[test]
    fn admin_implies_everything() {
        let set = ScopeSet::parse("admin").unwrap();
        assert!(set.contains(Scope::Delete));
    }
}
