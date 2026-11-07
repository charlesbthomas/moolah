use moolah_api::{AccountSummary, BudgetMonthView, TransactionRow};
use moolah_client::MoolahClient;
use tokio::runtime::Runtime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Accounts,
    Budget,
}

pub struct App {
    client: MoolahClient,
    rt: Runtime,
    pub tab: Tab,
    pub accounts: Vec<AccountSummary>,
    pub selected: usize,
    pub register: Vec<TransactionRow>,
    pub budget: Option<BudgetMonthView>,
    pub month: (i32, u8),
    pub seq: i64,
    pub status: String,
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
            register: Vec::new(),
            budget: None,
            month: (today.year(), today.month() as u8),
            seq: 0,
            status: String::new(),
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
        if self.tab != Tab::Accounts || self.accounts.is_empty() {
            return;
        }
        let max = self.accounts.len() as i32 - 1;
        self.selected = (self.selected as i32 + delta).clamp(0, max) as usize;
        self.load_register();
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
        self.load_register();
        self.load_budget();
    }

    fn load_register(&mut self) {
        let Some(account) = self.accounts.get(self.selected) else {
            self.register.clear();
            return;
        };
        match self.rt.block_on(self.client.register(account.id)) {
            Ok((_, rows)) => self.register = rows,
            Err(e) => self.status = format!("error: {e}"),
        }
    }

    fn load_budget(&mut self) {
        let month = self.month_key();
        match self.rt.block_on(self.client.budget_month(&month)) {
            Ok((_, view)) => self.budget = Some(view),
            Err(e) => self.status = format!("error: {e}"),
        }
    }
}
