import { expect, spyOn, test } from "bun:test";

const mockFetch = (
	requests: unknown[],
	respond: () => Response | Promise<Response> = () => new Response(null, { status: 200 }),
) => {
	const preconnect = globalThis.fetch.preconnect;
	return spyOn(globalThis, "fetch").mockImplementation(
		Object.assign(
			async (_url: Parameters<typeof fetch>[0], init?: Parameters<typeof fetch>[1]) => {
				expect(init?.credentials).toBe("omit");
				const payload = JSON.parse(String(init?.body));
				expect(init?.priority).toBe(payload.exit ? undefined : "low");
				requests.push(payload);
				return respond();
			},
			{ preconnect },
		),
	);
};

const mockBrowser = (values: Record<string, unknown>) => {
	const globals = [...Object.keys(values), "window", "__liwan_loaded"];
	const originalGlobals = globals.map((name) => Object.getOwnPropertyDescriptor(globalThis, name));
	Object.assign(globalThis, values, { window: globalThis });
	return () => {
		for (const [index, name] of globals.entries()) {
			const descriptor = originalGlobals[index];
			if (descriptor) Object.defineProperty(globalThis, name, descriptor);
			else Reflect.deleteProperty(globalThis, name);
		}
	};
};

test("global properties apply to server-side events", async () => {
	const requests: unknown[] = [];
	const fetchMock = mockFetch(requests);
	globalThis.liwanProperties = { plan: "pro" };

	try {
		const { event, setProperties } = await import("../src/script");
		await event("signup", { endpoint: "https://analytics.example/api/event", url: "https://example.com/" });
		setProperties({ plan: "team", source: "docs" });
		await event("signup", {
			endpoint: "https://analytics.example/api/event",
			url: "https://example.com/",
			properties: { plan: "enterprise", method: "email" },
		});
		setProperties({ plan: null });
		await event("signup", { endpoint: "https://analytics.example/api/event", url: "https://example.com/" });
		expect(requests).toMatchObject([
			{ properties: { plan: "pro" } },
			{ properties: { plan: "enterprise", method: "email", source: "docs" } },
			{ properties: { source: "docs" } },
		]);
		expect(requests[2]).not.toHaveProperty("properties.plan");
	} finally {
		fetchMock.mockRestore();
		delete globalThis.liwanProperties;
	}
});

test("event transformer receives normalized pageviews and custom events", async () => {
	const requests: unknown[] = [];
	const logs: string[] = [];
	const listeners = new Map<string, () => void>();
	const documentListeners = new Map<string, () => void>();
	const document = {
		referrer: "",
		visibilityState: "visible",
		querySelector: () => ({
			src: "https://analytics.example/script.js",
			getAttribute: (name: string) => (name === "data-entity" ? "example" : null),
		}),
		addEventListener: (name: string, listener: () => void) => documentListeners.set(name, listener),
	};
	const fetchMock = mockFetch(requests);
	const infoMock = spyOn(console, "info").mockImplementation((message: string) => logs.push(message));
	const time = spyOn(performance, "now").mockReturnValue(0);
	const restoreBrowser = mockBrowser({
		location: new URL("https://example.com/start"),
		localStorage: { getItem: () => null },
		document,
		addEventListener: (name: string, listener: () => void) => listeners.set(name, listener),
		screen: { width: 1200, orientation: { type: "landscape-primary" } },
	});
	globalThis.liwanProperties = { plan: "pro" };
	let transformations = 0;
	globalThis.liwanTransformEvent = (payload) => {
		transformations++;
		const path = new URL(payload.url).pathname;
		return {
			...payload,
			name: path === "/renamed" ? "signup" : payload.name,
			properties: { ...payload.properties, path, event_type: payload.name },
		};
	};

	try {
		// Load a separate instance after the server-side test imports the module without a window.
		const browserScript = "../src/script.ts?browser-test";
		const { event, trackPageviews } = (await import(browserScript)) as typeof import("../src/script");
		expect(requests).toMatchObject([
			{
				name: "pageview",
				entity_id: "example",
				screen_width: "lg",
				properties: { plan: "pro", path: "/start", event_type: "pageview" },
			},
		]);
		trackPageviews();
		expect(requests).toHaveLength(1);
		expect(logs).toEqual(["[liwan]: Pageview tracking already started"]);
		await event("signup");
		expect(requests).toMatchObject([
			{ name: "pageview", properties: { plan: "pro", path: "/start" } },
			{ name: "signup", properties: { plan: "pro", path: "/start", event_type: "signup" } },
		]);
		await event("pageview", { url: "https://example.com/manual?secret=123#frag", exit: false });
		expect(requests[2]).toMatchObject({
			name: "pageview",
			url: "https://example.com/manual",
			properties: { plan: "pro", path: "/manual" },
		});
		Object.assign(globalThis, { location: new URL("https://example.com/next") });
		listeners.get("popstate")?.();
		expect(requests[3]).toMatchObject({ name: "pageview", properties: { plan: "pro", path: "/next" } });
		time.mockReturnValue(500);
		document.visibilityState = "hidden";
		documentListeners.get("visibilitychange")?.();
		time.mockReturnValue(1500);
		await Promise.resolve();
		expect(requests).toHaveLength(4);
		document.visibilityState = "visible";
		documentListeners.get("visibilitychange")?.();
		document.visibilityState = "hidden";
		documentListeners.get("visibilitychange")?.();
		expect(requests[4]).toMatchObject({ name: "pageview", url: "https://example.com/next", exit: true });
		expect(requests[4]).not.toHaveProperty("properties");
		expect(transformations).toBe(4);
		document.visibilityState = "visible";
		documentListeners.get("visibilitychange")?.();
		await event("pageview", { url: "https://example.com/renamed" });
		expect(requests[5]).toMatchObject({ name: "signup" });
		document.visibilityState = "hidden";
		documentListeners.get("visibilitychange")?.();
		expect(requests).toHaveLength(6);
	} finally {
		fetchMock.mockRestore();
		infoMock.mockRestore();
		time.mockRestore();
		delete globalThis.liwanProperties;
		delete globalThis.liwanTransformEvent;
		restoreBrowser();
	}
});

test("only the latest acknowledged pageview can send an exit", async () => {
	const requests: unknown[] = [];
	const complete: Array<() => void> = [];
	const fetchMock = mockFetch(
		requests,
		() => new Promise<Response>((resolve) => complete.push(() => resolve(new Response(null, { status: 200 })))),
	);
	const listeners = new Map<string, () => void>();
	const document = {
		visibilityState: "visible",
		querySelector: () => null,
		addEventListener: (name: string, listener: () => void) => listeners.set(name, listener),
	};
	const time = spyOn(performance, "now").mockReturnValue(0);
	const restoreBrowser = mockBrowser({
		document,
		location: new URL("https://example.com/"),
		localStorage: { getItem: () => null },
		screen: { width: 1200 },
	});

	try {
		const script = "../src/script.ts?exit-race";
		const { event } = (await import(script)) as typeof import("../src/script");
		const endpoint = "https://analytics.example/api/event";
		const first = event("pageview", { endpoint, url: "/first" });
		time.mockReturnValue(1500);
		document.visibilityState = "hidden";
		listeners.get("visibilitychange")?.();
		expect(requests).toHaveLength(1);

		document.visibilityState = "visible";
		listeners.get("visibilitychange")?.();
		const second = event("pageview", { endpoint, url: "/second" });
		complete[1]();
		await second;
		complete[0]();
		await first;
		time.mockReturnValue(3000);
		document.visibilityState = "hidden";
		listeners.get("visibilitychange")?.();
		expect(requests[2]).toMatchObject({ url: "https://example.com/second", exit: true });

		document.visibilityState = "visible";
		listeners.get("visibilitychange")?.();
		const third = event("pageview", { endpoint, url: "/third" });
		time.mockReturnValue(4500);
		document.visibilityState = "hidden";
		listeners.get("visibilitychange")?.();
		expect(requests).toHaveLength(4);
		complete[3]();
		await third;
		expect(requests[4]).toMatchObject({ url: "https://example.com/third", exit: true });
		complete[2]();
		complete[4]();
	} finally {
		fetchMock.mockRestore();
		time.mockRestore();
		restoreBrowser();
	}
});

test("a bundled tracker waits for explicit pageview setup", async () => {
	const requests: unknown[] = [];
	const fetchMock = mockFetch(requests);
	const restoreBrowser = mockBrowser({
		location: new URL("https://example.com/"),
		screen: { width: 1200 },
		localStorage: { getItem: () => null },
		document: {
			querySelector: (selector: string) =>
				selector.startsWith("script[src^=") && !selector.includes("[data-entity]")
					? { src: "https://example.com/assets/index.js", getAttribute: () => null }
					: null,
			addEventListener: () => {},
		},
		addEventListener: () => {},
	});

	try {
		const bundledScript = "../src/script.ts?bundled-test";
		const { trackPageviews } = (await import(bundledScript)) as typeof import("../src/script");
		expect(requests).toHaveLength(0);
		trackPageviews({ endpoint: "https://analytics.example/api/event", entity: "example", exit: false });
		expect(requests).toMatchObject([{ name: "pageview", entity_id: "example" }]);
		expect(fetchMock).toHaveBeenCalledWith("https://analytics.example/api/event", expect.anything());
	} finally {
		fetchMock.mockRestore();
		restoreBrowser();
	}
});
