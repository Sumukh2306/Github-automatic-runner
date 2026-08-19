import Database from "better-sqlite3";
import path from "path";
import fs from "fs";

const DATA_DIR = path.join(__dirname, "..", "data");
if (!fs.existsSync(DATA_DIR)) {
  fs.mkdirSync(DATA_DIR, { recursive: true });
}

const DB_PATH = path.join(DATA_DIR, "app.db");

export const db = new Database(DB_PATH);
db.pragma("journal_mode = WAL");

db.exec(`
  CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    github_id TEXT NOT NULL UNIQUE,
    github_login TEXT NOT NULL,
    email TEXT,
    trial_started_at TEXT NOT NULL,
    stripe_customer_id TEXT,
    stripe_subscription_status TEXT,
    created_at TEXT NOT NULL
  );
`);

export interface UserRow {
  id: number;
  github_id: string;
  github_login: string;
  email: string | null;
  trial_started_at: string;
  stripe_customer_id: string | null;
  stripe_subscription_status: string | null;
  created_at: string;
}

const getByGithubIdStmt = db.prepare<[string]>(
  "SELECT * FROM users WHERE github_id = ?"
);
const getByIdStmt = db.prepare<[number]>("SELECT * FROM users WHERE id = ?");
const insertUserStmt = db.prepare<{
  github_id: string;
  github_login: string;
  email: string | null;
  trial_started_at: string;
  created_at: string;
}>(
  `INSERT INTO users (github_id, github_login, email, trial_started_at, created_at)
   VALUES (@github_id, @github_login, @email, @trial_started_at, @created_at)`
);
const updateLoginInfoStmt = db.prepare<{
  id: number;
  github_login: string;
  email: string | null;
}>(
  `UPDATE users SET github_login = @github_login, email = @email WHERE id = @id`
);
const setStripeCustomerIdStmt = db.prepare<{
  id: number;
  stripe_customer_id: string;
}>(`UPDATE users SET stripe_customer_id = @stripe_customer_id WHERE id = @id`);
const setSubscriptionStatusByIdStmt = db.prepare<{
  id: number;
  status: string;
}>(`UPDATE users SET stripe_subscription_status = @status WHERE id = @id`);
const setSubscriptionStatusByCustomerIdStmt = db.prepare<{
  stripe_customer_id: string;
  status: string;
}>(
  `UPDATE users SET stripe_subscription_status = @status WHERE stripe_customer_id = @stripe_customer_id`
);

export function getUserByGithubId(githubId: string): UserRow | undefined {
  return getByGithubIdStmt.get(githubId) as UserRow | undefined;
}

export function getUserById(id: number): UserRow | undefined {
  return getByIdStmt.get(id) as UserRow | undefined;
}

/**
 * Upserts a user by github_id. trial_started_at is set ONLY on first insert
 * and is never overwritten on subsequent logins.
 */
export function upsertUserFromGithub(params: {
  githubId: string;
  githubLogin: string;
  email: string | null;
}): UserRow {
  const existing = getUserByGithubId(params.githubId);
  if (existing) {
    updateLoginInfoStmt.run({
      id: existing.id,
      github_login: params.githubLogin,
      email: params.email,
    });
    return getUserById(existing.id)!;
  }

  const now = new Date().toISOString();
  const result = insertUserStmt.run({
    github_id: params.githubId,
    github_login: params.githubLogin,
    email: params.email,
    trial_started_at: now,
    created_at: now,
  });
  return getUserById(Number(result.lastInsertRowid))!;
}

export function setStripeCustomerId(id: number, stripeCustomerId: string): void {
  setStripeCustomerIdStmt.run({ id, stripe_customer_id: stripeCustomerId });
}

export function setSubscriptionStatusById(id: number, status: string): void {
  setSubscriptionStatusByIdStmt.run({ id, status });
}

export function setSubscriptionStatusByCustomerId(
  stripeCustomerId: string,
  status: string
): void {
  setSubscriptionStatusByCustomerIdStmt.run({
    stripe_customer_id: stripeCustomerId,
    status,
  });
}
