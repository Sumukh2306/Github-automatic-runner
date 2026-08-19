import { invoke } from "@tauri-apps/api/core";
import { openExternal } from "./opener";

// Dev default; a later integration pass may make this configurable.
const SIGNIN_URL = "http://localhost:4000/v1/auth/github/start";

export type EntitlementStatus = "trial" | "active" | "expired";

export interface Entitlement {
  status: EntitlementStatus;
  trial_ends_at?: string | null;
}

export async function exchangePairingCode(pairingCode: string): Promise<void> {
  return invoke("exchange_pairing_code", { pairingCode });
}

export async function checkEntitlement(): Promise<Entitlement> {
  return invoke("check_entitlement");
}

export async function startCheckout(): Promise<string> {
  return invoke("create_checkout_session");
}

export async function openGithubSignIn(): Promise<void> {
  await openExternal(SIGNIN_URL);
}
