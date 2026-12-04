use moolah_api::{AccountKind, AccountSummary, BudgetMonthView, Category, Command, TransactionRow};
use moolah_client::MoolahClient;
use tokio::runtime::Runtime;

use crate::form::{Field, Form, FormKind, parse_amount, plain_amount};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Accounts,
    Budget,
}

/// Which pane of the Accounts tab has the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Accounts,
    Register,
}

const ACCOUNT_KINDS: [AccountKind; 4] = [
    AccountKind::Checking,
    AccountKind::Savings,
    AccountKind::CreditCard,
    AccountKind::Cash,
];

pub struct App {
    client: MoolahClient,
    rt: Runtime,
    pub tab: Tab,
    pub accounts: Vec<AccountSummary>,
    pub selected: usize,
    pub pane: Pane,
    pub register: Vec<TransactionRow>,
    pub register_selected: usize,
    pub budget: Option<BudgetMonthView>,
    pub budget_selected: usize,
    pub categories: Vec<Category>,
    /// The open modal form, if any. While set it receives every key.
    pub form: Option<Form>,
    pub month: (i32, u8),
    pub seq: i64,
    pub status: String,
    /// Result of the last write, shown until the next key press so a live
    /// refresh's "synced" status doesn't hide it.
    pub notice: Option<String>,
}

impl App {
    pub fn new(client: MoolahClient, rt: Runtime) -> Self {
        let today = time::OffsetDateTime::now_local()
            .unwrap_or_else(|_| time::OffsetDateTime::now_utc())
            .date();
        Self {
            client,
            rt,
            tab: Tab::Accounts,
            accounts: Vec::new(),
            selected: 0,
            pane: Pane::Accounts,
            register: Vec::new(),
            register_selected: 0,
            budget: None,
            budget_selected: 0,
            categories: Vec::new(),
            form: None,
            month: (today.year(), today.month() as u8),
            seq: 0,
            status: String::new(),
            notice: None,
        }
    }

    pub fn month_key(&self) -> String {
        format!("{:04}-{:02}", self.month.0, self.month.1)
    }

    pub fn toggle_tab(&mut self) {
        self.tab = match self.tab {
            Tab::Accounts => Tab::Budget,
            Tab::Budget => Tab::Accounts,
        };
    }

    pub fn move_selection(&mut self, delta: i32) {
        match (self.tab, self.pane) {
            (Tab::Accounts, Pane::Accounts) => {
                if self.accounts.is_empty() {
                    return;
                }
                let before = self.selected;
                self.selected = step(self.selected, delta, self.accounts.len());
                if self.selected != before {
                    self.register_selected = 0;
                    self.load_register();
                }
            }
            (Tab::Accounts, Pane::Register) => {
                self.register_selected = step(self.register_selected, delta, self.register.len());
            }
            (Tab::Budget, _) => {
                let len = self.budget.as_ref().map_or(0, |b| b.categories.len());
                self.budget_selected = step(self.budget_selected, delta, len);
            }
        }
    }

    pub fn focus_register(&mut self) {
        if self.tab == Tab::Accounts && !self.register.is_empty() {
            self.pane = Pane::Register;
        }
    }

    pub fn focus_accounts(&mut self) {
        self.pane = Pane::Accounts;
    }

    pub fn selected_transaction(&self) -> Option<&TransactionRow> {
        if self.tab == Tab::Accounts && self.pane == Pane::Register {
            self.register.get(self.register_selected)
        } else {
            None
        }
    }

    pub fn selected_budget_category(&self) -> Option<&moolah_api::CategoryBudget> {
        self.budget
            .as_ref()
            .and_then(|b| b.categories.get(self.budget_selected))
    }

    // -- forms -------------------------------------------------------------

    fn category_options(&self) -> Vec<(String, Option<uuid::Uuid>)> {
        std::iter::once(("Uncategorized".to_string(), None))
            .chain(
                self.categories
                    .iter()
                    .map(|c| (format!("{}: {}", c.group, c.name), Some(c.id))),
            )
            .collect()
    }

    fn category_index(&self, id: Option<uuid::Uuid>) -> usize {
        id.and_then(|id| self.categories.iter().position(|c| c.id == id))
            .map_or(0, |i| i + 1)
    }

    pub fn open_add_transaction(&mut self) {
        let Some(account) = self.accounts.get(self.selected) else {
            self.status = "open an account first (n)".into();
            return;
        };
        let today = time::OffsetDateTime::now_local()
            .unwrap_or_else(|_| time::OffsetDateTime::now_utc())
            .date();
        let form = Form::new(
            format!(" New transaction in {} ", account.name),
            FormKind::RecordTransaction {
                account_id: account.id,
            },
            vec![
                Field::text(
                    "Date",
                    format!(
                        "{:04}-{:02}-{:02}",
                        today.year(),
                        today.month() as u8,
                        today.day()
                    ),
                ),
                Field::text("Payee", ""),
                Field::text("Amount", ""),
                Field::choice(
                    "Direction",
                    vec![("Outflow".into(), None), ("Inflow".into(), None)],
                    0,
                ),
                Field::choice("Category", self.category_options(), 0),
                Field::text("Memo", ""),
            ],
        );
        self.form = Some(Form { focus: 1, ..form });
    }

    pub fn open_new_account(&mut self) {
        let kinds = ACCOUNT_KINDS
            .iter()
            .map(|k| (k.as_str().to_string(), None))
            .collect();
        self.form = Some(Form::new(
            " Open account ",
            FormKind::OpenAccount,
            vec![Field::text("Name", ""), Field::choice("Kind", kinds, 0)],
        ));
    }

    pub fn open_new_category(&mut self) {
        let group = self
            .selected_budget_category()
            .map(|c| c.group.clone())
            .unwrap_or_default();
        self.form = Some(Form::new(
            " New category ",
            FormKind::CreateCategory,
            vec![Field::text("Name", ""), Field::text("Group", group)],
        ));
    }

    pub fn open_categorize(&mut self) {
        let Some(t) = self.selected_transaction().cloned() else {
            self.status = "pick a transaction first (enter, then j/k)".into();
            return;
        };
        if t.voided {
            self.status = "that transaction is voided".into();
            return;
        }
        let form = Form::new(
            " Categorize ",
            FormKind::CategorizeTransaction {
                transaction_id: t.id,
            },
            vec![Field::choice(
                "Category",
                self.category_options(),
                self.category_index(t.category_id),
            )],
        )
        .with_note(describe(&t));
        self.form = Some(form);
    }

    pub fn open_void(&mut self) {
        let Some(t) = self.selected_transaction().cloned() else {
            self.status = "pick a transaction first (enter, then j/k)".into();
            return;
        };
        if t.voided {
            self.status = "that transaction is already voided".into();
            return;
        }
        self.form = Some(
            Form::new(
                " Void transaction? ",
                FormKind::VoidTransaction {
                    transaction_id: t.id,
                },
                vec![],
            )
            .with_note(describe(&t)),
        );
    }

    pub fn open_assign(&mut self) {
        let Some(c) = self.selected_budget_category().cloned() else {
            self.status = "no category selected (n to create one)".into();
            return;
        };
        let month = self.month_key();
        self.form = Some(
            Form::new(
                format!(" Assign to {} for {month} ", c.name),
                FormKind::AssignFunds {
                    category_id: c.id,
                    month,
                },
                vec![Field::text("Amount", plain_amount(c.assigned_cents))],
            )
            .with_note("Sets the month's assigned amount (does not add to it)."),
        );
    }

    /// Sends the open form's command. On failure the form stays open with the
    /// error shown; pressing enter again retries under the same idempotency key.
    pub fn submit_form(&mut self) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        let command = match build_command(form) {
            Ok(c) => c,
            Err(e) => {
                form.error = Some(e);
                return;
            }
        };
        let key = form.idempotency_key;
        match self.rt.block_on(self.client.execute_with_key(key, command)) {
            Ok(_) => {
                let title = form.title.trim().to_string();
                self.form = None;
                self.refresh();
                self.notice = Some(format!("{title}: saved"));
            }
            Err(e) => form.error = Some(e.to_string()),
        }
    }

    pub fn cancel_form(&mut self) {
        self.form = None;
    }

    pub fn shift_month(&mut self, delta: i32) {
        if self.tab != Tab::Budget {
            return;
        }
        let idx = self.month.0 * 12 + (self.month.1 as i32 - 1) + delta;
        self.month = (idx.div_euclid(12), (idx.rem_euclid(12) + 1) as u8);
        self.load_budget();
    }

    /// Re-runs every query on screen. Cheap because queries are screen-shaped.
    pub fn refresh(&mut self) {
        match self.rt.block_on(self.client.accounts()) {
            Ok((seq, accounts)) => {
                self.seq = seq;
                self.accounts = accounts;
                self.selected = self.selected.min(self.accounts.len().saturating_sub(1));
                self.status = format!("synced at seq {seq}");
            }
            Err(e) => self.status = format!("error: {e}"),
        }
        match self.rt.block_on(self.client.categories()) {
            Ok((_, cats)) => self.categories = cats,
            Err(e) => self.status = format!("error: {e}"),
        }
        self.load_register();
        self.load_budget();
    }

    fn load_register(&mut self) {
        let Some(account) = self.accounts.get(self.selected) else {
            self.register.clear();
            return;
        };
        match self.rt.block_on(self.client.register(account.id)) {
            Ok((_, rows)) => {
                self.register = rows;
                self.register_selected = self
                    .register_selected
                    .min(self.register.len().saturating_sub(1));
                if self.register.is_empty() {
                    self.pane = Pane::Accounts;
                }
            }
            Err(e) => self.status = format!("error: {e}"),
        }
    }

    fn load_budget(&mut self) {
        let month = self.month_key();
        match self.rt.block_on(self.client.budget_month(&month)) {
            Ok((_, view)) => {
                self.budget_selected = self
                    .budget_selected
                    .min(view.categories.len().saturating_sub(1));
                self.budget = Some(view);
            }
            Err(e) => self.status = format!("error: {e}"),
        }
    }
}

fn step(current: usize, delta: i32, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    (current as i32 + delta).clamp(0, len as i32 - 1) as usize
}

fn describe(t: &TransactionRow) -> String {
    format!(
        "{}  {}  {}",
        t.date,
        t.payee,
        crate::ui::money(t.amount_cents)
    )
}

fn required(form: &Form, label: &str) -> Result<String, String> {
    let v = form.text(label).trim();
    if v.is_empty() {
        Err(format!("{label} is required"))
    } else {
        Ok(v.to_string())
    }
}

/// Turns a filled-in form into the command it stands for. Validation that
/// needs no server (required fields, amount syntax) happens here; the server
/// still has the final say on dates, months and ids.
pub fn build_command(form: &Form) -> Result<Command, String> {
    Ok(match &form.kind {
        FormKind::OpenAccount => Command::OpenAccount {
            name: required(form, "Name")?,
            kind: AccountKind::parse(form.choice_label("Kind")).ok_or("pick an account kind")?,
        },
        FormKind::CreateCategory => Command::CreateCategory {
            name: required(form, "Name")?,
            group: required(form, "Group")?,
        },
        FormKind::RecordTransaction { account_id } => {
            let date = required(form, "Date")?;
            let payee = required(form, "Payee")?;
            let amount = parse_amount(&required(form, "Amount")?)?;
            if amount < 0 {
                return Err("enter a positive amount and pick Outflow or Inflow".into());
            }
            let memo = form.text("Memo").trim();
            Command::RecordTransaction {
                account_id: *account_id,
                date,
                payee,
                amount_cents: if form.choice_label("Direction") == "Inflow" {
                    amount
                } else {
                    -amount
                },
                memo: (!memo.is_empty()).then(|| memo.to_string()),
                category_id: form.choice("Category"),
            }
        }
        FormKind::CategorizeTransaction { transaction_id } => Command::CategorizeTransaction {
            transaction_id: *transaction_id,
            category_id: form.choice("Category"),
        },
        FormKind::VoidTransaction { transaction_id } => Command::VoidTransaction {
            transaction_id: *transaction_id,
        },
        FormKind::AssignFunds { category_id, month } => Command::AssignFunds {
            category_id: *category_id,
            month: month.clone(),
            amount_cents: parse_amount(&required(form, "Amount")?)?,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn set_text(form: &mut Form, label: &str, value: &str) {
        let f = form.fields.iter_mut().find(|f| f.label == label).unwrap();
        f.value = crate::form::FieldValue::Text(value.into());
    }

    fn set_choice(form: &mut Form, label: &str, i: usize) {
        let f = form.fields.iter_mut().find(|f| f.label == label).unwrap();
        if let crate::form::FieldValue::Choice { index, .. } = &mut f.value {
            *index = i;
        }
    }

    fn txn_form(account_id: Uuid, cat: Uuid) -> Form {
        Form::new(
            "t",
            FormKind::RecordTransaction { account_id },
            vec![
                Field::text("Date", "2026-12-04"),
                Field::text("Payee", ""),
                Field::text("Amount", ""),
                Field::choice(
                    "Direction",
                    vec![("Outflow".into(), None), ("Inflow".into(), None)],
                    0,
                ),
                Field::choice(
                    "Category",
                    vec![("Uncategorized".into(), None), ("Food".into(), Some(cat))],
                    0,
                ),
                Field::text("Memo", ""),
            ],
        )
    }

    #[test]
    fn transaction_outflow_is_negative_and_memo_optional() {
        let (acct, cat) = (Uuid::new_v4(), Uuid::new_v4());
        let mut f = txn_form(acct, cat);
        assert_eq!(build_command(&f), Err("Payee is required".into()));

        set_text(&mut f, "Payee", " Grocer ");
        set_text(&mut f, "Amount", "42.10");
        set_choice(&mut f, "Category", 1);
        assert_eq!(
            build_command(&f),
            Ok(Command::RecordTransaction {
                account_id: acct,
                date: "2026-12-04".into(),
                payee: "Grocer".into(),
                amount_cents: -4210,
                memo: None,
                category_id: Some(cat),
            })
        );

        set_choice(&mut f, "Direction", 1);
        set_text(&mut f, "Memo", "paycheck");
        match build_command(&f).unwrap() {
            Command::RecordTransaction {
                amount_cents, memo, ..
            } => {
                assert_eq!(amount_cents, 4210);
                assert_eq!(memo.as_deref(), Some("paycheck"));
            }
            other => panic!("{other:?}"),
        }

        set_text(&mut f, "Amount", "-5");
        assert!(build_command(&f).is_err(), "sign comes from Direction");
    }

    #[test]
    fn open_account_maps_kind() {
        let mut f = Form::new(
            "a",
            FormKind::OpenAccount,
            vec![
                Field::text("Name", "Visa"),
                Field::choice(
                    "Kind",
                    ACCOUNT_KINDS
                        .iter()
                        .map(|k| (k.as_str().to_string(), None))
                        .collect(),
                    0,
                ),
            ],
        );
        set_choice(&mut f, "Kind", 2);
        assert_eq!(
            build_command(&f),
            Ok(Command::OpenAccount {
                name: "Visa".into(),
                kind: AccountKind::CreditCard,
            })
        );
    }

    #[test]
    fn assign_parses_amount() {
        let cat = Uuid::new_v4();
        let mut f = Form::new(
            "x",
            FormKind::AssignFunds {
                category_id: cat,
                month: "2026-12".into(),
            },
            vec![Field::text("Amount", "")],
        );
        assert!(build_command(&f).is_err());
        set_text(&mut f, "Amount", "$1,200");
        assert_eq!(
            build_command(&f),
            Ok(Command::AssignFunds {
                category_id: cat,
                month: "2026-12".into(),
                amount_cents: 120_000,
            })
        );
    }

    #[test]
    fn step_clamps() {
        assert_eq!(step(0, -1, 3), 0);
        assert_eq!(step(2, 1, 3), 2);
        assert_eq!(step(1, 1, 3), 2);
        assert_eq!(step(5, 1, 0), 0);
    }
}
