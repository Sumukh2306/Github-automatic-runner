import { useState } from "react";
import type { Entitlement } from "../lib/licenseApi";
import "./Paywall.css";

export interface PaywallProps {
  entitlement: Entitlement | null;
  onSignIn: () => void;
  onPairingCodeSubmit: (code: string) => void;
  onSubscribe: () => void;
  loading?: boolean;
}

export function Paywall(props: PaywallProps) {
  const { entitlement, onSignIn, onPairingCodeSubmit, onSubscribe, loading } =
    props;
  const [pairingCode, setPairingCode] = useState("");

  function handlePairingSubmit(e: React.FormEvent) {
    e.preventDefault();

    const trimmedCode = pairingCode.trim();
    if (!trimmedCode) {
      return;
    }

    onPairingCodeSubmit(trimmedCode);
  }

  if (entitlement === null) {
    return (
      <div className="paywall">
        <h2 className="paywall-title">Sign in to continue</h2>
        <div className="paywall-signin">
          <button type="button" onClick={onSignIn} disabled={loading}>
            Sign in with GitHub
          </button>
        </div>
        <hr className="paywall-divider" />
        <p className="paywall-pairing-hint">
          After signing in, GitHub will show you a short code — paste it here.
        </p>
        <form className="paywall-pairing-form" onSubmit={handlePairingSubmit}>
          <input
            id="pairing-code-input"
            value={pairingCode}
            onChange={(e) => setPairingCode(e.currentTarget.value)}
            placeholder="Pairing code"
            disabled={loading}
          />
          <button type="submit" disabled={loading}>
            Continue
          </button>
        </form>
      </div>
    );
  }

  if (entitlement.status === "trial") {
    return (
      <div className="paywall">
        <div className="paywall-banner">
          <p className="paywall-banner-text">
            Trial active
            {entitlement.trial_ends_at ? ` — ends ${entitlement.trial_ends_at}` : ""}
          </p>
          <button
            type="button"
            className="paywall-subscribe-small"
            onClick={onSubscribe}
            disabled={loading}
          >
            Subscribe now
          </button>
        </div>
      </div>
    );
  }

  if (entitlement.status === "expired") {
    return (
      <div className="paywall">
        <h2 className="paywall-title">Your trial has ended</h2>
        <p className="paywall-message">Subscribe to continue.</p>
        <div className="paywall-subscribe-large">
          <button type="button" onClick={onSubscribe} disabled={loading}>
            Subscribe
          </button>
        </div>
      </div>
    );
  }

  // entitlement.status === "active": gating not needed, render nothing.
  return null;
}
