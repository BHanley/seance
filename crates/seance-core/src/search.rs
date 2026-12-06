//! Scrollback search: the matching rules and the scroll maths, apart from the
//! terminal so they are tested on plain text.

/// Where the matches of `needle` start in `hay` (char indexes). Left to right,
/// not overlapping. `case` true = case sensitive. Empty needle: none.
pub fn find_matches(hay: &[char], needle: &[char], case: bool) -> Vec<usize> {
    let fold = |c: char| {
        if case {
            c
        } else {
            c.to_lowercase().next().unwrap_or(c)
        }
    };
    let n = needle.len();
    let mut out = Vec::new();
    if n == 0 || hay.len() < n {
        return out;
    }
    let needle: Vec<char> = needle.iter().map(|&c| fold(c)).collect();
    let mut i = 0;
    while i + n <= hay.len() {
        if (0..n).all(|k| fold(hay[i + k]) == needle[k]) {
            out.push(i);
            i += n;
        } else {
            i += 1;
        }
    }
    out
}

/// The scroll offset (rows above the live bottom) that shows a match on alacritty
/// line `line` (0 = top of the live screen, history negative). Stays put when
/// the match is already on screen; else centres it, within the history.
pub fn offset_for(line: i32, offset: usize, rows: usize, history: usize) -> usize {
    let row = line + offset as i32;
    if row >= 0 && (row as usize) < rows {
        return offset;
    }
    (rows as i32 / 2 - line).clamp(0, history as i32) as usize
}

/// The match after (or before) `current` among `total`, wrapping round.
pub fn step(current: usize, total: usize, forward: bool) -> usize {
    if total == 0 {
        0
    } else if forward {
        (current + 1) % total
    } else {
        (current + total - 1) % total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    #[test]
    fn finds_every_hit_left_to_right() {
        assert_eq!(
            find_matches(&chars("error: error"), &chars("error"), true),
            [0, 7]
        );
        assert!(find_matches(&chars("abc"), &chars(""), true).is_empty());
        assert!(find_matches(&chars("ab"), &chars("abc"), true).is_empty());
    }

    #[test]
    fn case_toggle() {
        let hay = chars("Error error ERROR");
        assert_eq!(find_matches(&hay, &chars("error"), false), [0, 6, 12]);
        assert_eq!(find_matches(&hay, &chars("error"), true), [6]);
    }

    #[test]
    fn hits_do_not_overlap() {
        assert_eq!(find_matches(&chars("aaaa"), &chars("aa"), true), [0, 2]);
    }

    #[test]
    fn a_visible_match_does_not_scroll() {
        // 10 rows, scrolled up 5: line -3 sits on row 2.
        assert_eq!(offset_for(-3, 5, 10, 100), 5);
    }

    #[test]
    fn a_hidden_match_is_centred_within_the_history() {
        assert_eq!(offset_for(-40, 0, 10, 100), 45);
        assert_eq!(offset_for(-200, 0, 10, 100), 100);
        // Back at the bottom when the match is on the live screen.
        assert_eq!(offset_for(2, 50, 10, 100), 3);
        assert_eq!(offset_for(9, 50, 10, 100), 0);
    }

    #[test]
    fn stepping_wraps() {
        assert_eq!(step(2, 3, true), 0);
        assert_eq!(step(0, 3, false), 2);
        assert_eq!(step(0, 0, true), 0);
    }
}
