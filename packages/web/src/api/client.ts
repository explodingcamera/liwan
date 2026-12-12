import type { OASClient } from "fets";

import { appPath } from "@/config";
import type { DashboardSpec } from "@/constants";

type RequestParams = {
	params?: Record<string, string>;
	query?: Record<string, string | number | boolean>;
	json?: unknown;
	signal?: AbortSignal | null;
};

const request = async (path: string, method: string, { params, query, json, signal }: RequestParams = {}) => {
	method = method.toUpperCase();
	for (const [key, value] of Object.entries(params ?? {})) {
		if (value) path = path.replace(`{${key}}`, encodeURIComponent(value));
	}
	if (query) {
		const search = new URLSearchParams();
		for (const [key, value] of Object.entries(query)) search.set(key, String(value));
		if (search.size > 0) path += `?${search}`;
	}

	const res = await fetch(appPath(path), {
		method,
		credentials: "same-origin",
		headers: json ? { "Content-Type": "application/json" } : {},
		body: json ? JSON.stringify(json) : undefined,
		signal,
	});

	if (
		(path === "/api/internal/me" && method === "GET" && (res.ok || res.status === 401)) ||
		(path === "/api/internal/me" && method === "PATCH" && res.ok)
	) {
		window.dispatchEvent(new Event("liwan:profile-change"));
	}
	if (!res.ok) {
		const body = await res.json().catch(() => undefined);
		const message = typeof body?.message === "string" && body.message.trim() ? body.message : res.statusText;
		return Promise.reject({ status: res.status, message: message || `Request failed (${res.status})` });
	}
	return res;
};

// Minimal client based on fets' `createClient`, supporting `params`, `query`, and `json`.
// fets is only used for types, its runtime pulls in qs and other dependencies we don't need.
export const api = new Proxy({} as OASClient<DashboardSpec>, {
	get: (_, path: string) =>
		new Proxy(
			{},
			{
				get: (_, method: string) => (requestParams?: RequestParams) => {
					const response = request(path, method, requestParams);
					return Object.assign(response, { json: () => response.then((res) => res.json()) });
				},
			},
		),
});
