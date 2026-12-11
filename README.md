<div align="center" width="100%">
    <img src="./apps/web/public/icon.svg" width="128" alt="Ferrum Logo" />
</div>

# Ferrum

Ferrum is an open-source, self-hosted **Omnichannel Customer Support & Engagement Engine** inspired by [Chatwoot](https://github.com/chatwoot/chatwoot), rewritten from scratch in **Rust (Axum)**, **PostgreSQL**, and **React 19**.

<a target="_blank" href="https://github.com/smelt-labs/ferrum"><img src="https://img.shields.io/github/stars/smelt-labs/ferrum?style=flat" alt="GitHub Stars" /></a> <a target="_blank" href="https://github.com/smelt-labs/ferrum"><img src="https://img.shields.io/badge/rust-axum-orange?logo=rust" alt="Rust + Axum" /></a> <a target="_blank" href="https://github.com/smelt-labs/ferrum"><img src="https://img.shields.io/badge/database-PostgreSQL-336791?logo=postgresql" alt="PostgreSQL" /></a> <a target="_blank" href="https://github.com/smelt-labs/ferrum"><img src="https://img.shields.io/badge/frontend-react%2019-61dafb?logo=react" alt="React 19" /></a> <a target="_blank" href="https://github.com/smelt-labs/ferrum"><img src="https://img.shields.io/badge/license-MIT-green" alt="License MIT" /></a>

## ⭐ Features

- **Omnichannel Agent Inbox**: 3-pane React dashboard with open/resolved/pending filters, private notes, assignments, labels, and canned responses
- **Live Chat Widget (`/widget`)**: Real-time customer chat widget via `/api/v1/widget/*` & WebSockets (`/ws`, `/cable`)
- **Public & API Channels**: Support for Web Widget and API Channels (`/public/api/v1/inboxes/*`)
- **Automation, Macros & Agent Bots**: Event-driven automation rules, bulk macros, custom attributes, and bot token handoff
- **Webhooks & Reports v2**: Async webhook delivery and conversation/agent/label summary reports
- **Help Center (`/hc/:portal_slug`)**: Public knowledge base portals, categories, and articles
- **Single-Binary Deployment**: Embedded React UI via `rust-embed` + `docker/docker-compose.yml` with PostgreSQL 16

## 🏗️ Monorepo Structure

```text
ferrum/
├── apps/
│   └── web/                  # React 19 + Vite + Tailwind v4 Agent Dashboard & Live Widget
├── crates/
│   ├── ferrum-core/          # Config, errors, PostgreSQL models, migrations, WsEvent
│   └── ferrum-server/        # Axum REST/WS/Cable API, automation, webhooks, embedded UI
├── docker/                   # Multi-stage Dockerfile & docker-compose.yml (with PostgreSQL 16)
├── e2e/                      # Vitest E2E test suite
├── Cargo.toml                # Cargo workspace root
└── package.json              # npm workspace root
```

## 🔧 How to Install

### 🐳 Docker Compose (Recommended)

```bash
git clone https://github.com/smelt-labs/ferrum.git
cd ferrum
docker compose -f docker/docker-compose.yml up -d --build
```

Ferrum will be available at `http://localhost:3000`.

### 💪🏻 Non-Docker (From Source)

Requirements: **Rust** (stable), **Node.js** >= 22, **PostgreSQL** 15+

```bash
git clone https://github.com/smelt-labs/ferrum.git
cd ferrum

# 1. Build the embedded React frontend
npm install
npm --workspace=apps/web run build

# 2. Configure PostgreSQL & run the Rust server
export DATABASE_URL="postgres://ferrum:ferrum@localhost:5432/ferrum"
cargo run --release -p ferrum-server
```

## 🌿 Branching Workflow

- `development` — Active development & integration
- `staging` — Pre-release testing & QA
- `production` — Stable production releases
