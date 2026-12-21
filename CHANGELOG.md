# Changelog

All notable changes to this project will be documented in this file.

<!--
The format is roughly based on the output of `git-cliff` and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

- Types of changes
  - `Breaking Changes`
  - `Features`
  - `Bug Fixes`
  - `Documentation`
  - `Performance`
  - `Security`

Since this is not a library, this changelog focuses on the changes that are relevant to the end-users. For a detailed list of changes, see the commit history, which adheres to [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/). New releases are created automatically when a new tag is pushed (Commit message: chore(release): vX.X.X).
-->

## [Unreleased]

### Features

- Added optional MCP server (can be enabled via `mcp.enabled` / `LIWAN_MCP_ENABLED`)
- Added `session_auto_renew` to automatically extend MCP connections and browser sessions.
- Added dashboard funnels for measuring conversion and drop-off, plus read-only funnel and journey reports through MCP.

### Bug Fixes

- Removed the dashboard world map's lens effect to address rendering issues in Safari.

## [v1.9.0] - 2026-12-01

### Features

- Added Display Name changes, session management and account deletion to the settings
- Dashboard date range can now be compared with the previous period, last week, last year, or a custom start date. See the comparison in graphs, summary metrics, and breakdowns.
- Added per-page live visitor counts breakdowns
- Added pagination to Dashboard report cards
- Improved the settings, dashboard layout and world map
- Switched the web interface to Google Sans Flex
- Switched to Font Awesome brand icons and added logos for Microsoft Edge and Windows
- Updated to DuckDB 2.0.1. Upgrading the event database's storage format is optional. To upgrade it, stop Liwan and run `liwan upgrade-duckdb`.
- Added DuckDB settings for periodic checkpoints (`checkpoint_interval`, off by default), automatic checkpoints based on write-ahead log size (`checkpoint_threshold`), and query spill storage (`temp_directory` and `max_temp_directory_size`).

### Bug Fixes

- Reduced loading flashes when opening settings and project dashboards.
- Improved session and visit duration calculations, including when pageviews share a timestamp.
- Fixed custom property presence filters for events with no properties.
- Improved handling of daylight saving transitions in dashboard graphs and daily visitor grouping.
- Kept GeoIP lookups available during MaxMind database updates and allowed failed updates to retry.

### Breaking Changes

- `session_duration` (`LIWAN_SESSION_DURATION`) no longer accepts months or years. Use a fixed duration such as `30d` instead.

## [v1.8.2] - 2026-10-29

### Bug Fixes

- Fixed automatic MaxMind database updates failing when metadata contains numeric timestamps.

## [v1.8.1] - 2026-10-23

### Security

- Updated TLS root certificates to remove distrusted eMudhra certificate authorities and updated `zip` following a reported CVE. Neither issue is known to affect Liwan directly.

### Other

- Updated other Rust and JavaScript dependencies.

## [v1.8.0] - 2026-10-17

### Breaking Changes

- Direct per-user project assignments no longer grant access. Reassign users to teams to restore private-project access.
- The tracker npm package is moving from `liwan-tracker` to `@liwan.dev/tracker`. Update package dependencies and imports. The old package remains available but will not receive new releases.

### Features

- Bounce-rate and average-time metrics now omit low-sample values from summary cards and breakdowns, with configurable minimum counts under `[limits]`.
- Added support for custom events
- Added support for custom properties
- Added tracker-wide custom properties and a hook to customize events before sending them
- Added authenticated batch event ingestion endpoint
- Added API key management UI
- Added a configurable maximum session duration
- Added drag-to-select custom date ranges on project graphs with automatic resolution and double-click undo
- Added selectable hourly, daily, weekly, and monthly dashboard graph intervals
- Added left and right arrow keyboard shortcuts for navigating dashboard date ranges
- Added teams for assigning project read access to groups of users
- Added internal project visibility for all signed-in users
- Added automatic team assignment for new SSO accounts
- Added support for hosting Liwan under a sub-path in `base_url`
- Added configurable dashboard footer links and custom HTML in the page head
- Various UI improvements and tweaks, no longer using PicoCSS

## [v1.7.0] - 2026-09-13

### Breaking Changes

Client IP detection now defaults to `X-Forwarded-For` from IPv4 and IPv6 loopback proxies only. Use `trusted_headers` (`LIWAN_TRUSTED_HEADERS`) to configure different headers and `trusted_proxies` (`LIWAN_TRUSTED_PROXIES`) to configure other proxy addresses or networks.

For Docker deployments where the reverse proxy connects to Liwan through a Docker bridge, add the bridge subnet to `trusted_proxies`, for example `trusted_proxies = ["172.17.0.0/16"]`. If only trusted systems can connect to Liwan over an isolated network, you can set `trusted_proxies = "*"` instead.

Without this configuration, forwarded client addresses from these proxies are ignored. This affects visitor grouping, GeoIP lookup, and rate limits for login and event requests. See the [configuration reference](https://liwan.dev/reference/configuration/) for details.

### Features

- Added external authentication with OpenID Connect, Google, and Microsoft Entra ID, including optional user creation and provider access restrictions
- Improved visit duration accuracy by tracking page exits
- Added client IP header presets for Akamai, Cloudflare, CloudFront, Fastly, and Fly
- Added GeoIP header mappings and presets for Akamai, Cloudflare, CloudFront, Netlify, and Vercel, with MaxMind results taking precedence when available
- Added `*` support for `trusted_proxies` to trust forwarding headers from any direct peer
- Tracker requests now avoid CORS preflight requests by sending JSON as `text/plain` and the event API accepts tracker JSON regardless of content type

### Security

- Added configurable resource limits for reports
- Rate limits now use configured client IP headers when requests come from a trusted reverse proxy
- Onboarding tokens are now validated in constant time and consumed atomically when creating the initial administrator

### Other

- Removed the redundant `use_forward_headers` option

## [v1.6.0] - 2026-06-20

### Features

- Added global and per-entity collection settings for visitor grouping, geolocation detail, session metrics, UTM parameters, and data retention
- Added ingest drop rules to discard matching events before they are stored
- Added project display settings to show or hide metrics and dimensions per project
- Added unlisted project visibility
- Added a pruning tool to apply retention and collection settings to historical data

### Bug Fixes

- Fixed bounce rate deltas so lower bounce rates are shown as an improvement
- Fixed the account settings form to avoid React form action runtime errors
- Fixed some crawler user-agents that were not being filtered out correctly
- Tracking snippets now use the configured `base_url` instead of the current browser origin

### Other

- Renamed the internal `visitor_id` event column to `visitor_group_id` to better describe how repeat visits are grouped
- Existing installs are migrated automatically with collection settings that preserve the previous default behavior
- Updated to the latest version of DuckDB (1.5.4)

## [v1.5.0] - 2026-06-15

### Features

- Added new `trusted_headers`, `trusted_proxies`, and `use_forward_headers` config options
- Added new entry page and exit page dimensions
- Added new screen width and orientation dimensions
- New timezone-aware graphs with improved accuracy

### Bug Fixes

- Fixed error when both `listen` and `port` config options are set
- Added retry logic when opening the DuckDB database to handle potential locking issues on startup (e.g. when the database is being updated by another process or when using a shared network drive)
- Fixed an issue where users with invalid session tokens would show up in the UI as logged in

### Other

- Events are now rate-limited to 2 per second (with a burst of up to 10)
- Added `?ref` / `?referrer` / `?source` as fallbacks for UTM source
- UTM parameters are now extracted on the server side
- Updated to the latest version of DuckDB (1.5.2)
- Improved filtering out invalid referrers
- Improved world map rendering & graph for bounce rate metric
- Improved UI error messages / loading states

## [v1.4.0] - 2026-03-14

- Updated to the latest version of DuckDB (1.5.0)
- GeoIP database now automatically reloads if it has been updated on disk / fixed an issue where the GeoIP database would not be updated on the first boot
- Switched to using `axum` as the web framework and `ua-parser` for user-agent parsing
- Added new `listen` configuration option to specify the address and port to listen on (can be a socket address or just a port number). The old `port` option is still supported for backwards compatibility.
- Some small UI improvements and optimizations
- Container image is now based on `distroless`

**The container now runs as a non-root user (UID 1000).**

If you map a folder to `/data` and encounter permission issues, ensure it’s owned by UID `1000` (e.g. `chown 1000:1000 ./data`) or has appropriate permissions (e.g. `chmod 777 ./data`). You can also override the UID used by Liwan when starting the container by setting the `--user` flag (e.g. `docker run --user 0 ...` to keep the old behavior).

## [v1.3.0] - 2025-10-12

- Updated to the latest version of DuckDB (1.4)
- Graceful shutdown on SIGINT and SIGTERM
- `X86-64-v3` is now the default target architecture for `x86_64` Linux builds

## [v1.2.1] - 2025-06-21

- Full dimension values are now shown when hovering over the dimension in the table
- Updated dependencies & switched to the upstream of DuckDB
- Now using Jemalloc as the default memory allocator for improved performance and memory usage

## [v1.2.0] - 2025-05-19

- Liwan has been relicensed under the terms of the **Apache-2.0** license (this also applies to all previous versions)
- Updated to the latest version of DuckDB (1.2)
- Updated list of referrer spammers, user-agents and site icons
- Ellipsis for long URLs in the UI
- Overall performance improvements and memory usage optimizations

## [v1.1.1] - 2025-05-19

- Force duckdb to always checkpoint the database after shutting down. This is required for upgrading to the latest version of duckdb in liwan 1.2, which has issues loading the old checkpoint files when using musl libc.

## [v1.1.0] - 2024-12-28

- Improved query caching to prevent unnecessary database queries
- Added Country Code to Google Referrer URLs
- Improved Multi-User Support (Non-admin users can now be granted access to specific projects)

## [v1.0.0] - 2024-12-06

### Features

- **UTM parameters**: Added support for UTM parameters. You can filter and search by UTM source, medium, campaign, content, and term. ([#13](https://github.com/explodingcamera/liwan/pull/13))
- **New Date Ranges**: Fully reworked date ranges. Data is more accurate and consistent now, and you can move to the next or previous time range. Also includes some new time ranges like `Week to Date` and `All Time`. You can now also select a custom date range to view your data. ([97cdfce](https://github.com/explodingcamera/liwan/commit/97cdfce509ed2fd2fd74b23c73726a5e01b7b288), [391c580](https://github.com/explodingcamera/liwan/commit/391c580c926e2b4ca250e08bbe725210774d99b2))
- **UI Improvements**: A lot of small improvements to the UI for better polish and usability.
- **New Metrics**: Added new metrics: `Bounce Rate`, `Average Time on Page` ([97cdfce](https://github.com/explodingcamera/liwan/commit/97cdfce509ed2fd2fd74b23c73726a5e01b7b288))
- **Favicons can be disabled**: You can now disable fetching favicons from DuckDuckGo (`config.toml` setting: `disable_favicons`) ([2100bfe](https://github.com/explodingcamera/liwan/commit/2100bfe6ba868b59d2b383220f22b0dbf23a6712))
- **New Graphs**: Graphs are now custom-built using d3 directly to improve performance and flexibility. ([eb1415d](https://github.com/explodingcamera/liwan/commit/eb1415d6bdf6d3be9509b0b4fa743b6f112b2c0a))

### Bug Fixes

- Fixed a potential panic when entities are not found in the database ([`31405a7`](https://github.com/explodingcamera/liwan/commit/31405a721dc5c5493098e211927281cca7816fec))
- Fixed issues with the `Yesterday` Date Range ([`76278b57`](https://github.com/explodingcamera/liwan/commit/76278b579c5fe1557bf1c184542ed6ed2aba57cd))
- Fixed issue with NaN values in the bounce rate metric ([eb1415d](https://github.com/explodingcamera/liwan/commit/eb1415d6bdf6d3be9509b0b4fa743b6f112b2c0a))

### Other

- Removed Sessions and Average Views per Session metrics. They were not accurate and were removed to avoid confusion.
- Added more tests & improved API performance ([`95d95d0`](https://github.com/explodingcamera/liwan/commit/95d95d0f4670d20a6fa4fc6a7f4b17e4b1854391))

## [v0.1.1] - 2024-09-24

### Performance

- **Database indexes**: Removed unnecessary indexes to improve performance and reduce disk usage ([`6191a72`](https://github.com/explodingcamera/liwan/commit/6191a72f08e8659237bc6c22139bde94432f66bb))

## [v0.1.0] - 2024-09-18

This is the first full release of Liwan.
All essential features for web analytics are now available, including:

- Live tracking of page views
- Geolocation of visitors
- Automatic GeoIP database updates
- Basic user management
- Filtering and searching
- Multiple tracking dimensions: URL, referrer, browser, OS, device type, country, and city
- Multiple metrics: page views, unique visitors, sessions, and average views per session
- Multiple date ranges (custom date ranges are coming soon!)
- Documentation and a simple setup guide at [liwan.dev](https://liwan.dev)
- A simple and clean UI
