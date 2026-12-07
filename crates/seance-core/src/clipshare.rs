//! Copies that travel between windows (`GuiRequest::ShareClip`).

/// Most bytes one shared copy may carry; matches the GUI's own copy cap.
pub const MAX_SHARED_BYTES: usize = 2 * 1024 * 1024;

/// Most bytes one shared image (a PNG) may carry. An image isn't cut, since a
/// cut PNG is garbage: one over this stays on the machine it was copied on.
pub const MAX_SHARED_IMAGE_BYTES: usize = 10 * 1024 * 1024;

/// Whether a base64 PNG decodes to at most [`MAX_SHARED_IMAGE_BYTES`].
pub fn image_fits(png_b64: &str) -> bool {
    png_b64.trim_end_matches('=').len() * 3 / 4 <= MAX_SHARED_IMAGE_BYTES
}

/// `text` cut to [`MAX_SHARED_BYTES`] on a char boundary, so a window can't
/// push an unbounded blob at every other window's clipboard.
pub fn capped(mut text: String) -> String {
    if text.len() > MAX_SHARED_BYTES {
        let mut end = MAX_SHARED_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_copies_pass_untouched() {
        assert_eq!(capped("hi".into()), "hi");
    }

    #[test]
    fn an_image_over_the_cap_does_not_fit() {
        // Unpadded base64 length of `bytes` bytes.
        let b64_len = |bytes: usize| (bytes * 4).div_ceil(3);
        assert!(image_fits(&"A".repeat(b64_len(MAX_SHARED_IMAGE_BYTES))));
        assert!(!image_fits(
            &"A".repeat(b64_len(MAX_SHARED_IMAGE_BYTES + 1))
        ));
    }

    #[test]
    fn big_copies_are_cut_on_a_char_boundary() {
        let out = capped("é".repeat(MAX_SHARED_BYTES));
        assert!(out.len() <= MAX_SHARED_BYTES && out.chars().all(|c| c == 'é'));
    }
}
