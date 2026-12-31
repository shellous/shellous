#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorShape {
    #[default]
    Default,
    Pointer, // hand, for clickable things
    Text,
    Grab,
    Grabbing,
    EwResize,
    NsResize,
    NotAllowed,
    Wait,
    // add more from wp_cursor_shape_device_v1::Shape if needed
}
