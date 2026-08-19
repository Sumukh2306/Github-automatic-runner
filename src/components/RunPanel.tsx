import { useState } from "react";
import type { RunStatus } from "../types";
import { openExternal } from "../lib/opener";

const INSTALL_WARNING_DISMISSED_KEY = "installWarningDismissed";

export interface RunPanelProps {
  canRun: boolean;
  isRunning: boolean;
  canStop: boolean;
  statusLog: RunStatus[];
  appUrl: string | null;
  onRun: () => void;
  onStop: () => void;
}

export function RunPanel(props: RunPanelProps) {
  const { canRun, isRunning, canStop, statusLog, appUrl, onRun, onStop } = props;
  const [showWarning, setShowWarning] = useState(false);

  function handleRunClick() {
    const dismissed = localStorage.getItem(INSTALL_WARNING_DISMISSED_KEY) === "true";
    if (dismissed) {
      onRun();
      return;
    }
    setShowWarning(true);
  }

  function handleConfirmRun() {
    localStorage.setItem(INSTALL_WARNING_DISMISSED_KEY, "true");
    setShowWarning(false);
    onRun();
  }

  function handleDismissWarning() {
    setShowWarning(false);
  }

  return (
    <div className="run-panel">
      {showWarning && (
        <div role="alert">
          <p>
            This will download and run code from a public GitHub repository on your
            computer. Only do this for repositories you trust.
          </p>
          <div className="row">
            <button type="button" onClick={handleConfirmRun}>
              Continue
            </button>
            <button type="button" onClick={handleDismissWarning}>
              Cancel
            </button>
          </div>
        </div>
      )}

      <div className="row">
        <button type="button" disabled={!canRun} onClick={handleRunClick}>
          Run it
        </button>
        {isRunning && (
          <button type="button" disabled={!canStop} onClick={onStop}>
            {canStop ? "Stop" : "Starting…"}
          </button>
        )}
      </div>

      {statusLog.length > 0 && (
        <div className="row">
          <ul style={{ textAlign: "left", overflowY: "auto", maxHeight: "12em", width: "100%" }}>
            {statusLog.map((status, index) => (
              <li key={index}>
                [{status.stage}] {status.message}
              </li>
            ))}
          </ul>
        </div>
      )}

      {appUrl && (
        <div className="row">
          <button type="button" onClick={() => void openExternal(appUrl)}>
            Open App
          </button>
        </div>
      )}
    </div>
  );
}
