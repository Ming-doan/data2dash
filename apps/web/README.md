# Web app

SolidJS 2 single-page application served by the Rust server in production and Vite in development.

## Structure

- `public/theme.js`: classic `<head>` script that sets `data-theme` before first paint under the server's `script-src 'self'` CSP.
- `src/app/`: shell layout, router assembly (`routes.ts`), error fallback, and not-found page.
- `src/api/`: generated OpenAPI types (`schema.d.ts`), `openapi-fetch` client, API error translation, and `/ws/app` WebSocket client with exponential backoff, jitter, and heartbeat monitoring.
- `src/i18n/` and `src/theme/`: locale (`en`, `vi`) and theme (`light`, `dark`, `system`) providers.
- `src/features/<name>/`: feature modules, each owning its own `routes.ts`, `i18n/en.ts`, `i18n/vi.ts`, and lazy-loaded views.

## Adding a feature

1. Create `src/features/<name>/` with `routes.ts`, `i18n/en.ts`, `i18n/vi.ts`, and lazy-loaded route components.
2. Merge the feature's routes in `src/app/routes.ts`.
3. Merge the feature's `en` and `vi` dictionaries in `src/i18n/en.ts` and `src/i18n/vi.ts`.
4. Run `pnpm --filter @data2dash/web run check:i18n` (also part of `just check`) to verify key parity and usage.

## Checks

- `pnpm --filter @data2dash/web run check:i18n`: fails on missing keys, unused keys, or mismatches between `en` and `vi`.
- `pnpm --filter @data2dash/web build`: builds and verifies first-load compressed JavaScript stays under 200 KB.
- `just test-e2e`: builds the web app, server and runner, starts PostgreSQL and Mailpit, and runs Playwright against the server.
