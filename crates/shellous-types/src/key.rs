//! Keyboard input as views see it: which key, the text it types, and the
//! modifiers held.

pub use xkeysym::Keysym;

/// A key press, repeat or release, translated with the seat's keyboard
/// layout.
///
/// Match on [`KeyEvent::keysym`] for shortcuts and navigation, and use
/// [`KeyEvent::text`] for typing:
///
/// ```
/// # use shellous_types::{KeyEvent, Keysym};
/// fn handle(key: &KeyEvent) -> bool {
///     if !key.is_down() {
///         return false;
///     }
///     match key.keysym {
///         Keysym::Escape => { /* close */ true }
///         Keysym::Left | Keysym::h => { /* previous */ true }
///         _ => false,
///     }
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEvent {
    /// The key's symbol in the current layout, with modifiers applied:
    /// `Keysym::h`, or `Keysym::H` while Shift is held.
    pub keysym: Keysym,
    /// Linux evdev code of the physical key (`KEY_A` = 30): the same key
    /// whatever the layout.
    pub code: u32,
    /// What the key types, if anything printable: `"h"`, `"H"`, `"é"`.
    /// `None` for Escape, arrows, Enter, and Ctrl/Alt combinations that
    /// type control characters.
    pub text: Option<String>,
    /// Modifiers in effect when the key went down.
    pub modifiers: Modifiers,
    pub state: KeyState,
    /// Holding this key repeats it (false for modifiers and the like).
    pub repeats: bool,
}

impl KeyEvent {
    /// Pressed or repeated: the event most handlers act on.
    pub fn is_down(&self) -> bool {
        self.state != KeyState::Released
    }
}

/// Whether a key went down, repeats while held, or came up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyState {
    Pressed,
    /// Sent at the keyboard's repeat rate while a key stays down.
    Repeated,
    Released,
}

/// Modifiers in effect.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    /// The Super / Windows key.
    pub logo: bool,
    pub caps_lock: bool,
    pub num_lock: bool,
}
