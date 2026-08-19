import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  AnalyzeResponse,
  ContainerRunResult,
  DetectedStack,
  DockerInstallStatus,
  DockerStatus,
  RunStatus,
} from "../types";

export async function analyzeRepo(url: string): Promise<AnalyzeResponse> {
  return invoke("analyze_repo", { url });
}

export async function runProject(
  projectDir: string,
  cloneUrl: string,
  stack: DetectedStack
): Promise<ContainerRunResult> {
  return invoke("run_project", {
    projectDir,
    cloneUrl,
    stack,
  });
}

export async function stopProject(containerId: string): Promise<void> {
  return invoke("stop_project", { containerId });
}

export function onRunStatus(
  callback: (status: RunStatus) => void
): Promise<() => void> {
  return listen<RunStatus>("run-status", (event) => {
    callback(event.payload);
  });
}

export async function checkDockerStatus(): Promise<DockerStatus> {
  return invoke("check_docker_status");
}

export async function installDocker(): Promise<void> {
  return invoke("install_docker");
}

export function onDockerInstallStatus(
  callback: (status: DockerInstallStatus) => void
): Promise<() => void> {
  return listen<DockerInstallStatus>("docker-install-status", (event) => {
    callback(event.payload);
  });
}
