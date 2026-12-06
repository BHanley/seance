//! Copies that travel between windows (`GuiRequest::ShareClip`).

/// Most bytes one shared copy may carry; matches the GUI's own copy cap.
pub const MAX_SHARED_BYTES: usize = 2 * 1024 * 1024;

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
    fn big_copies_are_cut_on_a_char_boundary() {
        let out = capped("é".repeat(MAX_SHARED_BYTES));
        assert!(out.len() <= MAX_SHARED_BYTES && out.chars().all(|c| c == 'é'));
    }
}
