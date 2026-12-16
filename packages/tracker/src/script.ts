declare global {
	interface Window {
		__liwan_loaded?: boolean;
	}
	/** Default properties included with subsequent events. Set before loading the script to include the first pageview. */
	var liwanProperties: EventProperties | undefined;
	/** Transform a normalized event payload before it is sent. Not called for exit signals. */
	var liwanTransformEvent: ((payload: EventPayload) => EventPayload) | undefined;
}

/** Normalized event sent to the API. The event transformer can edit this before it is sent. */
export type EventPayload = {
	/** Event name, such as `pageview` or `signup`. */
	name: string;
	/** Entity associated with the event. */
	entity_id?: string;
	/** Page URL with unrecognized query parameters and the fragment removed. */
	url: string;
	/** Referrer supplied by the caller or the document. */
	referrer?: string;
	/** Screen-width bucket, when available in the browser. */
	screen_width?: string;
	/** Screen orientation, when available in the browser. */
	orientation?: string;
	/** Global defaults merged with event-specific properties. */
	properties?: EventProperties;
	/** Marks a pageview exit signal. */
	exit?: boolean;
};

export type EventProperties = Record<string, string | number | boolean | null | undefined>;

export type EventOptions = {
	/**
	 * The URL of the page where the event occurred.
	 *
	 * If not provided, the current page URL with only attribution query parameters preserved will be used.
	 */
	url?: string;

	/**
	 * The referrer of the page where the event occurred.
	 *
	 * If not provided, `document.referrer` will be used if available.
	 */
	referrer?: string;

	/**
	 * The API endpoint to send the event to.
	 *
	 * If not provided, either the `data-api` attribute or the url where the script is loaded from will be used.
	 * Required in server-side environments.
	 */
	endpoint?: string;

	/**
	 * The entity that the event is associated with.
	 *
	 * If not provided, the `data-entity` attribute will be used.
	 * Required for custom events.
	 */
	entity?: string;

	/**
	 * Whether to send a pageview exit signal when the page becomes hidden.
	 *
	 * Defaults to `true`. Ignored for custom events and in server-side environments.
	 */
	exit?: boolean;

	/**
	 * Custom properties to send with the event.
	 */
	properties?: EventProperties;
};

const noWindow = typeof window === "undefined";
let scriptEl: HTMLScriptElement | null = null;
let endpoint: string | null = null;
let entity: string | null = null;
let referrer: string | null = null;
let defaultExit = true;
let currentExit: { endpoint: string; payload: EventPayload; startedAt: number; acknowledged: boolean } | null = null;
let exitListenerInstalled = false;
let exitSentWhileHidden = false;
let hiddenAt: number | undefined;
const MIN_EXIT_AGE_MS = 1000;

if (typeof document !== "undefined") {
	scriptEl =
		document.querySelector<HTMLScriptElement>(`script[src^="${import.meta.url}"][data-entity]`) ??
		document.querySelector<HTMLScriptElement>("script:not([src])[data-api][data-entity]");

	endpoint = scriptEl?.getAttribute("data-api") || (scriptEl?.src && new URL("api/event", scriptEl.src).href) || null;

	entity = scriptEl?.getAttribute("data-entity") || null;
	referrer = document.referrer;
	defaultExit = scriptEl?.getAttribute("data-exit") !== "false";
}

const log = (message: string) => console.info(`[liwan]: ${message}`);
const ignore = (reason: string) => log(`Ignoring event: ${reason}`);
const reject = (message: string) => {
	throw new Error(`Failed to send event: ${message}`);
};
const logError = (error: unknown) => log(error instanceof Error ? error.message : String(error));

// text/plain avoids preflight requests, keepalive lets the request finish while the page unloads
const post = (url: string, payload: EventPayload) =>
	fetch(url, {
		method: "POST",
		credentials: "omit",
		headers: { "Content-Type": "text/plain;charset=UTF-8" },
		keepalive: true,
		priority: payload.exit ? undefined : "low",
		body: JSON.stringify(payload),
	});

const sendCurrentExit = () => {
	if (
		hiddenAt === undefined ||
		!currentExit?.acknowledged ||
		exitSentWhileHidden ||
		hiddenAt - currentExit.startedAt < MIN_EXIT_AGE_MS
	)
		return;
	exitSentWhileHidden = true;

	void post(currentExit.endpoint, { ...currentExit.payload, properties: undefined, exit: true }).catch(logError);
};

const installExitListener = () => {
	if (exitListenerInstalled || noWindow) return;
	exitListenerInstalled = true;

	if (document.visibilityState === "hidden") hiddenAt = performance.now();

	document.addEventListener("visibilitychange", () => {
		if (document.visibilityState !== "hidden") {
			hiddenAt = undefined;
			exitSentWhileHidden = false;
			return;
		}
		hiddenAt ??= performance.now();
		sendCurrentExit();
	});
};

const ATTRIBUTION_QUERY_PARAMS = [
	"utm_campaign",
	"utm_content",
	"utm_medium",
	"utm_source",
	"utm_term",
	"campaign",
	"content",
	"medium",
	"source",
	"term",
	"ref",
	"referrer",
	"referer",
];

const sanitizeUrl = (value: string) => {
	const url = !noWindow ? new URL(value, location.href) : new URL(value);
	const params = new URLSearchParams();

	for (const [key, paramValue] of url.searchParams) {
		if (ATTRIBUTION_QUERY_PARAMS.includes(key)) {
			params.append(key, paramValue);
		}
	}

	url.search = params.toString();
	url.hash = "";
	return url.toString();
};

/** Set default properties for subsequent events. Pass `null` to remove a property. */
export function setProperties(properties: EventProperties): void {
	const defaults = { ...globalThis.liwanProperties };
	for (const [key, value] of Object.entries(properties)) {
		if (value == null) delete defaults[key];
		else defaults[key] = value;
	}
	globalThis.liwanProperties = defaults;
}

/**
 * Sends an event to the Liwan API.
 *
 * @param name The name of the event. Defaults to "pageview".
 * @param options Additional options for the event. See {@link EventOptions}.
 * @returns A promise that resolves when the event has been sent
 * @throws If {@link EventOptions.endpoint} is not provided in server-side environments.
 *
 * @example
 * ```ts
 * // Send a pageview event
 * await event("pageview", {
 *   url: "https://example.com",
 *   referrer: "https://google.com",
 *   endpoint: "https://liwan.example.com/api/event"
 * });
 * ```
 */
export async function event(name: string = "pageview", options?: EventOptions): Promise<void> {
	const endpoint_url = options?.endpoint || endpoint;
	if (!endpoint_url) return reject("endpoint is required");
	if (!noWindow && localStorage?.getItem("disable-liwan")) return ignore("localStorage flag");
	if (
		!noWindow &&
		(/^localhost$|^127(?:\.\d+){0,2}\.\d+$|^(?:\[::1\]|::1)$/.test(location.hostname) || location.protocol === "file:")
	)
		return ignore("localhost");

	const w = !noWindow ? window.screen?.width : undefined;

	// biome-ignore format: more readable this way
	const screen_width =
        w == null ? undefined :
        w < 480 ? "xs" :
        w < 768 ? "sm" :
        w < 1024 ? "md" :
        w < 1280 ? "lg" :
        w < 1536 ? "xl" :
        "2xl";

	const url = options?.url || (!noWindow ? location.href : null);
	if (!url) return reject("url is required");

	let payload: EventPayload = {
		name,
		properties: { ...globalThis.liwanProperties, ...options?.properties },
		entity_id: options?.entity || entity || undefined,
		referrer: options?.referrer || referrer || undefined,
		url: sanitizeUrl(url),
		screen_width,
		orientation: noWindow
			? undefined
			: window.screen.orientation?.type.startsWith("portrait")
				? "portrait"
				: "landscape",
	};
	if (globalThis.liwanTransformEvent) {
		payload = globalThis.liwanTransformEvent(payload);
	}
	const trackExit = !noWindow && payload.name === "pageview" && (options?.exit ?? defaultExit);
	const exit = trackExit
		? { endpoint: endpoint_url, payload, startedAt: performance.now(), acknowledged: false }
		: null;
	if (!noWindow && (name === "pageview" || payload.name === "pageview")) {
		currentExit = exit;
		exitSentWhileHidden = false;
	}
	if (exit) installExitListener();
	const response = await post(endpoint_url, payload);

	if (!response.ok) {
		reject(`${response.status} ${response.statusText}`.trim());
	}

	if (exit && currentExit === exit) {
		exit.acknowledged = true;
		sendCurrentExit();
	}
}

/**
 * Starts automatically tracking pageviews.
 *
 * Sends an initial pageview immediately and tracks subsequent client-side
 * navigations using the Navigation API when available, with `popstate` as a fallback.
 *
 * Calling this function marks Liwan as loaded through `window.__liwan_loaded`.
 * Subsequent calls are ignored.
 *
 * @param options Options passed to each pageview event.
 *
 * @example
 * ```ts
 * import { trackPageviews } from "@liwan/tracker";
 *
 * trackPageviews({
 *   endpoint: "https://analytics.example.com/api/event",
 *   entity: "example",
 * });
 * ```
 */
export const trackPageviews = (options?: EventOptions): void => {
	if (window.__liwan_loaded) {
		log("Pageview tracking already started");
		return;
	}
	window.__liwan_loaded = true;
	let lastPage: string | undefined;

	const page = () => {
		if (lastPage === location.pathname) return;
		lastPage = location.pathname;

		void event("pageview", options).catch(logError);
	};

	if (window.navigation) {
		// baseline since Jan 2026
		window.navigation.addEventListener("currententrychange", () => page());
	} else {
		// not the best fallback but most browsers support the new Navigation API
		window.addEventListener("popstate", () => page());
	}

	// initial pageview
	page();
};

if (!noWindow && !window.__liwan_loaded && scriptEl) {
	trackPageviews();
}
