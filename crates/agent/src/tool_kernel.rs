use tools::ToolCatalog;

/// Immutable tool surface pinned to an agent generation or run.
#[derive(Debug, Clone)]
pub(crate) struct ToolKernel(ToolCatalog);

impl ToolKernel {
    pub(crate) fn new(catalog: ToolCatalog) -> Self {
        Self(catalog)
    }

    pub(crate) fn get(&self, name: &str) -> Option<std::sync::Arc<dyn tools::Tool>> {
        self.0.get(name)
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.0.has(name)
    }

    pub(crate) fn schemas(&self) -> Vec<tools::ToolSchema> {
        self.0.schemas()
    }

    pub(crate) fn names(&self) -> Vec<String> {
        self.0.names()
    }

    pub(crate) fn is_mutation(&self, name: &str) -> bool {
        self.0.is_mutation(name)
    }
}
