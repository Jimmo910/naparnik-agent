//! Colours of the app, named nowhere else. Everything is drawn in the colours of the `dark`
//! theme (below); [`Theme::repaint`] turns the finished screen into the chosen one, so a change
//! of theme takes the whole screen at once, the history too. The 16 ANSI colours and, for the
//! orange of `colorblind`, one of the 256; no backgrounds. With `NO_COLOR` no colors at all,
//! only modifiers, whatever the theme.

use naparnik_core::config::ThemeName;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;

pub(crate) const ACCENT: Color = Color::Cyan;
const OK: Color = Color::Green;
const ERROR: Color = Color::Red;
const WARNING: Color = Color::Yellow;
/// Inline code, links and quotes of the answers.
pub(crate) const CODE: Color = Color::Yellow;
pub(crate) const LINK: Color = Color::Blue;
pub(crate) const QUOTE: Color = Color::Green;
/// The drawing of the header.
pub(crate) const ART_YELLOW: Color = Color::Yellow;
pub(crate) const ART_GREEN: Color = Color::LightGreen;
pub(crate) const ART_RED: Color = Color::LightRed;
/// The orange of `colorblind`: the 16 ANSI colors have none.
const ORANGE: Color = Color::Indexed(208);

/// The color of a place in the terminal's palette, for highlighted code. Black and white are
/// left to the terminal's default so code stays readable on light and dark backgrounds.
pub(crate) fn palette(index: u8) -> Option<Color> {
    Some(match index {
        1 => Color::Red,
        2 => Color::Green,
        3 => Color::Yellow,
        4 => Color::Blue,
        5 => Color::Magenta,
        6 => Color::Cyan,
        8 => Color::DarkGray,
        9 => Color::LightRed,
        10 => Color::LightGreen,
        11 => Color::LightYellow,
        12 => Color::LightBlue,
        13 => Color::LightMagenta,
        14 => Color::LightCyan,
        _ => return None,
    })
}

/// `light`: the dark basic colors only; no yellow, white or light grey.
fn on_light(color: Color) -> Color {
    match color {
        Color::Red | Color::LightRed => Color::Red,
        Color::Green | Color::LightGreen => Color::Green,
        Color::Blue | Color::LightBlue | Color::Cyan | Color::LightCyan => Color::Blue,
        Color::Magenta | Color::LightMagenta | Color::Yellow | Color::LightYellow => Color::Magenta,
        Color::DarkGray => Color::DarkGray,
        _ => Color::Reset,
    }
}

/// `contrast`: the bright basic colors; grey becomes the terminal's own color.
fn bright(color: Color) -> Color {
    match color {
        Color::Red | Color::LightRed => Color::LightRed,
        Color::Green | Color::LightGreen => Color::LightGreen,
        Color::Yellow | Color::LightYellow => Color::LightYellow,
        Color::Blue | Color::LightBlue => Color::LightBlue,
        Color::Magenta | Color::LightMagenta => Color::LightMagenta,
        Color::Cyan | Color::LightCyan => Color::LightCyan,
        _ => Color::Reset,
    }
}

/// `colorblind`: blue for green, orange for red.
fn blue_orange(color: Color) -> Color {
    match color {
        Color::Green | Color::LightGreen => Color::LightBlue,
        Color::Red | Color::LightRed => ORANGE,
        other => other,
    }
}

/// `contrast`: nothing dim, what has a color is bold.
fn contrast(color: Color, modifier: Modifier) -> (Color, Modifier) {
    let modifier = modifier.difference(Modifier::DIM);
    match bright(color) {
        Color::Reset => (Color::Reset, modifier),
        color => (color, modifier.union(Modifier::BOLD)),
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Theme {
    pub(crate) no_color: bool,
    pub(crate) name: ThemeName,
}

impl Theme {
    fn color(self, color: Color) -> Style {
        if self.no_color {
            Style::new()
        } else {
            Style::new().fg(color)
        }
    }

    pub(crate) fn dim(self) -> Style {
        Style::new().add_modifier(Modifier::DIM)
    }

    pub(crate) fn bold(self) -> Style {
        Style::new().add_modifier(Modifier::BOLD)
    }

    pub(crate) fn ok(self) -> Style {
        self.color(OK)
    }

    pub(crate) fn error(self) -> Style {
        self.color(ERROR)
    }

    pub(crate) fn warning(self) -> Style {
        self.color(WARNING)
    }

    pub(crate) fn accent(self) -> Style {
        self.color(ACCENT)
    }

    pub(crate) fn added(self) -> Style {
        self.color(OK)
    }

    pub(crate) fn removed(self) -> Style {
        self.color(ERROR)
    }

    /// The `dark` theme and `NO_COLOR` leave everything as it was drawn.
    fn keeps(self) -> bool {
        self.no_color || self.name == ThemeName::Dark
    }

    /// What a text drawn with `color` and `modifier` has in this theme.
    fn restyled(self, color: Color, modifier: Modifier) -> (Color, Modifier) {
        if self.no_color {
            return (color, modifier);
        }
        match self.name {
            ThemeName::Dark => (color, modifier),
            ThemeName::Light => (on_light(color), modifier),
            ThemeName::Contrast => contrast(color, modifier),
            ThemeName::Colorblind => (blue_orange(color), modifier),
        }
    }

    /// The drawn screen in this theme.
    pub(crate) fn repaint(self, buf: &mut Buffer) {
        if self.keeps() {
            return;
        }
        for cell in &mut buf.content {
            (cell.fg, cell.modifier) = self.restyled(cell.fg, cell.modifier);
        }
    }

    fn style(self, style: Style) -> Style {
        let color = style.fg.unwrap_or(Color::Reset);
        let (color, add_modifier) = self.restyled(color, style.add_modifier);
        Style {
            fg: style.fg.map(|_| color),
            add_modifier,
            ..style
        }
    }

    /// Lines that go to the terminal's scrollback (the inline screen) in this theme.
    pub(crate) fn repaint_lines(self, lines: Vec<Line<'static>>) -> Vec<Line<'static>> {
        if self.keeps() {
            return lines;
        }
        lines
            .into_iter()
            .map(|mut line| {
                line.style = self.style(line.style);
                for span in &mut line.spans {
                    span.style = self.style(span.style);
                }
                line
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use ratatui::text::Span;

    use super::*;

    const EVERY: [Color; 15] = [
        Color::Red,
        Color::Green,
        Color::Yellow,
        Color::Blue,
        Color::Magenta,
        Color::Cyan,
        Color::Gray,
        Color::DarkGray,
        Color::LightRed,
        Color::LightGreen,
        Color::LightYellow,
        Color::LightBlue,
        Color::LightMagenta,
        Color::LightCyan,
        Color::White,
    ];

    fn theme(name: ThemeName) -> Theme {
        Theme {
            no_color: false,
            name,
        }
    }

    #[test]
    fn light_has_no_yellow_white_or_light_grey() {
        let allowed = [
            Color::Reset,
            Color::Red,
            Color::Green,
            Color::Blue,
            Color::Magenta,
            Color::DarkGray,
        ];
        for color in EVERY {
            let (shown, _) = theme(ThemeName::Light).restyled(color, Modifier::empty());
            assert!(allowed.contains(&shown), "{color:?} -> {shown:?}");
        }
    }

    #[test]
    fn contrast_is_bright_bold_and_never_dim() {
        let allowed = [
            Color::LightRed,
            Color::LightGreen,
            Color::LightYellow,
            Color::LightBlue,
            Color::LightMagenta,
            Color::LightCyan,
        ];
        let contrast = theme(ThemeName::Contrast);
        for color in EVERY {
            let (shown, modifier) = contrast.restyled(color, Modifier::DIM);
            assert!(!modifier.contains(Modifier::DIM), "{color:?}");
            let bold = modifier.contains(Modifier::BOLD);
            assert_eq!(bold, shown != Color::Reset, "{color:?}");
            assert!(
                shown == Color::Reset || allowed.contains(&shown),
                "{shown:?}"
            );
        }
        let plain = contrast.restyled(Color::Reset, Modifier::DIM);
        assert_eq!(plain, (Color::Reset, Modifier::empty()));
    }

    #[test]
    fn colorblind_tells_added_from_removed_by_blue_and_orange() {
        let colorblind = theme(ThemeName::Colorblind);
        for color in EVERY {
            let (shown, _) = colorblind.restyled(color, Modifier::empty());
            let red_or_green = [Color::Red, Color::Green, Color::LightRed, Color::LightGreen];
            assert!(!red_or_green.contains(&shown), "{color:?} -> {shown:?}");
        }
        let added = colorblind.restyled(OK, Modifier::empty()).0;
        let removed = colorblind.restyled(ERROR, Modifier::empty()).0;
        assert_eq!((added, removed), (Color::LightBlue, ORANGE));
    }

    #[test]
    fn no_color_and_the_dark_theme_change_nothing() {
        let line = Line::from(Span::styled(
            "x",
            Style::new().fg(OK).add_modifier(Modifier::DIM),
        ));
        for name in ThemeName::ALL {
            let quiet = Theme {
                no_color: true,
                name,
            };
            assert!(quiet.ok().fg.is_none());
            assert_eq!(
                quiet.repaint_lines(vec![line.clone()]),
                std::slice::from_ref(&line)
            );
        }
        let dark = theme(ThemeName::Dark);
        assert_eq!(dark.repaint_lines(vec![line.clone()]), [line]);
    }

    #[test]
    fn lines_of_the_scrollback_are_repainted_too() {
        let line = Line::from(Span::styled("x", Style::new().fg(ERROR)));
        let shown = theme(ThemeName::Colorblind).repaint_lines(vec![line]);
        assert_eq!(shown[0].spans[0].style.fg, Some(ORANGE));
    }
}
