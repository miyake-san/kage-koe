# Security & Execution Policy (`mermaid-architecture`)

- **Offline by default:** `scripts/lint_mermaid.py` uses only the Python standard library and never makes network requests.
- **No silent installs:** No packages or CLI binaries are downloaded or installed automatically. If `--mmdc` is requested and `mmdc` is not present on `PATH`, the script reports that clearly and continues without attempting installation.
- **Safe subprocess handling:** Any optional invocation of `mmdc` uses `subprocess.run(..., shell=False)` with explicit argument lists and temporary files inside `tempfile.TemporaryDirectory()`.
- **Read-only analysis:** The linter reads `.md` / `.mmd` files without modifying source repositories.
- **No secrets:** Diagrams and deliverable headers must never embed API keys, bearer tokens, passwords, or private connection strings discovered in configuration files—redact them as environment variable names (e.g. `OPENAI_API_KEY`).
