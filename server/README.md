# gate-server

Standalone backend service that gates a desktop app behind GitHub sign-in, a
1-day free trial, and a Stripe subscription. There is no free tier: once the
trial expires, every gated action requires an active Stripe subscription.

This is a real external service. Before it will work for real (not just
typecheck/build), you must set up an actual GitHub OAuth App, then fill in
`.env`. The GitHub OAuth App is required even for local testing (sign-in
always hits it). Stripe is not: sign-in and the 24-hour free trial
entitlement (`GET /v1/entitlement` returning `status: "trial"`) never call
Stripe, so `STRIPE_*` can be left blank while testing everything except the
"Subscribe now" checkout button and the webhook route — set those up only
once you need to test billing itself.

## One-time manual setup

### 1. Register a GitHub OAuth App

1. Go to https://github.com/settings/developers -> "OAuth Apps" -> "New OAuth App".
2. Application name: anything (e.g. "MyApp Desktop Login").
3. Homepage URL: your `PUBLIC_BASE_URL` (e.g. `http://localhost:3000` while developing).
4. Authorization callback URL: must be exactly
   `PUBLIC_BASE_URL + /v1/auth/github/callback`
   (e.g. `http://localhost:3000/v1/auth/github/callback`).
5. Register the app, then copy the generated **Client ID** into
   `GITHUB_CLIENT_ID`, and generate a **Client secret** and copy it into
   `GITHUB_CLIENT_SECRET`.
6. Set `GITHUB_OAUTH_REDIRECT_URI` to the same callback URL from step 4.

### 2. Create a Stripe product + recurring price

1. In the Stripe Dashboard, go to Products -> "Add product".
2. Give it a name (e.g. "App Subscription"), set pricing model to
   "Recurring", pick an amount and billing interval, and save.
3. Copy the generated **Price ID** (starts with `price_...`) into
   `STRIPE_PRICE_ID`.
4. Copy your **Secret key** from Developers -> API keys into
   `STRIPE_SECRET_KEY`.

### 3. Set up a Stripe webhook

1. In the Stripe Dashboard, go to Developers -> Webhooks -> "Add endpoint".
2. Endpoint URL: `PUBLIC_BASE_URL + /v1/billing/webhook`
   (e.g. `https://your-domain.example.com/v1/billing/webhook` -- this must be
   publicly reachable, so use a tunnel like `stripe listen`/ngrok while
   developing locally).
3. Select events: `checkout.session.completed`, `customer.subscription.updated`,
   `customer.subscription.deleted`.
4. Copy the generated **Signing secret** (starts with `whsec_...`) into
   `STRIPE_WEBHOOK_SECRET`.

While developing locally you can instead run `stripe listen --forward-to
localhost:3000/v1/billing/webhook`, which prints a webhook signing secret to
use for `STRIPE_WEBHOOK_SECRET`.

## Running locally

```bash
npm install
cp .env.example .env
# edit .env and fill in every value described above
npm run dev
```

Other scripts:

- `npm run build` -- compile TypeScript to `dist/`.
- `npm start` -- run the compiled server (`dist/index.js`).
- `npm run typecheck` -- `tsc --noEmit`, no build output.

The SQLite database file is created automatically at `data/app.db` on first run.

## Auth flow (desktop-friendly "pairing code" flow)

Because this is a desktop app, the OAuth flow does not rely on a web redirect
landing back in the app directly (no deep-link handling is assumed):

1. Desktop app opens the user's browser to `GET /v1/auth/github/start`, which
   redirects to GitHub's OAuth authorize page.
2. After the user approves, GitHub redirects to
   `GET /v1/auth/github/callback`, which exchanges the code, upserts the user,
   and shows a plain HTML page with a short pairing code.
3. The user types that pairing code into the desktop app, which calls
   `POST /v1/auth/exchange` to trade the code for a long-lived JWT session
   token.
4. The desktop app sends that JWT as `Authorization: Bearer <jwt>` on all
   subsequent requests.

## Endpoints

| Method | Path | Auth | Description |
| --- | --- | --- | --- |
| GET | `/v1/auth/github/start` | none | Redirects to GitHub OAuth authorize URL. |
| GET | `/v1/auth/github/callback` | none | GitHub OAuth callback; upserts user, shows pairing code HTML page. |
| POST | `/v1/auth/exchange` | none | Body `{ pairing_code }` -> `{ jwt }`. |
| GET | `/v1/entitlement` | Bearer JWT | Returns `{ status: "active" \| "trial" \| "expired", trial_ends_at? }`. |
| POST | `/v1/billing/checkout-session` | Bearer JWT | Creates a Stripe Checkout Session, returns `{ url }`. |
| POST | `/v1/billing/webhook` | Stripe signature | Stripe webhook receiver (raw body). |
| GET | `/billing/success` | none | Static confirmation page for Checkout success. |
| GET | `/billing/cancel` | none | Static confirmation page for Checkout cancel. |

## Known simplifications (v1)

- Session JWTs never expire and there is no refresh flow.
- The GitHub OAuth scope requested is `read:user` only (identity, not repo
  access). If this service ever needs to fetch the user's private repos on
  their behalf, a separate/broader scope (and likely a separate token
  exchange) would need to be added then.
- CSRF `state` values and pairing codes are stored in an in-memory `Map` with
  a short TTL; they do not survive a server restart and won't work across
  multiple server instances/processes. Fine for a single-instance deployment.
