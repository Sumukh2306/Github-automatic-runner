import dotenv from "dotenv";
dotenv.config();

import express, { Request, Response } from "express";
import {
  getUserById,
  setStripeCustomerId,
  setSubscriptionStatusById,
  setSubscriptionStatusByCustomerId,
  upsertUserFromGithub,
} from "./db";
import {
  buildAuthorizeUrl,
  consumePairingCode,
  consumeState,
  createPairingCode,
  createState,
  exchangeCodeForToken,
  fetchGithubUser,
} from "./github-oauth";
import { authMiddleware, AuthedRequest } from "./auth-middleware";
import { stripe, STRIPE_PRICE_ID, STRIPE_WEBHOOK_SECRET } from "./stripe";
import jwt from "jsonwebtoken";
import Stripe from "stripe";

const app = express();

const PORT = Number(process.env.PORT ?? 3000);
const JWT_SECRET = process.env.JWT_SECRET ?? "";
const GITHUB_CLIENT_ID = process.env.GITHUB_CLIENT_ID ?? "";
const GITHUB_CLIENT_SECRET = process.env.GITHUB_CLIENT_SECRET ?? "";
const GITHUB_OAUTH_REDIRECT_URI = process.env.GITHUB_OAUTH_REDIRECT_URI ?? "";
const PUBLIC_BASE_URL = process.env.PUBLIC_BASE_URL ?? `http://localhost:${PORT}`;

const TRIAL_DURATION_MS = 24 * 60 * 60 * 1000; // 1 day

// --- Stripe webhook route must receive the RAW body, so it is registered
// BEFORE express.json() is applied globally. -----------------------------------

app.post(
  "/v1/billing/webhook",
  express.raw({ type: "application/json" }),
  (req: Request, res: Response) => {
    const signature = req.headers["stripe-signature"];
    let event: Stripe.Event;

    try {
      event = stripe.webhooks.constructEvent(
        req.body as Buffer,
        signature as string,
        STRIPE_WEBHOOK_SECRET
      );
    } catch (err) {
      res.status(400).send(`Webhook signature verification failed`);
      return;
    }

    try {
      switch (event.type) {
        case "checkout.session.completed": {
          const session = event.data.object as Stripe.Checkout.Session;
          const userId = session.client_reference_id
            ? Number(session.client_reference_id)
            : undefined;
          // subscription id / customer id are read here for completeness per
          // spec; the actual status write keys off user_id (via
          // client_reference_id), with stripe_customer_id already persisted
          // when the checkout session's customer was created.
          const subscriptionId =
            typeof session.subscription === "string"
              ? session.subscription
              : session.subscription?.id;
          const customerId =
            typeof session.customer === "string"
              ? session.customer
              : session.customer?.id;
          if (userId) {
            setSubscriptionStatusById(userId, "active");
            if (customerId) {
              setStripeCustomerId(userId, customerId);
            }
          }
          console.log(
            `checkout.session.completed for user ${userId}, subscription ${subscriptionId}`
          );
          break;
        }
        case "customer.subscription.updated":
        case "customer.subscription.deleted": {
          const subscription = event.data.object as Stripe.Subscription;
          const customerId =
            typeof subscription.customer === "string"
              ? subscription.customer
              : subscription.customer.id;
          // Store the literal Stripe status string; /v1/entitlement treats
          // anything other than exactly "active" as not active.
          setSubscriptionStatusByCustomerId(customerId, subscription.status);
          break;
        }
        default:
          break;
      }
    } catch (err) {
      // Swallow processing errors so Stripe doesn't retry forever on a bug we
      // can fix server-side; we still respond 200 below per Stripe's guidance
      // to always ack quickly once the event has been received/parsed.
      console.error("Error processing Stripe webhook event", err);
    }

    res.status(200).json({ received: true });
  }
);

// --- Everything else can use normal JSON body parsing. -------------------------

app.use(express.json());

// 1. GET /v1/auth/github/start
app.get("/v1/auth/github/start", (_req: Request, res: Response) => {
  const state = createState();
  const url = buildAuthorizeUrl({
    clientId: GITHUB_CLIENT_ID,
    redirectUri: GITHUB_OAUTH_REDIRECT_URI,
    state,
  });
  res.redirect(302, url);
});

// 2. GET /v1/auth/github/callback
app.get("/v1/auth/github/callback", async (req: Request, res: Response) => {
  const code = req.query.code;
  const state = req.query.state;

  if (typeof code !== "string" || typeof state !== "string") {
    res.status(400).send("Missing code or state");
    return;
  }

  if (!consumeState(state)) {
    res.status(400).send("Invalid or expired state");
    return;
  }

  try {
    const accessToken = await exchangeCodeForToken({
      clientId: GITHUB_CLIENT_ID,
      clientSecret: GITHUB_CLIENT_SECRET,
      redirectUri: GITHUB_OAUTH_REDIRECT_URI,
      code,
    });

    const githubUser = await fetchGithubUser(accessToken);

    const user = upsertUserFromGithub({
      githubId: String(githubUser.id),
      githubLogin: githubUser.login,
      email: githubUser.email,
    });

    const pairingCode = createPairingCode(user.id);

    res
      .status(200)
      .type("html")
      .send(
        `<!doctype html><html><body><p>Your code: <strong>${pairingCode}</strong> -- paste it into the app to finish signing in.</p></body></html>`
      );
  } catch (err) {
    console.error("GitHub OAuth callback failed", err);
    res.status(500).send("GitHub sign-in failed");
  }
});

// 3. POST /v1/auth/exchange
app.post("/v1/auth/exchange", (req: Request, res: Response) => {
  const pairingCode = req.body?.pairing_code;
  if (typeof pairingCode !== "string") {
    res.status(400).json({ error: "invalid or expired code" });
    return;
  }

  const userId = consumePairingCode(pairingCode);
  if (userId === undefined) {
    res.status(400).json({ error: "invalid or expired code" });
    return;
  }

  const user = getUserById(userId);
  if (!user) {
    res.status(400).json({ error: "invalid or expired code" });
    return;
  }

  // NOTE: known simplification for v1 -- this token has no expiry and there is
  // no refresh flow. A future pass should add expiry + refresh tokens.
  const token = jwt.sign(
    { user_id: user.id, github_login: user.github_login },
    JWT_SECRET,
    { algorithm: "HS256" }
  );

  res.status(200).json({ jwt: token });
});

// 4. GET /v1/entitlement
app.get(
  "/v1/entitlement",
  authMiddleware,
  (req: AuthedRequest, res: Response) => {
    const user = getUserById(req.user_id!);
    if (!user) {
      res.status(404).json({ error: "user not found" });
      return;
    }

    if (user.stripe_subscription_status === "active") {
      res.status(200).json({ status: "active" });
      return;
    }

    const trialStartedAt = new Date(user.trial_started_at).getTime();
    const trialEndsAt = trialStartedAt + TRIAL_DURATION_MS;

    if (Date.now() < trialEndsAt) {
      res.status(200).json({
        status: "trial",
        trial_ends_at: new Date(trialEndsAt).toISOString(),
      });
      return;
    }

    res.status(200).json({ status: "expired" });
  }
);

// 5. POST /v1/billing/checkout-session
app.post(
  "/v1/billing/checkout-session",
  authMiddleware,
  async (req: AuthedRequest, res: Response) => {
    const user = getUserById(req.user_id!);
    if (!user) {
      res.status(404).json({ error: "user not found" });
      return;
    }

    try {
      let stripeCustomerId = user.stripe_customer_id;
      if (!stripeCustomerId) {
        const customer = await stripe.customers.create({
          email: user.email ?? undefined,
          metadata: { user_id: String(user.id), github_login: user.github_login },
        });
        stripeCustomerId = customer.id;
        setStripeCustomerId(user.id, stripeCustomerId);
      }

      const session = await stripe.checkout.sessions.create({
        mode: "subscription",
        customer: stripeCustomerId,
        line_items: [{ price: STRIPE_PRICE_ID, quantity: 1 }],
        success_url: `${PUBLIC_BASE_URL}/billing/success`,
        cancel_url: `${PUBLIC_BASE_URL}/billing/cancel`,
        client_reference_id: String(user.id),
      });

      res.status(200).json({ url: session.url });
    } catch (err) {
      console.error("Failed to create Stripe checkout session", err);
      res.status(500).json({ error: "failed to create checkout session" });
    }
  }
);

// Simple static confirmation pages referenced by the Checkout Session above.
app.get("/billing/success", (_req: Request, res: Response) => {
  res.type("html").send("<!doctype html><html><body><p>Subscription successful. You can return to the app.</p></body></html>");
});

app.get("/billing/cancel", (_req: Request, res: Response) => {
  res.type("html").send("<!doctype html><html><body><p>Checkout canceled.</p></body></html>");
});

app.listen(PORT, () => {
  console.log(`Server listening on port ${PORT}`);
});
