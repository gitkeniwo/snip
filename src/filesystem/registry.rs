use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read as _;
use uuid::Uuid;

use crate::domain::{SCHEMA_VERSION, TagDefinition, TagRegistry};
use crate::error::{Result, SnipError};

use super::io::{atomic_write, validate_schema};
use super::library::Library;
use super::paths::normalize_tags;

impl Library {
    pub fn tag_registry(&self) -> Result<TagRegistry> {
        self.tag_registry_with_stat().map(|(registry, _)| registry)
    }

    pub(crate) fn tag_registry_with_stat(
        &self,
    ) -> Result<(TagRegistry, Option<crate::cache::FsStat>)> {
        let path = self.root.join("tags.toml");
        let empty = || TagRegistry {
            schema_version: SCHEMA_VERSION,
            tags: Vec::new(),
            extra: toml::Table::new(),
        };
        let (text, stat) = match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok((empty(), None));
            }
            Ok(metadata) if !metadata.file_type().is_symlink() => {
                let mut file = File::open(&path).map_err(|error| {
                    SnipError::validation(format!("cannot read {}: {error}", path.display()))
                })?;
                let file_meta = file.metadata().map_err(|error| {
                    SnipError::validation(format!("cannot read {}: {error}", path.display()))
                })?;
                let mut text = String::new();
                file.read_to_string(&mut text).map_err(|error| {
                    SnipError::validation(format!("cannot read {}: {error}", path.display()))
                })?;
                (text, Some(crate::cache::FsStat::from_metadata(&file_meta)))
            }
            _ => {
                if !path.exists() {
                    return Ok((empty(), None));
                }
                let text = fs::read_to_string(&path).map_err(|error| {
                    SnipError::validation(format!("cannot read {}: {error}", path.display()))
                })?;
                (text, None)
            }
        };
        let registry: TagRegistry = toml::from_str(&text).map_err(|error| {
            SnipError::validation(format!("cannot parse {}: {error}", path.display()))
        })?;
        validate_schema(registry.schema_version, &path)?;
        let mut seen_names = HashSet::new();
        let mut seen_ids = HashSet::new();
        for tag in &registry.tags {
            if tag.name.trim().is_empty() {
                return Err(SnipError::validation(format!(
                    "{} contains an empty tag name",
                    path.display()
                )));
            }
            if !seen_names.insert(tag.name.trim().to_lowercase()) {
                return Err(SnipError::validation(format!(
                    "{} contains duplicate tag name {:?}",
                    path.display(),
                    tag.name
                )));
            }
            if !seen_ids.insert(tag.id) {
                return Err(SnipError::validation(format!(
                    "{} contains duplicate tag UUID {}",
                    path.display(),
                    tag.id
                )));
            }
        }
        Ok((registry, stat))
    }

    pub fn write_tag_registry(&self, registry: &TagRegistry) -> Result<()> {
        let data = toml::to_string_pretty(registry)?;
        atomic_write(&self.root.join("tags.toml"), data.as_bytes())
    }

    pub fn register_tags(&self, names: &[String]) -> Result<()> {
        let normalized = normalize_tags(names)?;
        let mut registry = self.tag_registry()?;
        let known = registry
            .tags
            .iter()
            .map(|tag| tag.name.to_lowercase())
            .collect::<HashSet<_>>();
        let mut changed = false;
        for name in normalized {
            if !known.contains(&name.to_lowercase()) {
                registry.tags.push(TagDefinition {
                    id: Uuid::new_v4(),
                    name,
                    color: None,
                    source_id: None,
                    extra: toml::Table::new(),
                });
                changed = true;
            }
        }
        if changed {
            registry.tags.sort_by_key(|left| left.name.to_lowercase());
            self.write_tag_registry(&registry)?;
        }
        Ok(())
    }
}
