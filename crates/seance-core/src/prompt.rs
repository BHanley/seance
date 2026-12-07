//! Reading a pane's text the way a person would: the prompts you typed (the
//! phone's "jump to last prompt") and the last line of real output (the
//! circle list's preview). Pure over lines so the daemon, which holds the
//! screen and scrollback, and the tests share one rule.

/// A line where you sent something: Claude Code's `❯ text`, its echoed
/// `> text` at the left edge, or a shell prompt followed by a command
/// (`bash-3.2$ ls`, `me@box:~% make`). An empty input box (`❯` with nothing
/// after it), an indented `> quote`, `50% done` and `C# notes` are not.
pub fn is_prompt_line(line: &str) -> bool {
    let sent = |rest: &str| rest.starts_with(' ') && !rest.trim().is_empty();
    if let Some(rest) = line.trim_start().strip_prefix('❯') {
        return sent(rest);
    }
    if let Some(rest) = line.strip_prefix('>') {
        return sent(rest);
    }
    let t = line.trim_start();
    for mark in ["$ ", "% ", "# "] {
        if let Some((head, rest)) = t.split_once(mark) {
            // A prompt's head names a user, host, path or shell version.
            let looks = head.contains(['@', ':', '~', '/', '-', ']', ')']);
            return looks && !head.contains(' ') && !rest.trim().is_empty();
        }
    }
    false
}

/// A prompt that was sent, not the live input box: Claude Code draws the
/// box's `❯ draft` right under a `─` rule.
pub fn is_sent_prompt(line: &str, above: &str) -> bool {
    is_prompt_line(line) && !is_rule(above)
}

/// Index of the last sent prompt, searching from the bottom.
pub fn last_prompt<S: AsRef<str>>(lines: &[S]) -> Option<usize> {
    (0..lines.len()).rev().find(|&i| {
        let above = if i == 0 { "" } else { lines[i - 1].as_ref() };
        is_sent_prompt(lines[i].as_ref(), above)
    })
}

fn is_rule(line: &str) -> bool {
    let t = line.trim();
    let n = t.chars().count();
    // A labeled rule (`──── vigil · Vigil ─`) still opens with a long run.
    t.starts_with("────")
        || (n >= 8 && t.chars().filter(|c| *c == '─' || *c == '━').count() * 5 >= n * 4)
}

/// A prompt waiting for input: `❯`, `>`, or a shell prompt with no command.
fn is_bare_prompt(line: &str) -> bool {
    let t = line.trim();
    matches!(t, "❯" | ">") || (!t.contains(' ') && t.len() > 1 && t.ends_with(['$', '%', '#']))
}

/// The pane's last line of real output, as one plain line for a preview:
/// skips the input box and everything under it (Claude Code draws it between
/// two `─` rules), timing lines (`✻ Churned for 27s`), rules, blank lines and
/// an empty shell prompt. Control characters go; long lines are cut at 160.
pub fn preview_line<S: AsRef<str>>(lines: &[S]) -> Option<String> {
    let text = |i: usize| lines[i].as_ref();
    let mut end = lines.len();
    // The upper rule of the input box, if the bottom of the screen has one.
    let bottom = lines.len().saturating_sub(10);
    if let Some(r2) = (bottom..lines.len()).rev().find(|&i| is_rule(text(i))) {
        end = (r2.saturating_sub(6)..r2)
            .rev()
            .find(|&i| is_rule(text(i)))
            .unwrap_or(r2);
    }
    (0..end).rev().map(text).find_map(|l| {
        let t = l.trim();
        let skip = t.is_empty()
            || is_rule(t)
            || is_bare_prompt(t)
            || t.starts_with(['✻', '✽', '✶', '✳', '✢', '·']);
        if skip {
            return None;
        }
        let clean: String = t.chars().filter(|c| !c.is_control()).take(160).collect();
        Some(clean)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_and_shell_prompts_count_empty_input_does_not() {
        assert!(is_prompt_line("> fix the header"));
        assert!(is_prompt_line("❯ run the tests"));
        assert!(is_prompt_line("bash-3.2$ ls -la"));
        assert!(is_prompt_line("me@box:~/src% make"));
        assert!(!is_prompt_line("❯"));
        assert!(!is_prompt_line("❯ "));
        assert!(!is_prompt_line("bash-3.2$ "));
        assert!(!is_prompt_line("costs $ 5 more"));
        assert!(!is_prompt_line("  - a bullet"));
        assert!(!is_prompt_line("50% done"));
        assert!(!is_prompt_line("C# notes for later"));
        assert!(!is_prompt_line("  > a quoted line"));
        assert!(!is_prompt_line("$ 5 more"));
    }

    #[test]
    fn preview_is_the_last_output_above_claudes_input_box() {
        let screen = [
            "  Not checked:",
            "  I added this to the Vigil log and committed it.",
            "",
            "✻ Churned for 27s · done 12:17 AM",
            "",
            "──────────────────────────── vigil · Vigil ─",
            "❯",
            "──────────────────────────────────────────────",
            "  /home/u/Claude   main [?!✘⇡1]  Opus",
            "  ⏵⏵ auto mode on (shift+tab to cycle)",
        ];
        assert_eq!(
            preview_line(&screen).as_deref(),
            Some("I added this to the Vigil log and committed it.")
        );
    }

    #[test]
    fn shell_preview_skips_the_empty_prompt_and_strips_control() {
        assert_eq!(
            preview_line(&["$ seq 3", "1", "2", "3", "bash-3.2$"]).as_deref(),
            Some("3")
        );
        assert_eq!(preview_line(&["a\u{7}b"]).as_deref(), Some("ab"));
        assert_eq!(preview_line::<&str>(&[]), None);
    }

    #[test]
    fn finds_the_last_one_skipping_the_empty_input_box() {
        let lines = [
            "> first",
            "answer",
            "> second",
            "more answer",
            "❯",
            "status",
        ];
        assert_eq!(last_prompt(&lines), Some(2));
        // A draft in Claude's live input box isn't a sent prompt.
        let boxed = [
            "> sent",
            "reply",
            "──────────────",
            "❯ half typed",
            "──────────────",
        ];
        assert_eq!(last_prompt(&boxed), Some(0));
        assert_eq!(last_prompt(&["no prompts here"]), None);
    }
}
