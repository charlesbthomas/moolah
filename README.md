# moolah

Envelope budgeting with an append-only core. Rust + SQLite.

All state lives on the server. Every client — the terminal UI today, web and
mobile later — is a stateless view over the same HTTP API.

```
            ┌──────────────┐   ┌──────────────┐   ┌──────────────┐
            │  moolah-tui  │   │  web (later) │   │mobile (later)│
            └──────┬───────┘   └──────┬───────┘   └──────┬───────┘
                   │   moolah-client / moolah-api types  │
                   └──────────────────┬──────────────────┘
                                      │ HTTP + SSE  (/v1)
                         ┌────────────▼────────────┐
                         │      moolah-server      │
                         │  auth → TenantManager   │
                         └─────┬──────────────┬────┘
                               │              │
                  ┌────────────▼───┐   ┌──────▼───────────────────┐
                  │ moolah-control │   │       moolah-core        │
                  │  control.db    │   │ tenant-<customer>.db × N │
                  │ customers,     │   │ events (append-only)     │
                  │ tokens, tenant │   │ + disposable projections │
                  │ registry, audit│   └──────────────────────────┘
                  └────────────────┘
```

## Crates

| Crate | What it is |
|---|---|
| `moolah-api` | Wire types shared by server and every client: `Command`, `Query`, responses, `EventRecord`, `StreamMessage`, `ApiError`. The contract is compiled once. |
| `moolah-core` | The engine for one tenant. Knows nothing about HTTP, auth or other tenants. |
| `moolah-control` | Control plane: customers, hashed API tokens, tenant registry, append-only audit log. |
| `moolah-server` | axum server. Resolves bearer token → customer → tenant DB, runs commands/queries, streams invalidations. |
| `moolah-client` | Typed async client. The TUI uses it; future Rust/FFI clients can too. |
| `moolah-tui` | `moolah` binary — ratatui terminal client. |

## Design

**Append-only events.** Each tenant database has an `events` table that is
the source of truth. `BEFORE UPDATE` / `BEFORE DELETE` triggers abort any
attempt to change it. Edits are new events (`transaction_categorized`,
`transaction_voided`, ...). Each command appends exactly one event and updates
the projections in the same SQLite transaction, so they cannot drift.

**Projections are disposable.** `accounts`, `categories`, `transactions` and
`allocations` are derived tables. `Tenant::rebuild_projections()` wipes and
replays them; a test asserts replay reproduces live state exactly.

**Idempotent commands.** Every `CommandEnvelope` carries a client-generated
`idempotency_key` (unique in the log). Retrying returns the original result
with `duplicate: true` — this is what will make an offline command queue on
mobile safe.

**Database per customer.** The control plane maps each customer to their own
`tenant-<id>.db`. One mutex per tenant gives one serialized writer per
customer, while different customers write in parallel. `TenantManager` keeps a
bounded set open and evicts the least-recently-used idle handle. Opening a
tenant runs any pending migrations (lazy per-tenant migration).

**Provisioning order** is registry row (`provisioning`) → tenant DB → `active`,
so a crash never leaves a half-made tenant marked usable.

**Money** is always `i64` cents. Dates are `YYYY-MM-DD`; budget months `YYYY-MM`.

**Event versioning.** Every event row stores `type` and `version`.
`Event::decode` is where upcasters go when a payload shape changes.

**Snapshots.** `Tenant::snapshot_to()` uses `VACUUM INTO` for a consistent copy
of a live database — the building block for backups and future cloud saves.

## API (`/v1`)

All routes except health need `Authorization: Bearer <token>`.

| Method | Path | Body / params | Returns |
|---|---|---|---|
| GET | `/v1/health` | | `ok` |
| POST | `/v1/commands` | `CommandEnvelope` | `CommandResponse` |
| POST | `/v1/queries` | `Query` | `QueryResponse` (includes `seq`) |
| GET | `/v1/events` | `?after=<seq>&limit=<n>` | `[EventRecord]` |
| GET | `/v1/events/stream` | | SSE: `invalidate` (`StreamMessage`) or `resync` |

Queries are screen-shaped (`accounts`, `account_register`, `categories`,
`budget_month`) so each screen is one round trip. Clients re-query when the
stream says something they show was affected.

## Running it

```sh
# 1. Create a customer (with sample data) and grab the token it prints
cargo run -p moolah-server -- create-customer --name "Me" --demo

# 2. Start the server (binds 127.0.0.1:7878, data in ./data)
cargo run -p moolah-server -- serve

# 3. In another terminal
export MOOLAH_TOKEN=mlh_...
cargo run -p moolah-tui
```

TUI keys (the footer always shows the ones that apply):

| Where | Keys |
|---|---|
| Everywhere | `tab` switch Accounts/Budget · `j/k` move · `r` refresh · `q` quit |
| Accounts | `enter`/`l` into the register · `esc`/`h` back · `a` add transaction · `n` open account |
| Register | `c` categorize · `x` void (asks to confirm) |
| Budget | `h/l` change month · `enter`/`a` assign funds · `n` new category |
| In a form | `tab`/`↑↓` next field · `←/→` cycle a choice · `enter` save · `esc` cancel |

If a save fails (say the server is unreachable) the form stays open with the
error; pressing `enter` again retries with the same idempotency key, so it can
never record the write twice. Editing any field starts a fresh key. The TUI
live-updates when another client writes.

Try it from another terminal while the TUI is open:

```sh
curl -s localhost:7878/v1/commands -H "Authorization: Bearer $MOOLAH_TOKEN" \
  -H 'content-type: application/json' \
  -d '{"idempotency_key":"'$(uuidgen)'","command":{"type":"open_account","name":"Cash","kind":"cash"}}'
```

## Development

```sh
cargo test --workspace          # engine, control plane, end-to-end HTTP tests
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

`crates/moolah-server/tests/end_to_end.rs` boots the real server on an
ephemeral port and drives it through `moolah-client`; treat it as the
conformance suite for future clients.

## Security notes

- The server binds to loopback by default. Put it behind TLS or Tailscale
  before exposing it.
- API tokens are 256-bit random values; only their SHA-256 hashes are stored.
  Tokens are revocable and every issue/revoke is in the audit log.
- Bank-aggregator credentials (later) belong in the control plane, encrypted,
  never in a tenant's event log — events can't be deleted.

## Roadmap

- [x] Write commands in the TUI (add, categorize, void, assign, new account/category)
- [ ] CSV/OFX importer behind a `fetchTransactions(account, since)` adapter trait
- [ ] SimpleFIN / Teller sync adapter run by a background task
- [ ] Payee rules for auto-categorization
- [ ] Encrypted snapshot backups (cloud saves) + `restore` command
- [ ] Token management CLI (issue / revoke per device)
- [ ] Web client, then mobile
