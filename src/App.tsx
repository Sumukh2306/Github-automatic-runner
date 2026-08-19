import { useEffect, useRef, useState } from "react";
import { appDataDir, join } from "@tauri-apps/api/path";
import "./App.css";
import { GuideCard } from "./components/GuideCard";
import { RunPanel } from "./components/RunPanel";
import { RepoUrlForm } from "./components/RepoUrlForm";
import { Paywall } from "./components/Paywall";
import { DockerInstallDialog } from "./components/DockerInstallDialog";
import {
  analyzeRepo,
  checkDockerStatus,
  installDocker,
  onDockerInstallStatus,
  onRunStatus,
  runProject,
  stopProject,
} from "./lib/api";
import * as licenseApi from "./lib/licenseApi";
import type { Entitlement } from "./lib/licenseApi";
import { openExternal } from "./lib/opener";
import type { AnalyzeResponse, DockerInstallStatus, RunStatus } from "./types";

type AppState = "idle" | "analyzing" | "analyzed" | "running";

const RUNNABLE_CLASSES = new Set(["Green", "Yellow", "DockerGate"]);

function App() {
  // `undefined` = entitlement check still in flight (avoid flashing the
  // sign-in gate before the first check settles); `null` = checked and not
  // signed in (Paywall's own "not signed in" state).
  const [entitlement, setEntitlement] = useState<Entitlement | null | undefined>(
    undefined
  );
  const [entitlementLoading, setEntitlementLoading] = useState(false);

  const [state, setState] = useState<AppState>("idle");
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<AnalyzeResponse | null>(null);
  const [statusLog, setStatusLog] = useState<RunStatus[]>([]);
  const [appUrl, setAppUrl] = useState<string | null>(null);
  const [containerId, setContainerId] = useState<string | null>(null);

  const [showDockerConsent, setShowDockerConsent] = useState(false);
  const [dockerInstalling, setDockerInstalling] = useState(false);
  const [dockerInstallLog, setDockerInstallLog] = useState<DockerInstallStatus[]>([]);

  const unlistenPromiseRef = useRef<Promise<() => void> | null>(null);
  const dockerUnlistenPromiseRef = useRef<Promise<() => void> | null>(null);

  async function refreshEntitlement(): Promise<void> {
    try {
      const current = await licenseApi.checkEntitlement();
      setEntitlement(current);
    } catch {
      setEntitlement(null);
    }
  }

  // Initial gate check on mount.
  useEffect(() => {
    void refreshEntitlement();
  }, []);

  // Re-check when the window regains focus (e.g. after finishing a GitHub
  // sign-in or Stripe checkout flow in the system browser), swallowing
  // errors so a transient network blip doesn't eject a signed-in user.
  useEffect(() => {
    function handleFocus() {
      licenseApi
        .checkEntitlement()
        .then(setEntitlement)
        .catch(() => {
          // ignore transient failures on focus re-check
        });
    }
    window.addEventListener("focus", handleFocus);
    return () => window.removeEventListener("focus", handleFocus);
  }, []);

  useEffect(() => {
    unlistenPromiseRef.current = onRunStatus((status) => {
      setStatusLog((prev) => [...prev, status]);
      if (status.url) {
        setAppUrl(status.url);
      }
      if (status.stage === "stopped" || status.stage === "error") {
        setState("analyzed");
      }
    });

    return () => {
      unlistenPromiseRef.current?.then((unlisten) => unlisten());
    };
  }, []);

  useEffect(() => {
    dockerUnlistenPromiseRef.current = onDockerInstallStatus((status) => {
      setDockerInstallLog((prev) => [...prev, status]);
    });

    return () => {
      dockerUnlistenPromiseRef.current?.then((unlisten) => unlisten());
    };
  }, []);

  async function handleSignIn() {
    await licenseApi.openGithubSignIn();
  }

  async function handlePairingCodeSubmit(code: string) {
    setEntitlementLoading(true);
    setError(null);
    try {
      await licenseApi.exchangePairingCode(code);
      await refreshEntitlement();
    } catch (e) {
      setError(String(e));
    } finally {
      setEntitlementLoading(false);
    }
  }

  async function handleSubscribe() {
    setEntitlementLoading(true);
    setError(null);
    try {
      const url = await licenseApi.startCheckout();
      await openExternal(url);
    } catch (e) {
      setError(String(e));
    } finally {
      setEntitlementLoading(false);
    }
  }

  async function handleAnalyze(url: string) {
    setState("analyzing");
    setError(null);
    setResult(null);
    setStatusLog([]);
    setAppUrl(null);
    setContainerId(null);

    try {
      const response = await analyzeRepo(url);
      setResult(response);
      setState("analyzed");
    } catch (e) {
      setError(String(e));
      setState("idle");
    }
  }

  async function handleRun() {
    if (!result) {
      return;
    }

    try {
      const dockerStatus = await checkDockerStatus();
      if (!dockerStatus.installed || !dockerStatus.daemon_running) {
        setDockerInstallLog([]);
        setShowDockerConsent(true);
        return;
      }
    } catch (e) {
      setError(String(e));
      return;
    }

    await performRun();
  }

  async function handleDockerInstallConfirm() {
    setShowDockerConsent(false);
    setDockerInstalling(true);
    setDockerInstallLog([]);
    setError(null);

    try {
      await installDocker();
      setDockerInstalling(false);
      await performRun();
    } catch (e) {
      setDockerInstalling(false);
      // Auto-install failed/timed out — fall back to the existing
      // manual-install guide already rendered by GuideCard for this
      // classification rather than blocking the app.
      setError(String(e));
    }
  }

  function handleDockerInstallCancel() {
    setShowDockerConsent(false);
  }

  async function performRun() {
    if (!result) {
      return;
    }

    setStatusLog([]);
    setAppUrl(null);
    setState("running");

    try {
      const dataDir = await appDataDir();
      const projectDir = await join(
        dataDir,
        "projects",
        `${result.metadata.owner}-${result.metadata.repo}`
      );

      const runResult = await runProject(
        projectDir,
        result.metadata.clone_url,
        result.stack
      );
      setContainerId(runResult.container_id);
      // Fallback in case the "running" run-status event (which carries the
      // authoritative URL) hasn't arrived yet; it will overwrite this once
      // it does. A Docker Compose project may not have a detectable
      // published port at all (e.g. a DB/cache-only project), in which case
      // `host_port` is null and we just wait for the run-status event.
      if (runResult.host_port !== null) {
        setAppUrl(`http://localhost:${runResult.host_port}`);
      }
    } catch (e) {
      setError(String(e));
      setState("analyzed");
    }
  }

  async function handleStop() {
    if (containerId === null) {
      return;
    }

    try {
      await stopProject(containerId);
    } catch (e) {
      setError(String(e));
    } finally {
      setContainerId(null);
      setState("analyzed");
    }
  }

  const canRun =
    state === "analyzed" &&
    result !== null &&
    RUNNABLE_CLASSES.has(result.classification.class);

  const showRunPanel =
    result !== null && RUNNABLE_CLASSES.has(result.classification.class);

  // Entitlement check hasn't resolved yet - render nothing to avoid a
  // flash of the sign-in gate.
  if (entitlement === undefined) {
    return <main className="container" />;
  }

  // Allow-list the known-good statuses rather than deny-listing only
  // "expired", so an unexpected/unrecognized status from the backend fails
  // closed (gated) instead of silently letting the user through.
  const gated =
    entitlement === null ||
    (entitlement.status !== "active" && entitlement.status !== "trial");

  if (gated) {
    return (
      <main className="container">
        <h1>GitHub Project Runner</h1>
        <Paywall
          entitlement={entitlement}
          onSignIn={handleSignIn}
          onPairingCodeSubmit={handlePairingCodeSubmit}
          onSubscribe={handleSubscribe}
          loading={entitlementLoading}
        />
        {error && (
          <p role="alert" style={{ color: "red" }}>
            {error}
          </p>
        )}
      </main>
    );
  }

  return (
    <main className="container">
      <h1>GitHub Project Runner</h1>

      {entitlement.status === "trial" && (
        <Paywall
          entitlement={entitlement}
          onSignIn={handleSignIn}
          onPairingCodeSubmit={handlePairingCodeSubmit}
          onSubscribe={handleSubscribe}
          loading={entitlementLoading}
        />
      )}

      <RepoUrlForm onSubmit={handleAnalyze} loading={state === "analyzing"} />

      {error && (
        <p role="alert" style={{ color: "red" }}>
          {error}
        </p>
      )}

      {result && (
        <>
          <GuideCard classification={result.classification} guide={result.guide} />

          {(showDockerConsent || dockerInstalling) && (
            <DockerInstallDialog
              installing={dockerInstalling}
              installLog={dockerInstallLog}
              onConfirm={handleDockerInstallConfirm}
              onCancel={handleDockerInstallCancel}
            />
          )}

          {showRunPanel && (
            <RunPanel
              canRun={canRun}
              isRunning={state === "running"}
              canStop={state === "running" && containerId !== null}
              statusLog={statusLog}
              appUrl={appUrl}
              onRun={handleRun}
              onStop={handleStop}
            />
          )}
        </>
      )}
    </main>
  );
}

export default App;
