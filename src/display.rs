//! What a server state looks like on a terminal.

use std::num::NonZeroU16;

use vt100::{Parser, Screen};

/// The most cells a side of a display has here, whatever size a server names.
const MAX_SIDE: NonZeroU16 = NonZeroU16::new(1000).unwrap();

/// A server state as drawn, and what else its output has said.
///
/// The server sends the difference from a state it knows the client has, which
/// need not be the one on the terminal. Drawn on the display of that state it
/// gives the new one, and [`Display::since`] what the terminal is told then.
///
/// `mosh-server` leaves no margins set after an update and has no alternate
/// screen, which [`Screen::state_diff`] does not tell. Blinking and hidden text
/// is drawn as plain by it.
#[derive(Clone)]
pub(crate) struct Display {
    screen: Screen,
    extras: Extras,
}

/// What a terminal is told that is no part of its screen.
#[derive(Clone, Default)]
struct Extras {
    bells: u64,
    icon: Option<Vec<u8>>,
    title: Option<Vec<u8>>,
    clipboard: Option<(Vec<u8>, Vec<u8>)>,
}

impl vt100::Callbacks for Extras {
    fn audible_bell(&mut self, _: &mut Screen) {
        self.bells += 1;
    }

    fn set_window_icon_name(&mut self, _: &mut Screen, name: &[u8]) {
        self.icon = Some(name.to_vec());
    }

    fn set_window_title(&mut self, _: &mut Screen, title: &[u8]) {
        self.title = Some(title.to_vec());
    }

    fn copy_to_clipboard(&mut self, _: &mut Screen, selection: &[u8], data: &[u8]) {
        self.clipboard = Some((selection.to_vec(), data.to_vec()));
    }
}

impl Default for Display {
    /// The state both sides start from.
    fn default() -> Self {
        Self {
            screen: Parser::default().screen().clone(),
            extras: Extras::default(),
        }
    }
}

impl Display {
    /// Columns and rows.
    pub(crate) fn size(&self) -> (u16, u16) {
        let (rows, cols) = self.screen.size();
        (cols.get(), rows.get())
    }

    pub(crate) fn resize(&mut self, cols: NonZeroU16, rows: NonZeroU16) {
        self.screen.set_size(rows.min(MAX_SIDE), cols.min(MAX_SIDE));
    }

    /// Draws `output`, whole escape sequences, on this.
    pub(crate) fn draw(&mut self, output: &[u8]) {
        let (rows, cols) = self.screen.size();
        let extras = std::mem::take(&mut self.extras);
        let mut parser = Parser::new_with_callbacks(rows, cols, 0, extras);
        std::mem::swap(parser.screen_mut(), &mut self.screen);
        parser.process(output);
        std::mem::swap(parser.screen_mut(), &mut self.screen);
        self.extras = std::mem::take(parser.callbacks_mut());
    }

    /// The output that makes a terminal showing `shown` show this.
    pub(crate) fn since(&self, shown: &Self) -> Vec<u8> {
        let mut output = if self.size() == shown.size() {
            self.screen.state_diff(&shown.screen)
        } else {
            self.screen.state_formatted()
        }
        .into_bytes();

        let (extras, shown) = (&self.extras, &shown.extras);
        let mut osc = |command: &[u8], args: &[&[u8]]| {
            output.extend_from_slice(b"\x1b]");
            output.extend_from_slice(command);
            for arg in args {
                output.push(b';');
                output.extend_from_slice(arg);
            }
            output.push(b'\x07');
        };
        let icon = extras.icon.as_ref().filter(|_| extras.icon != shown.icon);
        let title = extras
            .title
            .as_ref()
            .filter(|_| extras.title != shown.title);
        if let Some(both) = icon
            && icon == title
        {
            osc(b"0", &[both]);
        } else {
            if let Some(icon) = icon {
                osc(b"1", &[icon]);
            }
            if let Some(title) = title {
                osc(b"2", &[title]);
            }
        }
        if let Some((selection, data)) = &extras.clipboard
            && extras.clipboard != shown.clipboard
        {
            osc(b"52", &[selection, data]);
        }
        if extras.bells > shown.bells {
            output.push(b'\x07');
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(output: &[u8]) -> Display {
        let mut display = Display::default();
        display.draw(output);
        display
    }

    /// `to` reached from `from` is `to` in everything a terminal shows.
    fn check(from: &Display, to: &Display) -> Vec<u8> {
        let output = to.since(from);
        let mut shown = from.clone();
        shown.draw(&output);
        assert_eq!(
            shown.screen.state_formatted(),
            to.screen.state_formatted(),
            "{:?}",
            String::from_utf8_lossy(&output)
        );
        assert_eq!(shown.extras.title, to.extras.title);
        output
    }

    #[test]
    fn only_what_differs_is_drawn() {
        let base = drawn(b"\x1b[31mred\x1b[0m\r\n$ ");
        let (mut a, mut b) = (base.clone(), base.clone());
        a.draw(b"l");
        b.draw(b"ls");
        let output = check(&a, &b);
        assert!(output.len() < 10, "{:?}", String::from_utf8_lossy(&output));
        assert!(b.since(&b).is_empty());
    }

    #[test]
    fn any_state_is_reached_from_any_other() {
        let states = [
            Display::default(),
            drawn("你好 \x1b[1;44mworld\x1b[0m\r\n".repeat(30).as_bytes()),
            drawn(b"\x1b[?25l\x1b[?2004h\x1b[?1002h\x1b[?1006hvim\x1b[24;80Hx"),
            drawn(&[b'x'; 200]),
            drawn(b"\x1b[?1h\x1b=\x1b[10;10H\x1b[7mhere\x1b[3;1H"),
        ];
        for from in &states {
            for to in &states {
                check(from, to);
            }
        }
    }

    #[test]
    fn what_was_said_once_is_not_said_again() {
        let base = drawn(b"$ ");
        let mut shown = base.clone();
        shown.draw(b"\x1b]0;first\x07\x07\x1b]52;c;Zm9v\x07");
        // The same again and a new title, from before either.
        let mut next = base.clone();
        next.draw(b"\x1b]0;second\x07\x07\x1b]52;c;Zm9v\x07");
        assert_eq!(next.since(&shown), b"\x1b]0;second\x07");
        assert_eq!(next.since(&base).last(), Some(&b'\x07'));
        next.draw(b"\x07");
        assert!(next.since(&shown).ends_with(b"\x07\x07"));
    }

    #[test]
    fn another_size_is_drawn_whole() {
        let mut shown = drawn(b"old");
        let mut next = shown.clone();
        next.resize(100.try_into().unwrap(), 30.try_into().unwrap());
        next.draw(b"\x1b[2J\x1b[30;100Hz");
        assert_eq!(next.size(), (100, 30));
        let output = next.since(&shown);
        shown.resize(100.try_into().unwrap(), 30.try_into().unwrap());
        shown.draw(&output);
        assert_eq!(shown.screen.contents(), next.screen.contents());
    }
}
