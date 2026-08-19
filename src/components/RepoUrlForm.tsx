import { useState } from "react";

export interface RepoUrlFormProps {
  onSubmit: (url: string) => void;
  loading: boolean;
}

export function RepoUrlForm(props: RepoUrlFormProps) {
  const { onSubmit, loading } = props;
  const [url, setUrl] = useState("");

  function handleSubmit(e: React.FormEvent) {
    e.preventDefault();

    const trimmedUrl = url.trim();
    if (!trimmedUrl) {
      return;
    }

    onSubmit(trimmedUrl);
  }

  return (
    <form className="row" onSubmit={handleSubmit}>
      <input
        id="repo-url-input"
        value={url}
        onChange={(e) => setUrl(e.currentTarget.value)}
        placeholder="https://github.com/owner/repo"
        disabled={loading}
      />
      <button type="submit" disabled={loading}>
        {loading ? "Analyzing..." : "Analyze"}
      </button>
    </form>
  );
}
