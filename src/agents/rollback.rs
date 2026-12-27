use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
pub(super) enum Format {
    Json,
    Toml,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Change {
    format: Format,
    before: Option<String>,
    applied: String,
}

pub(super) fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

pub(super) fn read_optional(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

pub(super) fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(data)?;
    if let Ok(metadata) = fs::metadata(path) {
        file.as_file().set_permissions(metadata.permissions())?;
    }
    file.as_file().sync_all()?;
    file.persist(path)
        .with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

impl Change {
    pub(super) fn load(path: &Path) -> Result<Option<Self>> {
        read_optional(path)?
            .map(|contents| {
                serde_json::from_str(&contents).context("invalid Ember rollback record")
            })
            .transpose()
    }

    pub(super) fn save(
        path: &Path,
        format: Format,
        before: Option<String>,
        applied: String,
    ) -> Result<()> {
        let change = Self {
            format,
            before,
            applied,
        };
        atomic_write(path, &serde_json::to_vec(&change)?)
    }

    pub(super) fn revert(&self, current: Option<String>) -> Result<Option<String>> {
        let Some(current) = current else {
            return Ok(None);
        };
        if current == self.applied {
            return Ok(self.before.clone());
        }
        match self.format {
            Format::Json => reconcile(
                self.before.as_deref(),
                &self.applied,
                &current,
                |text| {
                    Ok(serde_json::from_str::<serde_json::Value>(
                        if text.trim().is_empty() { "{}" } else { text },
                    )?)
                },
                |value| Ok(serde_json::to_string_pretty(value)?),
            ),
            Format::Toml => reconcile(
                self.before.as_deref(),
                &self.applied,
                &current,
                |text| Ok(toml::from_str::<toml::Table>(text).map(toml::Value::Table)?),
                |value| Ok(toml::to_string_pretty(value)?),
            ),
        }
    }
}

fn reconcile<T: Document>(
    before: Option<&str>,
    applied: &str,
    current: &str,
    parse: impl Fn(&str) -> Result<T>,
    serialize: impl Fn(&T) -> Result<String>,
) -> Result<Option<String>> {
    let before = before.map(&parse).transpose()?;
    let applied = parse(applied)?;
    let parsed = parse(current)?;
    let merged = revert_fields(before.as_ref(), Some(&applied), Some(&parsed));
    if merged.as_ref() == Some(&parsed) {
        return Ok(Some(current.to_owned()));
    }
    // Keep edited files even if no settings remain after removing Ember's keys.
    let merged = merged.unwrap_or_else(|| T::object(std::iter::empty()));
    Ok(Some(serialize(&merged)?))
}

fn revert_fields<T: Document>(
    before: Option<&T>,
    applied: Option<&T>,
    current: Option<&T>,
) -> Option<T> {
    if before == applied {
        return current.cloned();
    }
    if current == applied {
        return before.cloned();
    }
    let (Some(applied), Some(current)) = (applied, current) else {
        return current.cloned();
    };
    let (Some(applied_keys), Some(current_keys)) = (applied.keys(), current.keys()) else {
        return Some(current.clone());
    };
    let before_keys = before.and_then(Document::keys);
    if before.is_some() && before_keys.is_none() {
        return Some(current.clone());
    }
    let keys: BTreeSet<_> = applied_keys
        .chain(current_keys)
        .chain(before_keys.into_iter().flatten())
        .collect();
    Some(T::object(keys.into_iter().filter_map(|key| {
        let value = revert_fields(
            before.and_then(|v| v.field(key)),
            applied.field(key),
            current.field(key),
        )?;
        Some((key.to_owned(), value))
    })))
}

trait Document: Clone + PartialEq {
    fn keys(&self) -> Option<impl Iterator<Item = &str>>;
    fn field(&self, key: &str) -> Option<&Self>;
    fn object(fields: impl Iterator<Item = (String, Self)>) -> Self;
}

impl Document for serde_json::Value {
    fn keys(&self) -> Option<impl Iterator<Item = &str>> {
        self.as_object()
            .map(|fields| fields.keys().map(String::as_str))
    }

    fn field(&self, key: &str) -> Option<&Self> {
        self.get(key)
    }

    fn object(fields: impl Iterator<Item = (String, Self)>) -> Self {
        Self::Object(fields.collect())
    }
}

impl Document for toml::Value {
    fn keys(&self) -> Option<impl Iterator<Item = &str>> {
        self.as_table()
            .map(|fields| fields.keys().map(String::as_str))
    }

    fn field(&self, key: &str) -> Option<&Self> {
        self.get(key)
    }

    fn object(fields: impl Iterator<Item = (String, Self)>) -> Self {
        Self::Table(fields.collect())
    }
}
