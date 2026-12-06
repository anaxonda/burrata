use std::collections::HashMap;
use std::fmt;

use crate::CommandSpec;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryError {
    Duplicate(String),
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegistryError::Duplicate(name) => write!(f, "command already registered: {name}"),
        }
    }
}

impl std::error::Error for RegistryError {}

/// Ordered set of [`CommandSpec`]s. Listing order is registration order.
#[derive(Debug, Default, Clone)]
pub struct Registry {
    specs: Vec<CommandSpec>,
    index: HashMap<String, usize>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, spec: CommandSpec) -> Result<(), RegistryError> {
        if self.index.contains_key(&spec.name) {
            return Err(RegistryError::Duplicate(spec.name));
        }
        self.index.insert(spec.name.clone(), self.specs.len());
        self.specs.push(spec);
        Ok(())
    }

    pub fn lookup(&self, name: &str) -> Option<&CommandSpec> {
        self.index.get(name).map(|position| &self.specs[*position])
    }

    pub fn list(&self) -> &[CommandSpec] {
        &self.specs
    }

    pub fn len(&self) -> usize {
        self.specs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.specs.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Scope;

    #[test]
    fn register_lookup_list_in_order() {
        let mut registry = Registry::new();
        registry
            .register(CommandSpec::new("b", "second", Scope::Control))
            .unwrap();
        registry
            .register(CommandSpec::new("a", "first", Scope::Read))
            .unwrap();
        assert_eq!(registry.len(), 2);
        assert_eq!(registry.lookup("a").unwrap().scope, Scope::Read);
        assert!(registry.lookup("c").is_none());
        let names: Vec<_> = registry.list().iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["b", "a"]);
    }

    #[test]
    fn duplicate_is_rejected() {
        let mut registry = Registry::new();
        registry
            .register(CommandSpec::new("a", "x", Scope::Read))
            .unwrap();
        let error = registry
            .register(CommandSpec::new("a", "y", Scope::Manage))
            .unwrap_err();
        assert_eq!(error, RegistryError::Duplicate("a".into()));
        assert_eq!(registry.lookup("a").unwrap().description, "x");
    }
}
