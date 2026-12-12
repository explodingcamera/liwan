import path from "node:path";
import react from "@astrojs/react";
import type { AstroIntegration } from "astro";
import { defineConfig, fontProviders } from "astro/config";
import license from "rollup-plugin-license";

const dirname = path.dirname(new URL(import.meta.url).pathname);

const backend = "http://localhost:9042";

function setPrerender(): AstroIntegration {
	let isDev = false;
	return {
		name: "set-prerender",
		hooks: {
			"astro:config:setup": ({ command }) => {
				isDev = command === "dev";
			},
			"astro:route:setup": ({ route }) => {
				if (
					isDev &&
					(route.component.endsWith("/pages/p/[...project].astro") ||
						route.component.endsWith("/pages/settings/projects/[projectId].astro") ||
						route.component.endsWith("/pages/settings/entities/[entityId].astro") ||
						route.component.endsWith("/pages/settings/api-keys/[keyId].astro") ||
						route.component.endsWith("/pages/settings/teams/[teamId].astro") ||
						route.component.endsWith("/pages/settings/users/[username].astro"))
				) {
					route.prerender = false;
				}
			},
		},
	};
}

// https://astro.build/config
export default defineConfig({
	build: { assets: "_assets" },
	fonts: [
		{
			provider: fontProviders.fontsource(),
			name: "Google Sans Flex",
			cssVariable: "--font-google-sans-flex",
			display: "block",
			weights: ["400 700"],
			styles: ["normal"],
			subsets: ["latin", "latin-ext"],
		},
	],
	vite: {
		experimental: {
			renderBuiltUrl() {
				return { relative: true };
			},
		},
		server: {
			proxy: {
				"/api": {
					target: backend,
					changeOrigin: true,
					cookieDomainRewrite: "localhost:4321",
					configure: (server) => {
						server.on("proxyReq", (request, incoming) => {
							const host = incoming.headers.host ?? "";
							if (/^(localhost|127\.0\.0\.1):\d+$/.test(host) && incoming.headers.origin === `http://${host}`) {
								request.setHeader("Origin", backend);
							}
						});
					},
				},
				"/auth/oidc": { target: backend, changeOrigin: true },
			},
		},
		plugins: [
			license({
				thirdParty: {
					allow:
						"(MIT OR Apache-2.0 OR ISC OR BSD-2-Clause OR BSD-3-Clause OR 0BSD OR CC0-1.0 OR Unlicense OR (CC-BY-4.0 AND MIT))",
					output: {
						file: path.join(dirname, "../../", "data", "licenses-npm.json"),
						template: (dependencies) => JSON.stringify(dependencies),
					},
				},
			}),
		],
	},
	integrations: [react({ compiler: true }), setPrerender()],
	redirects: {
		"/settings": "/settings/projects",
	},
});
