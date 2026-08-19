export interface RepoFile {
  path: string;
  file_type: string;
}

export interface RepoMetadata {
  owner: string;
  repo: string;
  default_branch: string;
  clone_url: string;
  files: RepoFile[];
  readme: string | null;
  package_json: string | null;
  lockfile: [string, string] | null;
  env_example: string | null;
  dockerfile: string | null;
  compose_file: string | null;
  nvmrc: string | null;
  tool_versions: string | null;
  requirements_txt: string | null;
  pyproject_toml: string | null;
  pipfile: string | null;
  procfile: string | null;
  python_version_file: string | null;
}

export type PackageManager = "Npm" | "Yarn" | "Pnpm" | "Pip" | "Poetry" | "Pipenv" | "Unknown";

export type Framework =
  | "Vite"
  | "NextJs"
  | "CreateReactApp"
  | "Node"
  | "Flask"
  | "Django"
  | "FastAPI"
  | "Python"
  | "Unknown";

export type Language = "Node" | "Python" | "Unknown";

export interface DetectedStack {
  language: Language;
  package_manager: PackageManager;
  framework: Framework;
  node_version: string | null;
  python_version: string | null;
  has_dockerfile: boolean;
  has_docker_compose: boolean;
  is_monorepo: boolean;
  install_command: string | null;
  run_command: string | null;
  env_var_names: string[];
}

export type RunnabilityClass = "Green" | "Yellow" | "DockerGate" | "Red";

export interface Classification {
  class: RunnabilityClass;
  reasons: string[];
  missing_env_vars: string[];
}

export interface DockerStatus {
  installed: boolean;
  daemon_running: boolean;
  install_url: string;
}

export type DockerInstallStage =
  | "downloading"
  | "installing"
  | "waiting_for_daemon"
  | "ready"
  | "error";

export interface DockerInstallStatus {
  stage: DockerInstallStage;
  message: string;
}

export type RunStatusStage =
  | "cloning"
  | "installing"
  | "starting"
  | "running"
  | "error"
  | "stopped";

export interface RunStatus {
  stage: RunStatusStage;
  message: string;
  url: string | null;
}

export interface Guide {
  title: string;
  summary: string;
  steps: string[];
  class: RunnabilityClass;
}

export interface AnalyzeResponse {
  metadata: RepoMetadata;
  stack: DetectedStack;
  classification: Classification;
  guide: Guide;
}

export interface ContainerRunResult {
  container_id: string;
  /** null when running via Docker Compose and no service published a
   * detectable port (e.g. a DB/cache-only project). */
  host_port: number | null;
}
