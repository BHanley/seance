//! Pure helpers behind the phone chrome (slim header, pane pill). Kept free of
//! DOM so the rules can be tested natively.

use crate::state::Attention;
use seance_core::sprite::{self, Cell};

/// The creature as an inline SVG, `px` square, crisp at any zoom.
pub fn sprite_svg(seed: &str, px: u32) -> String {
    let s = sprite::generate(seed);
    let body = format!("#{:06x}", sprite::BODY[s.color]);
    let ink = format!("#{:06x}", sprite::INK);
    let mut out = format!(
        "<svg width=\"{px}\" height=\"{px}\" viewBox=\"0 0 {n} {n}\" shape-rendering=\"crispEdges\" aria-hidden=\"true\">",
        n = sprite::SIZE
    );
    for (y, row) in s.cells.iter().enumerate() {
        for (x, cell) in row.iter().enumerate() {
            let fill = match cell {
                Cell::Empty => continue,
                Cell::Body => &body,
                Cell::Eye => &ink,
            };
            out.push_str(&format!(
                "<rect x=\"{x}\" y=\"{y}\" width=\"1\" height=\"1\" fill=\"{fill}\"/>"
            ));
        }
    }
    out.push_str("</svg>");
    out
}

/// Split "lead · Mac" into the name and its machine chip, as the native app
/// does: the machine is a short last word after " · ".
pub fn pane_host(name: &str) -> (&str, Option<&str>) {
    if let Some((base, host)) = name.rsplit_once(" · ") {
        let host = host.trim();
        if !host.is_empty() && host.len() <= 8 && !host.contains(' ') && !base.trim().is_empty() {
            return (base.trim(), Some(host));
        }
    }
    (name, None)
}

/// Which creature a pane wears in the pill: the circle's own creature on its
/// lead pane (the one the header shows), the pane's slug for the rest.
pub fn pill_seed<'a>(pane: &'a str, circle: &'a str, lead: Option<&str>, first: &str) -> &'a str {
    if lead.unwrap_or(first) == pane {
        circle
    } else {
        pane
    }
}

/// The phone list's status for a circle row: (dot class, word). Asleep wins
/// (its panes' badges are stale), then a pane asking for you, then working,
/// then done (the rail's sticky done, or a pane whose status says done, which
/// a phone that just opened never saw happen). Nothing to say: no status.
pub fn row_status(
    att: Option<Attention>,
    asleep: bool,
    pane_needs: bool,
    pane_done: bool,
) -> Option<(&'static str, &'static str)> {
    if asleep {
        return Some(("asleep", "asleep"));
    }
    if pane_needs || att == Some(Attention::NeedsHuman) {
        return Some(("needs", "needs you"));
    }
    match att {
        Some(Attention::Working) => Some(("working", "working")),
        Some(Attention::Done) => Some(("done", "done")),
        _ if pane_done => Some(("done", "done")),
        _ => None,
    }
}

/// Pinch range. Kept tight so a phone can never ask the pane for a grid so
/// wide or so narrow that it wrecks it for whoever else is watching.
pub const FONT_MIN: f32 = 10.0;
pub const FONT_MAX: f32 = 24.0;
/// Where this phone keeps its own terminal font size.
pub const FONT_KEY: &str = "seance.phone.font_px";

/// The size a pinch lands on: start size times the finger spread, whole
/// pixels, inside the range.
pub fn pinch_font(start: f32, scale: f64) -> f32 {
    ((start as f64 * scale).round() as f32).clamp(FONT_MIN, FONT_MAX)
}

/// A saved size, if it still reads as one.
pub fn stored_font(v: Option<&str>) -> Option<f32> {
    let px = v?.trim().parse::<f32>().ok().filter(|p| p.is_finite())?;
    Some(px.round().clamp(FONT_MIN, FONT_MAX))
}

/// Whole cells that fit a box (what the Resize asks the pane for).
pub fn fit_grid(css_w: f64, css_h: f64, cell_w: f64, cell_h: f64) -> (u16, u16) {
    if cell_w <= 0.0 || cell_h <= 0.0 {
        return (1, 1);
    }
    let fit = |len: f64, cell: f64| (len / cell).floor().clamp(1.0, u16::MAX as f64) as u16;
    (fit(css_w, cell_w), fit(css_h, cell_h))
}

/// The rows a hold on row `r` selects: the whole wrapped line it sits in.
/// Terminal frames don't say which rows are soft wraps, so a row continues the
/// one above when both have text and it doesn't start a new item (a bullet,
/// a `❯`/`>` prompt, or a change of indent back to the left).
/// `None` when the row isn't on the grid (an empty screen).
pub fn line_span<S: AsRef<str>>(rows: &[S], r: usize) -> Option<(usize, usize)> {
    let text = |i: usize| rows[i].as_ref();
    let indent = |i: usize| text(i).len() - text(i).trim_start().len();
    let starts_item = |i: usize| {
        let t = text(i).trim_start();
        i == 0
            || text(i - 1).trim().is_empty()
            || ["- ", "* ", "• ", "⏺", "❯", "> ", "✻", "─"]
                .iter()
                .any(|m| t.starts_with(m))
            || indent(i) < indent(i - 1)
    };
    if r >= rows.len() {
        return None;
    }
    if text(r).trim().is_empty() {
        return Some((r, r));
    }
    let mut start = r;
    while !starts_item(start) {
        start -= 1;
    }
    let mut end = r;
    while end + 1 < rows.len() && !text(end + 1).trim().is_empty() && !starts_item(end + 1) {
        end += 1;
    }
    Some((start, end))
}

/// Send a Resize when the fitting grid changed, but not mid-pinch: every
/// 1 px step would reflow the pane for every viewer.
pub fn send_resize(grid: (u16, u16), sent: Option<(u16, u16)>, pinching: bool) -> bool {
    !pinching && grid.0 >= 2 && grid.1 >= 2 && sent != Some(grid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_chip_comes_off_the_last_short_word() {
        assert_eq!(pane_host("Vigil · XPS"), ("Vigil", Some("XPS")));
        assert_eq!(pane_host("term-3"), ("term-3", None));
        assert_eq!(pane_host("a · two words"), ("a · two words", None));
    }

    #[test]
    fn lead_pane_wears_the_circle_creature() {
        assert_eq!(pill_seed("vigil", "Vigil", Some("vigil"), "x"), "Vigil");
        assert_eq!(pill_seed("logs", "Vigil", Some("vigil"), "vigil"), "logs");
        // No lead recorded: the circle's first pane leads.
        assert_eq!(pill_seed("first", "c", None, "first"), "c");
    }

    #[test]
    fn hold_selects_the_whole_wrapped_bullet() {
        let rows = [
            "Waiting on you:",
            "  - The Seance lead's mock sheet needs",
            "    your picks: /home/x/sheets",
            "  - Your amp question is still open",
            "",
            "  A paragraph that wraps",
            "  onto a second row.",
        ];
        assert_eq!(line_span(&rows, 2), Some((1, 2)));
        assert_eq!(line_span(&rows, 1), Some((1, 2)));
        assert_eq!(line_span(&rows, 3), Some((3, 3)));
        assert_eq!(line_span(&rows, 6), Some((5, 6)));
        assert_eq!(line_span(&rows, 4), Some((4, 4)));
        // An empty screen, or a hold below it, selects nothing.
        assert_eq!(line_span::<&str>(&[], 0), None);
        assert_eq!(line_span(&rows, 9), None);
    }

    #[test]
    fn a_pinch_sends_one_resize_on_release() {
        assert!(!send_resize((40, 30), Some((34, 30)), true));
        assert!(send_resize((40, 30), Some((34, 30)), false));
        assert!(!send_resize((40, 30), Some((40, 30)), false));
        assert!(!send_resize((1, 30), None, false));
    }

    #[test]
    fn row_status_words() {
        use Attention::*;
        assert_eq!(
            row_status(Some(Working), true, true, false),
            Some(("asleep", "asleep"))
        );
        assert_eq!(
            row_status(Some(Working), false, true, false),
            Some(("needs", "needs you"))
        );
        assert_eq!(
            row_status(Some(NeedsHuman), false, false, false),
            Some(("needs", "needs you"))
        );
        assert_eq!(
            row_status(Some(Working), false, false, true),
            Some(("working", "working"))
        );
        assert_eq!(
            row_status(Some(Done), false, false, false),
            Some(("done", "done"))
        );
        assert_eq!(row_status(None, false, false, true), Some(("done", "done")));
        assert_eq!(row_status(None, false, false, false), None);
    }

    #[test]
    fn pinch_size_rounds_and_stays_in_range() {
        assert_eq!(pinch_font(14.0, 1.3), 18.0);
        assert_eq!(pinch_font(14.0, 0.1), FONT_MIN);
        assert_eq!(pinch_font(14.0, 5.0), FONT_MAX);
        assert_eq!(stored_font(Some("18")), Some(18.0));
        assert_eq!(stored_font(Some(" 40 ")), Some(FONT_MAX));
        assert_eq!(stored_font(Some("NaN")), None);
        assert_eq!(stored_font(Some("big")), None);
        assert_eq!(stored_font(None), None);
    }

    #[test]
    fn columns_are_whole_cells_that_fit() {
        // 18px mono is ~10.8px wide: a 374px tile fits 34 columns.
        assert_eq!(fit_grid(374.0, 700.0, 10.8, 22.0), (34, 31));
        assert_eq!(fit_grid(374.0, 700.0, 0.0, 22.0), (1, 1));
        assert_eq!(fit_grid(3.0, 3.0, 10.0, 10.0), (1, 1));
    }

    #[test]
    fn svg_is_stable_per_seed() {
        assert_eq!(sprite_svg("vigil", 26), sprite_svg("vigil", 26));
        assert_ne!(sprite_svg("vigil", 26), sprite_svg("sound", 26));
    }
}
