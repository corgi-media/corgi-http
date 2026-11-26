# corgi-http

- Record additions to the base dependency set in [the decision log](../../.agents/decisions.md). `xtask` checks the default and SDK normal dependency graphs against separate lists of forbidden packages.
- Keep `reqwest` and `hyper` optional with `default-features = false` so applications control TLS, proxies, and redirects.
- Evaluate compatibility for callers, SDKs, and code generators and record a [decision](../../.agents/decisions.md) before changing any public contract signature.
