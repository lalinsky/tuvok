//! Single-line text input.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Default)]
pub struct Input {
    text: String,
    /// Cursor position in characters.
    cursor: usize,
}

pub enum InputResult {
    Submit,
    Cancel,
    Continue,
}

impl Input {
    pub fn new(text: String) -> Self {
        let cursor = text.chars().count();
        Self { text, cursor }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    fn byte_index(&self, char_index: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_index)
            .map_or(self.text.len(), |(i, _)| i)
    }

    fn len(&self) -> usize {
        self.text.chars().count()
    }

    /// Inserts pasted text at the cursor, on one line.
    pub fn insert_str(&mut self, text: &str) {
        let text: String = text.replace('\t', " ").chars().filter(|c| !c.is_control()).collect();
        let at = self.byte_index(self.cursor);
        self.text.insert_str(at, &text);
        self.cursor += text.chars().count();
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> InputResult {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Enter => return InputResult::Submit,
            KeyCode::Esc => return InputResult::Cancel,
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::Char('e') if ctrl => self.cursor = self.len(),
            KeyCode::Char('u') if ctrl => {
                let end = self.byte_index(self.cursor);
                self.text.replace_range(..end, "");
                self.cursor = 0;
            }
            KeyCode::Char('k') if ctrl => {
                let start = self.byte_index(self.cursor);
                self.text.truncate(start);
            }
            KeyCode::Char('w') if ctrl => {
                let end = self.byte_index(self.cursor);
                let before: Vec<char> = self.text[..end].chars().collect();
                let mut start = before.len();
                while start > 0 && before[start - 1].is_whitespace() {
                    start -= 1;
                }
                while start > 0 && !before[start - 1].is_whitespace() {
                    start -= 1;
                }
                let start_byte = self.byte_index(start);
                self.text.replace_range(start_byte..end, "");
                self.cursor = start;
            }
            KeyCode::Char(c) if !ctrl => {
                let i = self.byte_index(self.cursor);
                self.text.insert(i, c);
                self.cursor += 1;
            }
            KeyCode::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                let i = self.byte_index(self.cursor);
                self.text.remove(i);
            }
            KeyCode::Delete if self.cursor < self.len() => {
                let i = self.byte_index(self.cursor);
                self.text.remove(i);
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(self.len()),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.len(),
            _ => {}
        }
        InputResult::Continue
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(input: &mut Input, code: KeyCode) {
        input.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    #[test]
    fn pastes_on_one_line() {
        let mut input = Input::new("ab".into());
        input.handle_key(KeyEvent::from(KeyCode::Left));
        input.insert_str("x\ny\r\n");
        assert_eq!((input.text(), input.cursor()), ("axyb", 3));
    }

    #[test]
    fn editing_with_multibyte_characters() {
        let mut input = Input::new("Björk".into());
        press(&mut input, KeyCode::Left);
        press(&mut input, KeyCode::Left);
        press(&mut input, KeyCode::Backspace);
        assert_eq!(input.text(), "Bjrk");
        press(&mut input, KeyCode::Char('ö'));
        assert_eq!(input.text(), "Björk");
        press(&mut input, KeyCode::Home);
        press(&mut input, KeyCode::Delete);
        assert_eq!(input.text(), "jörk");
        assert_eq!(input.cursor(), 0);
    }

    #[test]
    fn delete_word() {
        let mut input = Input::new("Pink Floyd ".into());
        input.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(input.text(), "Pink ");
    }
}
