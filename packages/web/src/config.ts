type RuntimeConfig = {
	baseUrl: string;
	disableFavicons: boolean;
	mcp: boolean;
};

const readConfig = (): RuntimeConfig | undefined => {
	if (typeof document === "undefined") return undefined;

	const text = document.getElementById("liwan-config")?.textContent;
	if (!text) return undefined;

	try {
		const config = JSON.parse(text) as Partial<RuntimeConfig>;
		if (typeof config.baseUrl !== "string") return undefined;
		return {
			baseUrl: config.baseUrl,
			disableFavicons: config.disableFavicons === true,
			mcp: config.mcp === true,
		};
	} catch {
		return undefined;
	}
};
export const runtimeConfig = readConfig();

export const basePath = runtimeConfig ? new URL(runtimeConfig.baseUrl).pathname.replace(/\/$/, "") : "";

export const appPath = (path: string) => `${basePath}${path}`;
