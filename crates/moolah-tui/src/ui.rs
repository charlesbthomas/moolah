use ratatui::{
    Frame,
    layout::Rect,
    layout::{Constraint, Layout},
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{
        Block, Borders, Cell, Clear, List, ListItem, ListState, Paragraph, Row, Table, TableState,
        Tabs,
    },
};

use crate::app::{App, Pane, Tab};
use crate::form::Form;

pub fn draw(f: &mut Frame, app: &App) {
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(5),
        Constraint::Length(1),
    ])
    .areas(f.area());

    let tabs = Tabs::new(["Accounts", "Budget"])
        .select(match app.tab {
            Tab::Accounts => 0,
            Tab::Budget => 1,
        })
        .highlight_style(Style::new().fg(Color::Green).add_modifier(Modifier::BOLD))
        .block(Block::bordered().title(" moolah "));
    f.render_widget(tabs, header);

    match app.tab {
        Tab::Accounts => draw_accounts(f, app, body),
        Tab::Budget => draw_budget(f, app, body),
    }

    let help = match (&app.form, app.tab, app.pane) {
        (Some(f), _, _) if f.fields.is_empty() => "enter: confirm  esc: cancel",
        (Some(_), _, _) => "tab/↑↓: field  ←/→: choose  enter: save  esc: cancel",
        (None, Tab::Accounts, Pane::Accounts) => {
            "j/k: account  enter: register  a: add txn  n: new account  tab: budget  q: quit"
        }
        (None, Tab::Accounts, Pane::Register) => {
            "j/k: txn  c: categorize  x: void  a: add txn  esc: accounts  q: quit"
        }
        (None, Tab::Budget, _) => {
            "j/k: category  h/l: month  enter: assign  n: new category  tab: accounts  q: quit"
        }
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::raw(help).dark_gray(),
            Span::raw("   "),
            Span::raw(app.notice.as_deref().unwrap_or("")).green(),
            Span::raw(if app.notice.is_some() { "  " } else { "" }),
            Span::raw(app.status.as_str()).dark_gray(),
        ])),
        footer,
    );

    if let Some(form) = &app.form {
        draw_form(f, form);
    }
}

fn draw_form(f: &mut Frame, form: &Form) {
    let label_w = form
        .fields
        .iter()
        .map(|fl| fl.label.len())
        .max()
        .unwrap_or(0);
    let mut lines = Vec::new();
    if let Some(note) = &form.note {
        lines.push(Line::from(Span::raw(note.clone()).italic()));
        lines.push(Line::raw(""));
    }
    for (i, field) in form.fields.iter().enumerate() {
        let focused = i == form.focus;
        let marker = if focused { "› " } else { "  " };
        let mut value = field.display();
        if focused && matches!(field.value, crate::form::FieldValue::Text(_)) {
            value.push('▏');
        }
        let value_style = if focused {
            Style::new().fg(Color::Yellow)
        } else {
            Style::new()
        };
        lines.push(Line::from(vec![
            Span::raw(marker),
            Span::raw(format!("{:>label_w$}  ", field.label)).bold(),
            Span::styled(value, value_style),
        ]));
    }
    if form.fields.is_empty() {
        lines.push(Line::from("Press enter to confirm, esc to cancel."));
    }
    if let Some(err) = &form.error {
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::raw(err.clone()).red()));
    }

    let area = centered(f.area(), 64, lines.len() as u16 + 2);
    f.render_widget(Clear, area);
    f.render_widget(
        Paragraph::new(lines)
            .wrap(ratatui::widgets::Wrap { trim: false })
            .block(
                Block::bordered()
                    .title(form.title.clone())
                    .border_style(Style::new().fg(Color::Yellow)),
            ),
        area,
    );
}

fn centered(outer: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(outer.width);
    let h = height.min(outer.height);
    Rect {
        x: outer.x + (outer.width - w) / 2,
        y: outer.y + (outer.height - h) / 2,
        width: w,
        height: h,
    }
}

fn draw_accounts(f: &mut Frame, app: &App, area: ratatui::layout::Rect) {
    let [left, right] =
        Layout::horizontal([Constraint::Length(34), Constraint::Min(30)]).areas(area);

    let items: Vec<ListItem> = app
        .accounts
        .iter()
        .map(|a| {
            ListItem::new(Line::from(vec![
                Span::raw(format!("{:<18}", truncate(&a.name, 18))),
                money_span(a.balance_cents, 13),
            ]))
        })
        .collect();
    let mut state = ListState::default().with_selected(Some(app.selected));
    f.render_stateful_widget(
        List::new(items)
            .block(Block::bordered().title(" Accounts "))
            .highlight_style(if app.pane == Pane::Accounts {
                Style::new().reversed()
            } else {
                Style::new().bold()
            }),
        left,
        &mut state,
    );

    let title = app
        .accounts
        .get(app.selected)
        .map(|a| format!(" {} ", a.name))
        .unwrap_or_else(|| " Register ".into());
    let rows = app.register.iter().map(|t| {
        let style = if t.voided {
            Style::new().dark_gray().crossed_out()
        } else {
            Style::new()
        };
        Row::new(vec![
            Cell::from(t.date.clone()),
            Cell::from(t.payee.clone()),
            Cell::from(t.category_name.clone().unwrap_or_else(|| "—".into())),
            Cell::from(money_span(t.amount_cents, 12)),
        ])
        .style(style)
    });
    let table = Table::new(
        rows,
        [
            Constraint::Length(10),
            Constraint::Min(14),
            Constraint::Length(14),
            Constraint::Length(12),
        ],
    )
    .header(Row::new(["Date", "Payee", "Category", "Amount"]).bold())
    .block(Block::new().borders(Borders::ALL).title(title))
    .row_highlight_style(Style::new().reversed());
    let mut state = TableState::default();
    if app.pane == Pane::Register {
        state.select(Some(app.register_selected));
    }
    f.render_stateful_widget(table, right, &mut state);
}

fn draw_budget(f: &mut Frame, app: &App, area: ratatui::layout::Rect) {
    let Some(view) = &app.budget else {
        f.render_widget(Paragraph::new("loading…").block(Block::bordered()), area);
        return;
    };

    let [top, table_area] =
        Layout::vertical([Constraint::Length(3), Constraint::Min(3)]).areas(area);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::raw("Ready to Assign  "),
            money_span(view.ready_to_assign_cents, 0).bold(),
        ]))
        .block(Block::bordered().title(format!(" {} ", app.month_key()))),
        top,
    );

    let mut rows = Vec::new();
    let mut selected_row = None;
    let mut last_group: Option<&str> = None;
    for (i, c) in view.categories.iter().enumerate() {
        if last_group != Some(c.group.as_str()) {
            rows.push(Row::new(vec![Cell::from(c.group.clone())]).bold().cyan());
            last_group = Some(&c.group);
        }
        let avail_style = if c.available_cents < 0 {
            Style::new().red()
        } else if c.available_cents > 0 {
            Style::new().green()
        } else {
            Style::new().dark_gray()
        };
        if i == app.budget_selected {
            selected_row = Some(rows.len());
        }
        rows.push(Row::new(vec![
            Cell::from(format!("  {}", c.name)),
            Cell::from(money_span(c.assigned_cents, 12)),
            Cell::from(money_span(c.activity_cents, 12)),
            Cell::from(Span::styled(
                format!("{:>12}", money(c.available_cents)),
                avail_style,
            )),
        ]));
    }

    let table = Table::new(
        rows,
        [
            Constraint::Min(20),
            Constraint::Length(12),
            Constraint::Length(12),
            Constraint::Length(12),
        ],
    )
    .header(Row::new(["Category", "    Assigned", "    Activity", "   Available"]).bold())
    .block(Block::bordered().title(" Budget "))
    .row_highlight_style(Style::new().reversed());
    let mut state = TableState::default().with_selected(selected_row);
    f.render_stateful_widget(table, table_area, &mut state);
}

fn money_span(cents: i64, width: usize) -> Span<'static> {
    let text = format!("{:>width$}", money(cents));
    if cents < 0 {
        Span::raw(text).red()
    } else {
        Span::raw(text)
    }
}

/// Formats integer cents as `$1,234.56` / `-$12.30`.
pub fn money(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    let dollars = (abs / 100).to_string();
    let mut grouped = String::new();
    for (i, ch) in dollars.chars().enumerate() {
        if i > 0 && (dollars.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    format!("{sign}${grouped}.{:02}", abs % 100)
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max - 1).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::money;

    #[test]
    fn formats_money() {
        assert_eq!(money(0), "$0.00");
        assert_eq!(money(5), "$0.05");
        assert_eq!(money(-12_345), "-$123.45");
        assert_eq!(money(123_456_789), "$1,234,567.89");
    }
}
