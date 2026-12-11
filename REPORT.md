# HTTPS proxy support

Done: added explicit per-printer HTTP CONNECT proxy configuration for HTTPS
OctoPrint, Moonraker (REST and WebSocket), Duet/Duet SBC, and Repetier-Server.
The shared tunnel uses bounded headers and a three-second deadline, distinguishes
407/403/502 failures, and never includes proxy replies, addresses, or credentials
in errors. Printer TLS verification and crate::tls_provider() remain unchanged.
Unsupported printer kinds reject proxy configuration.

This checkout had no existing forward-proxy support or claimed unsupported-proxy
sentence; existing references described reverse proxies. The new setting is
explicit rather than implicitly reading environment variables. HTTPS here means
CONNECT to HTTPS printer endpoints; TLS to the proxy itself is not supported.

Tests added: loopback CONNECT helper in tests/helpers, verified TLS success and
untrusted certificate rejection through the tunnel, 407/403/502 refusals, timeout,
and error credential redaction. Tests run as library unit tests to exercise the
private tunnel and inject synthetic certificate trust without changing system trust.

Docs: updated docs/print.md, docs/print-api.md, and changelog.d/https-proxy.md.
README table unchanged because no command or backend was added.

Checks passed: cargo fmt --all; cargo fmt --all -- --check;
python3 scripts/changelog.py check; git diff --check.

Testing blocked: buildq run --detach print <worktree> -- cargo test -p dutchman-print
was refused because the worktree is not under ~/Documents/GitHub. The prescribed
retry using project dutchman was refused by public-code CI policy. No job started,
so there is no job to wait for. Compilation, tests, and Clippy remain for draft PR
CI; no direct Cargo build or test was run on fleet.
