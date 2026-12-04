//! Modal input forms. Pure state + key handling, no I/O, so it is unit-tested
//! without a terminal or a server.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use uuid::Uuid;

/// What the form will do when submitted. Carries the ids it acts on so the
/// command can be built without looking back at (possibly refreshed) screens.
#[derive(Debug, Clone, PartialEq)]
pub enum FormKind {
    OpenAccount,
    CreateCategory,
    RecordTransaction { account_id: Uuid },
    CategorizeTransaction { transaction_id: Uuid },
    VoidTransaction { transaction_id: Uuid },
    AssignFunds { category_id: Uuid, month: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    Text(String),
    /// A fixed list of labelled options, cycled with ←/→.
    Choice {
        options: Vec<(String, Option<Uuid>)>,
        index: usize,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub label: &'static str,
    pub value: FieldValue,
}

impl Field {
    pub fn text(label: &'static str, initial: impl Into<String>) -> Self {
        Self {
            label,
            value: FieldValue::Text(initial.into()),
        }
    }

    pub fn choice(label: &'static str, options: Vec<(String, Option<Uuid>)>, index: usize) -> Self {
        let index = index.min(options.len().saturating_sub(1));
        Self {
            label,
            value: FieldValue::Choice { options, index },
        }
    }

    pub fn display(&self) -> String {
        match &self.value {
            FieldValue::Text(s) => s.clone(),
            FieldValue::Choice { options, index } => options
                .get(*index)
                .map(|(l, _)| format!("‹ {l} ›"))
                .unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Form {
    pub title: String,
    /// Optional line shown above the fields (e.g. what is being voided).
    pub note: Option<String>,
    pub kind: FormKind,
    pub fields: Vec<Field>,
    pub focus: usize,
    pub error: Option<String>,
    /// Reused across retries until the user edits a field, so resubmitting
    /// after a network failure can never apply the same write twice.
    pub idempotency_key: Uuid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormAction {
    None,
    Submit,
    Cancel,
}

impl Form {
    pub fn new(title: impl Into<String>, kind: FormKind, fields: Vec<Field>) -> Self {
        Self {
            title: title.into(),
            note: None,
            kind,
            fields,
            focus: 0,
            error: None,
            idempotency_key: Uuid::new_v4(),
        }
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    pub fn text(&self, label: &str) -> &str {
        match self
            .fields
            .iter()
            .find(|f| f.label == label)
            .map(|f| &f.value)
        {
            Some(FieldValue::Text(s)) => s,
            _ => "",
        }
    }

    pub fn choice(&self, label: &str) -> Option<Uuid> {
        match self
            .fields
            .iter()
            .find(|f| f.label == label)
            .map(|f| &f.value)
        {
            Some(FieldValue::Choice { options, index }) => options.get(*index).and_then(|o| o.1),
            _ => None,
        }
    }

    pub fn choice_label(&self, label: &str) -> &str {
        match self
            .fields
            .iter()
            .find(|f| f.label == label)
            .map(|f| &f.value)
        {
            Some(FieldValue::Choice { options, index }) => {
                options.get(*index).map(|o| o.0.as_str()).unwrap_or("")
            }
            _ => "",
        }
    }

    fn edited(&mut self) {
        self.error = None;
        self.idempotency_key = Uuid::new_v4();
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> FormAction {
        let n = self.fields.len();
        match key.code {
            KeyCode::Esc => return FormAction::Cancel,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return FormAction::Cancel;
            }
            KeyCode::Enter => return FormAction::Submit,
            KeyCode::Tab | KeyCode::Down if n > 0 => self.focus = (self.focus + 1) % n,
            KeyCode::BackTab | KeyCode::Up if n > 0 => self.focus = (self.focus + n - 1) % n,
            KeyCode::Left | KeyCode::Right => {
                let step = if key.code == KeyCode::Left { -1 } else { 1 };
                if let Some(FieldValue::Choice { options, index }) =
                    self.fields.get_mut(self.focus).map(|f| &mut f.value)
                    && !options.is_empty()
                {
                    let len = options.len() as i32;
                    *index = (*index as i32 + step).rem_euclid(len) as usize;
                    self.edited();
                }
            }
            KeyCode::Backspace => {
                if let Some(FieldValue::Text(s)) =
                    self.fields.get_mut(self.focus).map(|f| &mut f.value)
                {
                    s.pop();
                    self.edited();
                }
            }
            KeyCode::Char(ch) => {
                if let Some(FieldValue::Text(s)) =
                    self.fields.get_mut(self.focus).map(|f| &mut f.value)
                {
                    s.push(ch);
                    self.edited();
                }
            }
            _ => {}
        }
        FormAction::None
    }
}

/// Parses a dollar amount like `12`, `12.5`, `$1,234.56` or `-3.10` into
/// integer cents. Rejects more than two decimal places.
pub fn parse_amount(input: &str) -> Result<i64, String> {
    let s = input.trim();
    let (neg, s) = match s.strip_prefix('-') {
        Some(rest) => (true, rest.trim_start()),
        None => (false, s),
    };
    let s: String = s
        .trim_start_matches('$')
        .chars()
        .filter(|c| *c != ',')
        .collect();
    let bad = || format!("amount must look like 12.34, got {input:?}");
    let (whole, frac) = match s.split_once('.') {
        Some((w, f)) => (w, f),
        None => (s.as_str(), ""),
    };
    if (whole.is_empty() && frac.is_empty())
        || frac.len() > 2
        || !whole.chars().all(|c| c.is_ascii_digit())
        || !frac.chars().all(|c| c.is_ascii_digit())
    {
        return Err(bad());
    }
    let whole: i64 = if whole.is_empty() {
        0
    } else {
        whole.parse().map_err(|_| bad())?
    };
    let frac: i64 = format!("{frac:0<2}").parse().map_err(|_| bad())?;
    let cents = whole
        .checked_mul(100)
        .and_then(|w| w.checked_add(frac))
        .ok_or_else(bad)?;
    Ok(if neg { -cents } else { cents })
}

/// Formats cents for an editable field: `1234.5` dollars → `1234.50`.
pub fn plain_amount(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(form: &mut Form, code: KeyCode) -> FormAction {
        form.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn type_str(form: &mut Form, s: &str) {
        for ch in s.chars() {
            press(form, KeyCode::Char(ch));
        }
    }

    fn sample() -> Form {
        let a = Uuid::new_v4();
        Form::new(
            "t",
            FormKind::OpenAccount,
            vec![
                Field::text("Name", ""),
                Field::choice(
                    "Pick",
                    vec![("none".into(), None), ("a".into(), Some(a))],
                    0,
                ),
            ],
        )
    }

    #[test]
    fn parses_amounts() {
        assert_eq!(parse_amount("12"), Ok(1200));
        assert_eq!(parse_amount("12.5"), Ok(1250));
        assert_eq!(parse_amount(".05"), Ok(5));
        assert_eq!(parse_amount("$1,234.56"), Ok(123_456));
        assert_eq!(parse_amount(" -3.10 "), Ok(-310));
        assert!(parse_amount("").is_err());
        assert!(parse_amount("1.234").is_err());
        assert!(parse_amount("abc").is_err());
        assert!(parse_amount("1.2.3").is_err());
        assert!(parse_amount("99999999999999999999").is_err());
    }

    #[test]
    fn plain_amount_round_trips() {
        for c in [0, 5, 1250, -310, 123_456] {
            assert_eq!(parse_amount(&plain_amount(c)), Ok(c));
        }
    }

    #[test]
    fn typing_navigation_and_choices() {
        let mut f = sample();
        type_str(&mut f, "Cassh");
        press(&mut f, KeyCode::Backspace);
        assert_eq!(f.text("Name"), "Cass");

        press(&mut f, KeyCode::Tab);
        assert_eq!(f.focus, 1);
        // Typing into a choice field does nothing.
        type_str(&mut f, "zz");
        assert_eq!(f.choice("Pick"), None);
        press(&mut f, KeyCode::Right);
        assert!(f.choice("Pick").is_some());
        press(&mut f, KeyCode::Right);
        assert_eq!(f.choice_label("Pick"), "none");
        press(&mut f, KeyCode::Left);
        assert_eq!(f.choice_label("Pick"), "a");

        press(&mut f, KeyCode::Tab);
        assert_eq!(f.focus, 0, "focus wraps");
        press(&mut f, KeyCode::BackTab);
        assert_eq!(f.focus, 1);

        assert_eq!(press(&mut f, KeyCode::Enter), FormAction::Submit);
        assert_eq!(press(&mut f, KeyCode::Esc), FormAction::Cancel);
    }

    #[test]
    fn idempotency_key_kept_on_retry_and_renewed_on_edit() {
        let mut f = sample();
        let k = f.idempotency_key;
        f.error = Some("network down".into());
        assert_eq!(press(&mut f, KeyCode::Enter), FormAction::Submit);
        assert_eq!(f.idempotency_key, k, "plain retry reuses the key");

        type_str(&mut f, "x");
        assert_ne!(f.idempotency_key, k, "an edit is a new write");
        assert_eq!(f.error, None);
    }

    #[test]
    fn empty_form_is_a_confirmation() {
        let mut f = Form::new(
            "Void?",
            FormKind::VoidTransaction {
                transaction_id: Uuid::new_v4(),
            },
            vec![],
        );
        assert_eq!(press(&mut f, KeyCode::Tab), FormAction::None);
        type_str(&mut f, "abc");
        assert_eq!(press(&mut f, KeyCode::Enter), FormAction::Submit);
    }
}
