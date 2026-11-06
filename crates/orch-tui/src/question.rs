//! Claude's `AskUserQuestion` prompts: parsing the input and the answer form's state and keys.
//! Pure. The answers go back as `POST /api/permissions/:id {"decision":"allow","answers":{..}}`.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{Map, Value};

pub const ASK_USER_QUESTION: &str = "AskUserQuestion";

pub fn is_question_tool(tool: &str) -> bool {
    tool == ASK_USER_QUESTION
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QOption {
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub question: String,
    pub header: String,
    pub multi: bool,
    pub options: Vec<QOption>,
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

/// The questions of an `AskUserQuestion` input (malformed entries skipped).
pub fn parse(input: &Value) -> Vec<Question> {
    input
        .get("questions")
        .and_then(Value::as_array)
        .map(|qs| {
            qs.iter()
                .filter(|q| !s(q, "question").is_empty())
                .map(|q| Question {
                    question: s(q, "question"),
                    header: s(q, "header"),
                    multi: q.get("multiSelect").and_then(Value::as_bool) == Some(true),
                    options: q
                        .get("options")
                        .and_then(Value::as_array)
                        .map(|os| {
                            os.iter()
                                .filter(|o| !s(o, "label").is_empty())
                                .map(|o| QOption {
                                    label: s(o, "label"),
                                    description: s(o, "description"),
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Answers already given (a resolved prompt's input), in question order.
pub fn given(input: &Value) -> Vec<(String, String)> {
    let Some(a) = input.get("answers").and_then(Value::as_object) else {
        return vec![];
    };
    parse(input)
        .into_iter()
        .filter_map(|q| {
            a.get(&q.question)
                .and_then(Value::as_str)
                .map(|v| (q.question.clone(), v.to_string()))
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Opt(usize, usize),
    Other(usize),
    Submit,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pick {
    pub labels: Vec<String>,
    pub other: String,
}

/// The answer form (TUI overlay).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionState {
    pub id: String,
    pub qs: Vec<Question>,
    pub picks: Vec<Pick>,
    pub row: usize,
    /// Typing into the "Other" field of the current row.
    pub editing: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Stay,
    Close,
    Skip,
    Submit(Map<String, Value>),
}

impl QuestionState {
    pub fn new(id: String, input: &Value) -> Self {
        let qs = parse(input);
        let picks = vec![Pick::default(); qs.len()];
        Self {
            id,
            qs,
            picks,
            row: 0,
            editing: false,
        }
    }

    pub fn rows(&self) -> Vec<Row> {
        let mut out = Vec::new();
        for (qi, q) in self.qs.iter().enumerate() {
            out.extend((0..q.options.len()).map(|oi| Row::Opt(qi, oi)));
            out.push(Row::Other(qi));
        }
        out.push(Row::Submit);
        out
    }

    pub fn current(&self) -> Row {
        let rows = self.rows();
        rows[self.row.min(rows.len() - 1)]
    }

    pub fn answer_text(&self, qi: usize) -> String {
        let (q, p) = (&self.qs[qi], &self.picks[qi]);
        let mut parts: Vec<String> = q
            .options
            .iter()
            .map(|o| o.label.clone())
            .filter(|l| p.labels.contains(l))
            .collect();
        let other = p.other.trim();
        if !other.is_empty() {
            parts.push(other.to_string());
        }
        parts.join(", ")
    }

    /// All questions answered -> the answers keyed by question text.
    pub fn answers(&self) -> Option<Map<String, Value>> {
        if self.qs.is_empty() {
            return None;
        }
        let mut m = Map::new();
        for (qi, q) in self.qs.iter().enumerate() {
            let a = self.answer_text(qi);
            if a.is_empty() {
                return None;
            }
            m.insert(q.question.clone(), Value::String(a));
        }
        Some(m)
    }

    fn toggle(&mut self, qi: usize, oi: usize) {
        let label = self.qs[qi].options[oi].label.clone();
        let p = &mut self.picks[qi];
        if self.qs[qi].multi {
            if let Some(i) = p.labels.iter().position(|l| *l == label) {
                p.labels.remove(i);
            } else {
                p.labels.push(label);
            }
        } else if p.labels.first() == Some(&label) {
            p.labels.clear();
        } else {
            p.labels = vec![label];
        }
    }

    fn question_at_cursor(&self) -> usize {
        match self.current() {
            Row::Opt(q, _) | Row::Other(q) => q,
            Row::Submit => 0,
        }
    }

    fn move_by(&mut self, d: isize) {
        let n = self.rows().len() as isize;
        self.row = (self.row as isize + d).clamp(0, n - 1) as usize;
    }

    pub fn key(&mut self, k: &KeyEvent) -> Outcome {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if self.editing {
            let Row::Other(qi) = self.current() else {
                self.editing = false;
                return Outcome::Stay;
            };
            match k.code {
                KeyCode::Esc | KeyCode::Tab => self.editing = false,
                KeyCode::Enter => {
                    self.editing = false;
                    self.move_by(1);
                }
                KeyCode::Backspace => {
                    self.picks[qi].other.pop();
                }
                KeyCode::Char('u') if ctrl => self.picks[qi].other.clear(),
                KeyCode::Char(c) if !ctrl => self.picks[qi].other.push(c),
                _ => {}
            }
            return Outcome::Stay;
        }
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => Outcome::Close,
            KeyCode::Char('x') => Outcome::Skip,
            KeyCode::Down | KeyCode::Char('j') => {
                self.move_by(1);
                Outcome::Stay
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.move_by(-1);
                Outcome::Stay
            }
            KeyCode::Tab => {
                self.row = self.rows().len() - 1;
                Outcome::Stay
            }
            KeyCode::Char(c @ '1'..='9') => {
                let qi = self.question_at_cursor();
                let oi = (c as usize) - ('1' as usize);
                if self.qs.get(qi).is_some_and(|q| oi < q.options.len()) {
                    self.toggle(qi, oi);
                }
                Outcome::Stay
            }
            KeyCode::Char(' ') | KeyCode::Enter => match self.current() {
                Row::Opt(qi, oi) => {
                    self.toggle(qi, oi);
                    Outcome::Stay
                }
                Row::Other(_) => {
                    self.editing = true;
                    Outcome::Stay
                }
                Row::Submit => match self.answers() {
                    Some(a) => Outcome::Submit(a),
                    None => Outcome::Stay,
                },
            },
            // Typing on the Other row starts the text.
            KeyCode::Char(c) if !ctrl && matches!(self.current(), Row::Other(_)) => {
                let Row::Other(qi) = self.current() else {
                    return Outcome::Stay;
                };
                self.editing = true;
                self.picks[qi].other.push(c);
                Outcome::Stay
            }
            _ => Outcome::Stay,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    fn input() -> Value {
        json!({"questions": [
            {"question": "Which target?", "header": "Target", "multiSelect": false,
             "options": [{"label": "PR", "description": "a PR"}, {"label": "Branch"}]},
            {"question": "Which checks?", "header": "Checks", "multiSelect": true,
             "options": [{"label": "Tests"}, {"label": "Lint"}]},
            {"header": "broken"}
        ]})
    }

    #[test]
    fn parses_and_reads_given_answers() {
        let qs = parse(&input());
        assert_eq!(qs.len(), 2);
        assert!(qs[1].multi);
        assert_eq!(qs[0].options[0].description, "a PR");
        let mut i = input();
        i["answers"] = json!({"Which checks?": "Tests", "zzz": "x"});
        assert_eq!(given(&i), vec![("Which checks?".into(), "Tests".into())]);
    }

    #[test]
    fn keys_pick_type_and_submit() {
        let mut st = QuestionState::new("P1".into(), &input());
        // rows: PR, Branch, Other(0), Tests, Lint, Other(1), Submit
        assert_eq!(st.rows().len(), 7);
        assert_eq!(st.key(&key(KeyCode::Enter)), Outcome::Stay); // pick PR
        assert_eq!(st.key(&key(KeyCode::Char('2'))), Outcome::Stay); // single: Branch replaces
        assert_eq!(st.picks[0].labels, vec!["Branch".to_string()]);
        st.key(&key(KeyCode::Down));
        st.key(&key(KeyCode::Down)); // Other(0)
        for c in "PR 42".chars() {
            st.key(&key(KeyCode::Char(c))); // typing starts editing
        }
        assert!(st.editing);
        st.key(&key(KeyCode::Char('j'))); // a letter while editing is text
        st.key(&key(KeyCode::Backspace));
        st.key(&key(KeyCode::Enter)); // stop editing, move to Tests
        assert_eq!(st.answer_text(0), "Branch, PR 42");
        assert_eq!(st.current(), Row::Opt(1, 0));
        // Not complete yet: submit does nothing.
        st.key(&key(KeyCode::Tab));
        assert_eq!(st.key(&key(KeyCode::Enter)), Outcome::Stay);
        st.key(&key(KeyCode::Up));
        st.key(&key(KeyCode::Up)); // Lint
        st.key(&key(KeyCode::Char(' ')));
        st.key(&key(KeyCode::Char('1'))); // Tests too (multi)
        assert_eq!(st.answer_text(1), "Tests, Lint");
        st.key(&key(KeyCode::Tab));
        let Outcome::Submit(a) = st.key(&key(KeyCode::Enter)) else {
            panic!("expected submit");
        };
        assert_eq!(
            Value::Object(a),
            json!({"Which target?": "Branch, PR 42", "Which checks?": "Tests, Lint"})
        );
        assert_eq!(st.key(&key(KeyCode::Char('x'))), Outcome::Skip);
        assert_eq!(st.key(&key(KeyCode::Esc)), Outcome::Close);
    }
}
