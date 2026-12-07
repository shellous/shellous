//! Which of an offer's MIME types to record, and which to offer back.

/// Set by password managers (KeePassXC, KDE) on what they copy, so
/// clipboard managers keep it out of their history.
pub(crate) const SECRET_HINT: &str = "x-kde-passwordManagerHint";
/// Offered with everything this service puts on the clipboard, so it does
/// not record its own copies a second time.
pub(crate) const OWN: &str = "application/x-shellous-clipboard";

/// Text types, best first. The X11 names come from Xwayland clients.
pub(crate) const TEXT: [&str; 6] = [
    "text/plain;charset=utf-8",
    "text/plain;charset=UTF-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
    "TEXT",
];
/// Image types shellous can decode, best first.
pub(crate) const IMAGES: [&str; 3] = ["image/png", "image/jpeg", "image/webp"];

/// What a recorded entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Text,
    Image,
}

/// Why an offer is not recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Skip {
    /// Marked secret by a password manager.
    Secret,
    /// Put there by this service.
    Own,
    /// Nothing it can record (files, rich formats only, ...).
    Unsupported,
}

/// The type to read from an offer of `mimes`: an image if there is one
/// (and `images` is on), else text.
pub(crate) fn choose(mimes: &[String], images: bool) -> Result<(Kind, &str), Skip> {
    let has = |m: &str| mimes.iter().any(|offered| offered == m);
    if has(SECRET_HINT) {
        return Err(Skip::Secret);
    }
    if has(OWN) {
        return Err(Skip::Own);
    }
    let image = images.then(|| IMAGES.into_iter().find(|m| has(m))).flatten();
    if let Some(mime) = image {
        return Ok((Kind::Image, mime));
    }
    match TEXT.into_iter().find(|m| has(m)) {
        Some(mime) => Ok((Kind::Text, mime)),
        None => Err(Skip::Unsupported),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(mimes: &[&str]) -> Vec<String> {
        mimes.iter().map(|m| (*m).to_owned()).collect()
    }

    #[test]
    fn prefers_utf8_text_and_understands_x11_names() {
        let mimes = offer(&["TEXT", "text/plain", "text/plain;charset=utf-8"]);
        assert_eq!(choose(&mimes, true), Ok((Kind::Text, "text/plain;charset=utf-8")));
        assert_eq!(
            choose(&offer(&["UTF8_STRING", "STRING"]), true),
            Ok((Kind::Text, "UTF8_STRING"))
        );
    }

    #[test]
    fn prefers_an_image_unless_images_are_off() {
        // A browser copying an image offers it as HTML too.
        let mimes = offer(&["text/html", "image/jpeg", "image/png"]);
        assert_eq!(choose(&mimes, true), Ok((Kind::Image, "image/png")));
        assert_eq!(choose(&mimes, false), Err(Skip::Unsupported));
        let both = offer(&["image/png", "text/plain"]);
        assert_eq!(choose(&both, false), Ok((Kind::Text, "text/plain")));
    }

    #[test]
    fn skips_secrets_its_own_copies_and_what_it_cannot_show() {
        assert_eq!(choose(&offer(&["text/plain", SECRET_HINT]), true), Err(Skip::Secret));
        assert_eq!(choose(&offer(&["text/plain", OWN]), true), Err(Skip::Own));
        assert_eq!(choose(&offer(&["text/uri-list", "image/gif"]), true), Err(Skip::Unsupported));
        assert_eq!(choose(&[], true), Err(Skip::Unsupported));
    }
}
