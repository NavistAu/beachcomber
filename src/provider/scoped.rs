//! A Source as the user's config and the project files on the daemon's chains define it: one
//! definition per instance root.
//!
//! A project file (`.comb.toml`) may define Sources for its directory and below. The scheduler,
//! the runs and the lifecycle key an instance by `(provider, root, source)`, and a project
//! file's Source is rooted at its directory or beneath it ([`super::config_source::Scope`]), so
//! the root names the definition: the nearest project file at or above it that defines the
//! Source, else the user's. [`Scoped`] is that choice, registered as the Source, so the key
//! never changes and every place that runs or schedules an instance asks the registry for the
//! one at its root ([`super::registry::ProviderRegistry::source_at`]).

use super::config_source::ConfigSource;
use super::{FieldSchema, Source, SourceMetadata, SourceResult};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Each scope directory and the definition a project file gives there.
pub type Scopes = Vec<(String, Arc<ConfigSource>)>;

/// One project file's Sources, as the daemon has it in force: the `[daemon.providers]`
/// Sources of every project file from the outermost on its chain down to it, merged, nearer
/// winning per value, as they apply over the user's config at `scope` and below.
#[derive(Debug, Clone, PartialEq)]
pub struct Overlay {
    /// The project file.
    pub file: PathBuf,
    /// Its directory, canonical.
    pub scope: String,
    /// `[daemon.providers]`: each provider's `sources` (prototypes included), and `_`'s.
    pub providers: toml::Table,
    /// The file to trust, when one on the chain is not trusted.
    pub untrusted: Option<String>,
}

/// A Source that one or more project files define differently from the user's config (or
/// that only they define): the definition at a directory is the nearest scope's at or above
/// it, else the user's (`base`).
pub struct Scoped {
    who: String,
    base: Option<Arc<dyn Source>>,
    /// The user's definition, as the registry had it.
    base_definition: Option<String>,
    /// Each scope's definition, the deepest first.
    scopes: Vec<(String, Arc<ConfigSource>)>,
    meta: SourceMetadata,
}

impl Scoped {
    /// `provider`'s Source as `base` (the user's, if any) and `scopes` define it.
    pub fn new(
        provider: &str,
        base: Option<Arc<dyn Source>>,
        base_definition: Option<String>,
        mut scopes: Vec<(String, Arc<ConfigSource>)>,
    ) -> Self {
        scopes.sort_by_key(|(dir, _)| std::cmp::Reverse(Path::new(dir).components().count()));
        let first = base
            .as_ref()
            .map(|b| b.metadata().clone())
            .unwrap_or_else(|| scopes[0].1.metadata().clone());
        // Every field any definition declares routes a read here.
        let mut fields: Vec<FieldSchema> = first.fields.clone();
        for (_, s) in &scopes {
            for f in &s.metadata().fields {
                if !fields.iter().any(|g| g.name == f.name) {
                    fields.push(f.clone());
                }
            }
        }
        Self {
            who: format!("{provider}.{}", first.name),
            base,
            base_definition,
            scopes,
            meta: SourceMetadata { fields, ..first },
        }
    }

    /// The definition that applies at `dir`: the nearest scope's at or above it, else the
    /// user's. `None` where only project files define the Source and none is above `dir`.
    pub fn at(&self, dir: &str) -> Option<Arc<dyn Source>> {
        let dir = Path::new(dir);
        match self.scopes.iter().find(|(s, _)| dir.starts_with(s)) {
            Some((_, s)) => Some(s.clone() as Arc<dyn Source>),
            None => self.base.clone(),
        }
    }

    /// What the Source is made of everywhere: the user's definition and each scope's.
    pub fn definition(&self) -> String {
        let mut out = self.base_definition().unwrap_or("none").to_string();
        for (_, s) in &self.scopes {
            out.push_str("\n---\n");
            out.push_str(&s.definition());
        }
        out
    }

    /// The user's definition, if the user's config has the Source.
    pub fn base_definition(&self) -> Option<&str> {
        self.base_definition.as_deref()
    }

    /// Each scope and its definition.
    pub fn scopes(&self) -> impl Iterator<Item = (&str, String)> {
        self.scopes
            .iter()
            .map(|(d, s)| (d.as_str(), s.definition()))
    }
}

impl Source for Scoped {
    fn metadata(&self) -> &SourceMetadata {
        &self.meta
    }

    fn execute(&self, dir: Option<&str>) -> Result<SourceResult, String> {
        match dir.and_then(|d| self.at(d)) {
            Some(source) => source.execute(dir),
            None => Err(format!(
                "{}: no project file defines it at {}",
                self.who,
                dir.unwrap_or("~")
            )),
        }
    }

    fn root(&self, dir: &str) -> Result<Option<String>, String> {
        match self.at(dir) {
            Some(source) => source.root(dir),
            None => Ok(None),
        }
    }

    /// Its own: which definition finds the root depends on the directory.
    fn root_key(&self) -> String {
        format!("{}\0scoped", self.who)
    }

    fn has_root(&self) -> bool {
        true
    }

    fn has_persist(&self) -> bool {
        self.base.as_ref().is_some_and(|s| s.has_persist())
            || self.scopes.iter().any(|(_, s)| s.has_persist())
    }

    fn persist_store(&self, field: Option<&str>) -> Option<Option<String>> {
        if let Some(base) = &self.base
            && let Some(store) = base.persist_store(field)
        {
            return Some(store);
        }
        self.scopes.iter().find_map(|(_, s)| s.persist_store(field))
    }

    fn persisted_fields(&self) -> Vec<String> {
        let mut fields = Vec::new();
        if let Some(base) = &self.base {
            fields.extend(base.persisted_fields());
        }
        for (_, s) in &self.scopes {
            for f in s.persisted_fields() {
                if !fields.contains(&f) {
                    fields.push(f);
                }
            }
        }
        fields
    }
}
