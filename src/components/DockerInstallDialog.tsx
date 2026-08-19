import type { DockerInstallStatus } from "../types";

export interface DockerInstallDialogProps {
  installing: boolean;
  installLog: DockerInstallStatus[];
  onConfirm: () => void;
  onCancel: () => void;
}

export function DockerInstallDialog(props: DockerInstallDialogProps) {
  const { installing, installLog, onConfirm, onCancel } = props;

  return (
    <div role="alert">
      <p>
        This project needs Docker to run — without it, the app can't run it
        automatically. We can download and install it for you now. Your
        computer may still show its own one-time security prompt (an
        admin/password check) during install — that's your operating system
        protecting you, not something we can skip. Docker Desktop is provided
        by Docker, Inc. under its own license (free for personal use and small
        businesses; larger organizations may need a paid Docker subscription —
        see docker.com for details).
      </p>

      {!installing && (
        <div className="row">
          <button type="button" onClick={onConfirm}>
            Install Docker
          </button>
          <button type="button" onClick={onCancel}>
            Cancel
          </button>
        </div>
      )}

      {installLog.length > 0 && (
        <div className="row">
          <ul style={{ textAlign: "left", overflowY: "auto", maxHeight: "12em", width: "100%" }}>
            {installLog.map((status, index) => (
              <li key={index}>
                [{status.stage}] {status.message}
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}
