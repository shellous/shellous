//! A seat's keyboard layout (xkb keymap) and modifier state: turns key
//! codes into keysyms and text.
//!
//! libxkbcommon is loaded at runtime, like libEGL. Without it, keys still
//! arrive, with their evdev code only (`Keysym::NoSymbol`, no text).

use std::ffi::{CStr, c_char};
use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicBool, Ordering};

use shellous_types::{KeyEvent, KeyState, Keysym, Modifiers};
use xkbcommon_dl::{
    XKB_MOD_NAME_ALT, XKB_MOD_NAME_CAPS, XKB_MOD_NAME_CTRL, XKB_MOD_NAME_LOGO, XKB_MOD_NAME_NUM,
    XKB_MOD_NAME_SHIFT, XkbCommon, xkb_context, xkb_context_flags, xkb_keymap,
    xkb_keymap_compile_flags, xkb_keymap_format, xkb_state, xkb_state_component, xkbcommon_option,
};

/// Evdev codes are xkb keycodes minus 8 (the X11 offset).
const XKB_OFFSET: u32 = 8;

static WARNED_NO_XKB: AtomicBool = AtomicBool::new(false);

fn xkb() -> Option<&'static XkbCommon> {
    let lib = xkbcommon_option();
    if lib.is_none() && !WARNED_NO_XKB.swap(true, Ordering::Relaxed) {
        tracing::warn!("libxkbcommon not found: keys arrive without keysyms or text");
    }
    lib
}

/// A compiled keymap and its state. Owns its xkb objects.
pub(crate) struct Xkb {
    lib: &'static XkbCommon,
    context: *mut xkb_context,
    keymap: *mut xkb_keymap,
    state: *mut xkb_state,
}

impl Xkb {
    /// Compiles the keymap the compositor shared: `size` bytes of xkb v1
    /// text in `fd`. `None` (logged) if it cannot be read or compiled.
    pub(crate) fn from_fd(fd: &OwnedFd, size: u32) -> Option<Self> {
        let mut text = vec![0u8; size as usize];
        // `read_at` leaves the shared fd's offset alone.
        let read = fd.try_clone().map(File::from).and_then(|file| file.read_exact_at(&mut text, 0));
        if let Err(error) = read {
            tracing::warn!(%error, "cannot read the keymap");
            return None;
        }
        Self::from_text(&text)
    }

    /// Compiles keymap text (xkb v1), with or without trailing nuls.
    pub(crate) fn from_text(text: &[u8]) -> Option<Self> {
        let lib = xkb()?;
        // The text may end in a nul the length must not include.
        let len = text.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);

        // SAFETY: the functions come from libxkbcommon; every pointer is
        // checked before use and owned by `Self`, which frees it once.
        unsafe {
            // The keymap is complete: no include paths to search.
            let context = (lib.xkb_context_new)(xkb_context_flags::XKB_CONTEXT_NO_DEFAULT_INCLUDES);
            if context.is_null() {
                tracing::warn!("xkb_context_new failed");
                return None;
            }
            let keymap = (lib.xkb_keymap_new_from_buffer)(
                context,
                text.as_ptr().cast::<c_char>(),
                len,
                xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1,
                xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
            );
            if keymap.is_null() {
                (lib.xkb_context_unref)(context);
                tracing::warn!("cannot compile the keymap");
                return None;
            }
            let state = (lib.xkb_state_new)(keymap);
            if state.is_null() {
                (lib.xkb_keymap_unref)(keymap);
                (lib.xkb_context_unref)(context);
                tracing::warn!("xkb_state_new failed");
                return None;
            }
            tracing::debug!(bytes = len, "keymap compiled");
            Some(Self { lib, context, keymap, state })
        }
    }

    /// Applies `wl_keyboard.modifiers`.
    pub(crate) fn update_modifiers(
        &mut self,
        depressed: u32,
        latched: u32,
        locked: u32,
        group: u32,
    ) {
        // SAFETY: `state` is live; the masks come from the compositor for
        // this keymap.
        unsafe {
            (self.lib.xkb_state_update_mask)(self.state, depressed, latched, locked, 0, 0, group);
        }
    }

    /// Modifiers in effect now.
    pub(crate) fn modifiers(&self) -> Modifiers {
        let active = |name: &[u8]| {
            let name = CStr::from_bytes_with_nul(name).expect("xkb mod names end in nul");
            // SAFETY: `state` is live and `name` is nul-terminated.
            unsafe {
                (self.lib.xkb_state_mod_name_is_active)(
                    self.state,
                    name.as_ptr(),
                    xkb_state_component::XKB_STATE_MODS_EFFECTIVE,
                ) > 0
            }
        };
        Modifiers {
            shift: active(XKB_MOD_NAME_SHIFT),
            ctrl: active(XKB_MOD_NAME_CTRL),
            alt: active(XKB_MOD_NAME_ALT),
            logo: active(XKB_MOD_NAME_LOGO),
            caps_lock: active(XKB_MOD_NAME_CAPS),
            num_lock: active(XKB_MOD_NAME_NUM),
        }
    }

    /// Evdev key `code` in the current layout and modifier state.
    pub(crate) fn translate(&self, code: u32, state: KeyState) -> KeyEvent {
        let keycode = code + XKB_OFFSET;
        let mut buf = [0u8; 64];
        // SAFETY: `state` and `keymap` are live; `buf` is as long as said,
        // and xkb nul-terminates within it.
        let (keysym, repeats, written) = unsafe {
            let keysym = (self.lib.xkb_state_key_get_one_sym)(self.state, keycode);
            let repeats = (self.lib.xkb_keymap_key_repeats)(self.keymap, keycode) != 0;
            let written = (self.lib.xkb_state_key_get_utf8)(
                self.state,
                keycode,
                buf.as_mut_ptr().cast::<c_char>(),
                buf.len(),
            );
            (keysym, repeats, written)
        };
        // A negative or too long result: no usable text.
        let text = usize::try_from(written)
            .ok()
            .filter(|n| *n > 0 && *n < buf.len())
            .and_then(|n| std::str::from_utf8(&buf[..n]).ok())
            .filter(|s| !s.chars().any(char::is_control))
            .map(str::to_owned);
        KeyEvent {
            keysym: Keysym::new(keysym),
            code,
            text,
            modifiers: self.modifiers(),
            state,
            repeats,
        }
    }
}

/// A key without a keymap: its code only.
pub(crate) fn untranslated(code: u32, state: KeyState) -> KeyEvent {
    KeyEvent {
        keysym: Keysym::NoSymbol,
        code,
        text: None,
        modifiers: Modifiers::default(),
        state,
        repeats: false,
    }
}

impl Drop for Xkb {
    fn drop(&mut self) {
        // SAFETY: each object was created in `from_fd` and is freed once,
        // state before keymap before context.
        unsafe {
            (self.lib.xkb_state_unref)(self.state);
            (self.lib.xkb_keymap_unref)(self.keymap);
            (self.lib.xkb_context_unref)(self.context);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A complete keymap with no includes: `h`/`H` on the H key (evdev 35),
    /// Left Shift (evdev 42) and Escape (evdev 1).
    const KEYMAP: &str = r#"xkb_keymap {
        xkb_keycodes { minimum = 8; maximum = 255; <ESC> = 9; <AC06> = 43; <LFSH> = 50; };
        xkb_types {
            type "ONE_LEVEL" { modifiers = none; level_name[Level1] = "Any"; };
            type "TWO_LEVEL" { modifiers = Shift; map[Shift] = Level2; level_name[Level1] = "Base"; level_name[Level2] = "Shift"; };
        };
        xkb_compat { interpret Shift_L { action = SetMods(modifiers = Shift); }; };
        xkb_symbols {
            key <ESC> { [ Escape ] };
            key <AC06> { type = "TWO_LEVEL", [ h, H ] };
            key <LFSH> { repeat = No, [ Shift_L ] };
            modifier_map Shift { <LFSH> };
        };
    };"#;

    /// `Shift` in this keymap's modifier masks.
    const SHIFT_MASK: u32 = 1;

    fn keymap() -> Option<Xkb> {
        if xkbcommon_option().is_none() {
            eprintln!("libxkbcommon not on the library path: skipped (run inside `nix develop`)");
            return None;
        }
        Some(Xkb::from_text(KEYMAP.as_bytes()).expect("test keymap compiles"))
    }

    #[test]
    fn keys_translate_with_the_shift_level_and_text() {
        let Some(mut xkb) = keymap() else { return };
        let h = xkb.translate(35, KeyState::Pressed);
        assert_eq!((h.keysym, h.text.as_deref(), h.code), (Keysym::h, Some("h"), 35));
        assert!(h.repeats);
        assert!(!h.modifiers.shift);

        xkb.update_modifiers(SHIFT_MASK, 0, 0, 0);
        let shifted = xkb.translate(35, KeyState::Pressed);
        assert_eq!((shifted.keysym, shifted.text.as_deref()), (Keysym::H, Some("H")));
        assert!(shifted.modifiers.shift);
    }

    #[test]
    fn control_keys_have_no_text_and_modifiers_do_not_repeat() {
        let Some(xkb) = keymap() else { return };
        let escape = xkb.translate(1, KeyState::Pressed);
        assert_eq!(escape.keysym, Keysym::Escape);
        assert_eq!(escape.text, None, "U+001B is not text");
        assert!(!xkb.translate(42, KeyState::Pressed).repeats, "Shift does not repeat");
    }

    #[test]
    fn garbage_keymap_is_rejected() {
        if xkbcommon_option().is_none() {
            return;
        }
        assert!(Xkb::from_text(b"not a keymap\0").is_none());
    }
}
