# corgi-http

- Handwritten endpoints, generated clients, and the derive share the same public primitives. Use `http::Request<Body>` and `http::Response<Body>` throughout.
- Keep the default and SDK feature sets (`json`, `macros`, `tower`) independent of async runtimes and HTTP clients. Public async trait methods return `impl Future + Send`.
- Expose typed values and errors; keep `serde_json::Value`, string errors, and unstable third-party types out of public contracts. Record the use case and compatibility cost of any new public trait; for a trait with one implementation, identify a concrete external implementer. Give each concept one construction path, name features after the top-level module they enable, and document feature implications and proc-macro re-exports.
- Before changing a public signature or adding a base dependency, record the use case and impact on callers, SDKs, and code generators in [contract decisions](.agents/decisions.md). If the user has not authorized the record update, propose the entry and wait for approval before changing the contract.

## Checks

- Iterate with `cargo check -p corgi-http --all-features` and targeted tests (`cargo test -p corgi-http --all-features --test derive` for endpoint parity, `--test transports` for integrations, `--test ui` for macro diagnostics).
- Run `cargo xtask ci` for code, contract, dependency, or CI changes.

## Read when

- Editing library code (`crates/http/`) -> [crates/http/AGENTS.md](crates/http/AGENTS.md)
- Editing proc macros (`crates/macros/`) -> [crates/macros/AGENTS.md](crates/macros/AGENTS.md)
- Editing tests or UI snapshots (`crates/http/tests/`) -> [crates/http/tests/AGENTS.md](crates/http/tests/AGENTS.md)
- Changing public signatures, middleware, or error/redaction contracts -> [.agents/decisions.md](.agents/decisions.md)

## Organization rules

<!-- BEGIN CORGI-ORG-RULES -->

- Create, edit, move, or delete any `AGENTS.md` or content under `.agents/` only when the user explicitly requests those changes. Otherwise, propose improvements separately.
- Keep organization dependencies one-way: `corgi-media` -> `corgi-tmdb` -> `corgi-http` (and `corgi-media` -> `corgi-http`). If downstream needs a new upstream contract, propose the smallest upstream change first.
- Use registry versions in downstream `Cargo.toml` manifests and publish upstream crates before their dependents.
- Prefer documented public APIs and stable contracts over upstream implementation details. Document known upstream defects and limitations, and leave them to upstream unless their impact materially compromises security, correctness, reliability, or interoperability.
- Keep necessary upstream workarounds minimal, isolated, documented, and removable. Do not introduce disproportionate complexity or enforce guarantees beyond upstream contracts in production code or tests.
- Write all repository files (including `AGENTS.md` and `.agents/`), logs, error messages, and commits in plain, concise technical English. Pair each `README.md` and `docs/` page with a concise Simplified Chinese (`*.zh-CN.md`) translation using matching heading levels. Keep replies concise, technical, and in the user's language; skip filler.
- Follow the organization [glossary](https://github.com/corgi-media/.github/blob/main/.agents/glossary.md) (local: `../.github/.agents/glossary.md`) for public names and translations. Preserve upstream API paths and wire keys. Never reference other media server projects.
- Name test files, modules, and functions by feature, behavior, platform, or scenario. Never encode review finding IDs, remediation rounds, task IDs, or development batches in test names.
- Use Conventional Commits. Never commit, tag, create remotes, or push unless explicitly requested.
- Report only checks actually run and their results, noting any skipped checks. Never leak session or prompt history into code comments, commits, or PR prose.

<!-- END CORGI-ORG-RULES -->
