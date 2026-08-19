import crypto from "crypto";

const GITHUB_AUTHORIZE_URL = "https://github.com/login/oauth/authorize";
const GITHUB_TOKEN_URL = "https://github.com/login/oauth/access_token";
const GITHUB_USER_URL = "https://api.github.com/user";

const STATE_TTL_MS = 5 * 60 * 1000; // 5 minutes
const PAIRING_CODE_TTL_MS = 5 * 60 * 1000; // 5 minutes

// --- CSRF state store (in-memory, short TTL) ---------------------------------

interface StateEntry {
  expiresAt: number;
}

const stateStore = new Map<string, StateEntry>();

function pruneExpired<T extends { expiresAt: number }>(
  store: Map<string, T>
): void {
  const now = Date.now();
  for (const [key, entry] of store) {
    if (entry.expiresAt <= now) {
      store.delete(key);
    }
  }
}

export function createState(): string {
  pruneExpired(stateStore);
  const state = crypto.randomBytes(16).toString("hex");
  stateStore.set(state, { expiresAt: Date.now() + STATE_TTL_MS });
  return state;
}

export function consumeState(state: string): boolean {
  pruneExpired(stateStore);
  const entry = stateStore.get(state);
  if (!entry) return false;
  stateStore.delete(state);
  return entry.expiresAt > Date.now();
}

// --- Pairing code store (in-memory, short TTL, single-use) --------------------

interface PairingEntry {
  userId: number;
  expiresAt: number;
}

const pairingStore = new Map<string, PairingEntry>();

export function createPairingCode(userId: number): string {
  pruneExpired(pairingStore);
  const alphabet = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789"; // avoid ambiguous chars
  let code = "";
  const bytes = crypto.randomBytes(8);
  for (let i = 0; i < 8; i++) {
    code += alphabet[bytes[i] % alphabet.length];
  }
  pairingStore.set(code, { userId, expiresAt: Date.now() + PAIRING_CODE_TTL_MS });
  return code;
}

export function consumePairingCode(code: string): number | undefined {
  pruneExpired(pairingStore);
  const entry = pairingStore.get(code);
  if (!entry) return undefined;
  pairingStore.delete(code); // single-use
  if (entry.expiresAt <= Date.now()) return undefined;
  return entry.userId;
}

// --- GitHub OAuth helpers ------------------------------------------------------

export function buildAuthorizeUrl(params: {
  clientId: string;
  redirectUri: string;
  state: string;
}): string {
  const url = new URL(GITHUB_AUTHORIZE_URL);
  url.searchParams.set("client_id", params.clientId);
  url.searchParams.set("redirect_uri", params.redirectUri);
  // Only requesting identity, not repo access. If this service later needs to
  // fetch the user's private repos on their behalf, a separate/broader scope
  // (and likely a separate token flow) would need to be added then.
  url.searchParams.set("scope", "read:user");
  url.searchParams.set("state", params.state);
  return url.toString();
}

interface GithubTokenResponse {
  access_token?: string;
  error?: string;
  error_description?: string;
}

export async function exchangeCodeForToken(params: {
  clientId: string;
  clientSecret: string;
  redirectUri: string;
  code: string;
}): Promise<string> {
  const response = await fetch(GITHUB_TOKEN_URL, {
    method: "POST",
    headers: {
      Accept: "application/json",
      "Content-Type": "application/json",
    },
    body: JSON.stringify({
      client_id: params.clientId,
      client_secret: params.clientSecret,
      redirect_uri: params.redirectUri,
      code: params.code,
    }),
  });

  const data = (await response.json()) as GithubTokenResponse;
  if (!data.access_token) {
    throw new Error(
      `GitHub token exchange failed: ${data.error ?? "unknown"} ${data.error_description ?? ""}`.trim()
    );
  }
  return data.access_token;
}

export interface GithubUser {
  id: number;
  login: string;
  email: string | null;
}

export async function fetchGithubUser(accessToken: string): Promise<GithubUser> {
  const response = await fetch(GITHUB_USER_URL, {
    headers: {
      Authorization: `Bearer ${accessToken}`,
      Accept: "application/vnd.github+json",
      "User-Agent": "gate-server",
    },
  });

  if (!response.ok) {
    throw new Error(`GitHub user fetch failed: ${response.status}`);
  }

  const data = (await response.json()) as {
    id: number;
    login: string;
    email: string | null;
  };

  // email may legitimately be null if the user's email is private; that's fine.
  return { id: data.id, login: data.login, email: data.email ?? null };
}
