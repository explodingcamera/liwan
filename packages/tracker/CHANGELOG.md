# Changelog

## [1.8.2] - 2026-12-16

- Keep exit tracking tied to the latest pageview when responses arrive out of order.
- Send pageviews and custom events with a low-priority hint. Exit requests keep the browser's default priority.

## [1.8.1] - 2026-12-13

- Fixed premature pageview tracking when the tracker is bundled into an app's entry script.
- Skip exit signals when the page becomes hidden less than one second after the pageview starts.
- Omit credentials from analytics requests.
