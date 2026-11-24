mod manager;
mod output;

pub(crate) use manager::OutputManager;
pub(crate) use output::Output;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OutputId(pub(crate) u32);

#[derive(Debug, Clone, PartialEq)]
pub struct OutputMode {
    pub width: i32,
    pub height: i32,
    pub refresh: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OutputInfo {
    pub name: Option<String>,
    pub description: Option<String>,
    pub position: Option<(i32, i32)>,
    pub physical_size: Option<(i32, i32)>,
    pub mode: Option<OutputMode>,
    pub scale: i32,
}

impl Default for OutputInfo {
    fn default() -> Self {
        Self {
            name: None,
            description: None,
            position: None,
            physical_size: None,
            mode: None,
            scale: 1,
        }
    }
}

impl std::fmt::Display for OutputId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{}", self.0)
    }
}
