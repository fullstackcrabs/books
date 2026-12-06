# Books

Multi-workspace double-entry accounting built with **Laravel for Rust**, **Inertia React**, **Vite Plus**, **Tailwind CSS**, and **PostgreSQL** (with strict Row-Level Security).

<p align="center">
  <img src="docs/assets/banner.png" alt="Books Workspace Overview" width="100%" />
</p>

## What's Included

- **Multi-workspace tenancy** (`/w/{slug}/...`) with strict PostgreSQL RLS and five roles (`owner`, `admin`, `accountant`, `bookkeeper`, `viewer`)
- **Chart of Accounts & BIR metadata** with industry presets, CSV import, and category mappings
- **Exact decimal-string ledger** (`NUMERIC(20,8)` / BigInt minor units): Pay In, Pay Out, Transfer, Journal Entry, Draft/Post, Amend, Void, and multi-currency FX
- **Bank reconciliation & period close** with CSV statement import, side-by-side matching, ignore/restore, finalize/reopen, and timezone-aware period locks
- **Core financial reports** (Trial Balance, Profit & Loss, Balance Sheet, General Ledger, Cash Flow) with CSV export and print view
- **Tax export, webhooks & realtime**: `buwiz-forms` BIR tax summary export, scoped `tax:read` API tokens, signed outbound webhooks with delivery log & replay, and private Reverb realtime updates

---

## Getting Started (Development)

### Prerequisites

- **Rust** `1.99+` (edition 2024)
- **Node.js** `24+` (or `22.18+`) with `npm`
- **PostgreSQL** `18`

### 1. Install dependencies & configure `.env`

```bash
git clone https://github.com/fullstackcrabs/books.git
cd books

cp .env.example .env
npm ci
```

Update `DATABASE_URL` (and `ADMIN_DATABASE_URL`, which can match `DATABASE_URL` in local development) in `.env` to point to your local PostgreSQL database.

### 2. Generate app key & run migrations

```bash
cargo run -- key:generate
cargo run -- migrate
```

### 3. Start the development stack

```bash
npm run dev
```

This runs three processes concurrently:
- **App server** (`cargo run`) at `http://localhost:8000`
- **Queue worker** (`cargo run -- queue:work`)
- **Vite Plus dev server** (`vp dev`)

To enable live WebSocket updates locally, set `REVERB_APP_ID`, `REVERB_APP_KEY`, and `REVERB_APP_SECRET` in `.env` and start Reverb in a second terminal:

```bash
cargo run -- reverb:start
```

### Verification

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test

npm run types:check
npm run check
npm run build
```

---

## Deploying to Production

### 1. Build assets & release binary

Set your production `VITE_REVERB_*` variables before building so the browser client bundles the production WebSocket host/port/scheme:

```bash
npm ci
VITE_REVERB_APP_KEY="$REVERB_APP_KEY" \
VITE_REVERB_HOST="ws.example.com" \
VITE_REVERB_PORT="443" \
VITE_REVERB_SCHEME="https" \
npm run build

cargo build --release
```

> If you enable Inertia SSR (`INERTIA_SSR=true`), run `npm run build:ssr` and run `npm run ssr` (`node bootstrap/ssr/app.js`) alongside the app binary.

### 2. Configure PostgreSQL with strict RLS

Migrations create the `app_runtime` role (`NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS`) and enable `FORCE ROW LEVEL SECURITY` on all tenant tables.

1. Run migrations once per deploy using a privileged migration role:

```bash
DATABASE_URL="postgres://<migrator>:<password>@<host>:5432/books" \
./target/release/books migrate --force
```

2. Create a dedicated **non-owner** login role for runtime traffic that inherits `app_runtime` (without `BYPASSRLS`):

```sql
CREATE ROLE books_app LOGIN PASSWORD '<strong-password>' NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS;
GRANT app_runtime TO books_app;
```

3. Point `DATABASE_URL` at `books_app` so every workspace query is enforced by PostgreSQL RLS, and point `ADMIN_DATABASE_URL` at a dedicated privileged role used only for explicit context-free paths (auth lookups, workspace creation, invitation token checks).

### 3. Production environment variables

Generate a dedicated production key (`./target/release/books key:generate --show`) and configure:

| Variable | Value |
| --- | --- |
| `APP_ENV` | `production` |
| `APP_DEBUG` | `false` |
| `APP_KEY` | Unique production key from `key:generate --show` |
| `APP_URL` | `https://books.example.com` |
| `DB_CONNECTION` | `postgres` |
| `DATABASE_URL` | Non-owner `books_app` (`app_runtime`) connection string |
| `ADMIN_DATABASE_URL` | Privileged connection string for context-free admin paths |
| `SESSION_DRIVER` | `database` |
| `CACHE_STORE` | `database` |
| `QUEUE_CONNECTION` | `database` |
| `BROADCAST_CONNECTION` | `reverb` |
| `REVERB_APP_ID`, `REVERB_APP_KEY`, `REVERB_APP_SECRET` | Production Reverb credentials |
| `REVERB_HOST`, `REVERB_PORT`, `REVERB_SCHEME` | Public WebSocket endpoint (`443` / `https` behind TLS) |
| `MAIL_MAILER`, `MAIL_FROM_ADDRESS`, `RESEND_API_KEY` | Transactional email (Email OTP & workspace invitations) |

### 4. Run the processes

Run under a process supervisor (systemd, Docker/Compose, or your PaaS) with `public/build/` deployed alongside the binary:

```bash
# HTTP server (listens on :8000 by default)
./target/release/books

# Background queue worker (webhooks, AI reads, broadcasts, mail)
./target/release/books queue:work --queue webhooks,ai,default

# Realtime WebSocket server (or use a managed Reverb service)
./target/release/books reverb:start
```

### 5. Reverse proxy & TLS

Place a TLS-terminating reverse proxy (Caddy, Nginx, or a cloud load balancer) in front of the app:
- Forward HTTPS traffic for `APP_URL` to the app server (`127.0.0.1:8000`) with `X-Forwarded-For` and `X-Forwarded-Proto: https`.
- Proxy WebSocket upgrade requests (`Upgrade` / `Connection` headers) for `REVERB_HOST` to Reverb (`127.0.0.1:8080`).

## License

MIT — see [LICENSE.md](LICENSE.md).
