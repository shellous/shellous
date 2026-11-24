use crate::WaylandError;

pub struct ToplevelConfig {
    pub(crate) title: String,
    pub(crate) app_id: String,
    pub(crate) min_size: Option<(i32, i32)>,
    pub(crate) max_size: Option<(i32, i32)>,
}

pub struct ToplevelConfigBuilder(ToplevelConfig);

impl ToplevelConfig {
    pub fn builder() -> ToplevelConfigBuilder {
        ToplevelConfigBuilder(Self {
            title: String::new(),
            app_id: String::new(),
            min_size: None,
            max_size: None,
        })
    }

    fn validate(&self) -> Result<(), WaylandError> {
        if let Some(size) = self.min_size
            && (size.0 < 0 || size.1 < 0) {
                return Err(WaylandError::InvalidSurfaceConfig {
                    role: "toplevel",
                    field: "min_size",
                    value: format!("({}, {})", size.0, size.1),
                    reason: "min size can not be negative",
                });
            }

        if let Some(size) = self.max_size
            && (size.0 < 0 || size.1 < 0) {
                return Err(WaylandError::InvalidSurfaceConfig {
                    role: "toplevel",
                    field: "max_size",
                    value: format!("({}, {})", size.0, size.1),
                    reason: "max size can not be negative",
                });
            }

        Ok(())
    }
}

impl ToplevelConfigBuilder {
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.0.title = title.into();
        self
    }

    pub fn app_id(mut self, app_id: impl Into<String>) -> Self {
        self.0.app_id = app_id.into();
        self
    }

    pub fn min_size(mut self, width: i32, height: i32) -> Self {
        self.0.min_size = Some((width, height));
        self
    }

    pub fn max_size(mut self, width: i32, height: i32) -> Self {
        self.0.max_size = Some((width, height));
        self
    }

    pub fn build(self) -> Result<ToplevelConfig, WaylandError> {
        self.0.validate()?;
        Ok(self.0)
    }
}
