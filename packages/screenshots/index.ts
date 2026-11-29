import { join } from "node:path";
import { $ } from "bun";
import puppeteer from "puppeteer-core";

const screenshotStyles = "html { scrollbar-gutter: auto; scrollbar-width: none; }";
const compactStyles = `
	header.page-shell { padding-block: var(--page-gutter) 0.5rem; }
	header.page-shell nav { min-height: 0; }
	.geocard { margin-bottom: var(--page-gutter); }
`;
const fullPageStyles = `
	main.page-shell { padding-bottom: var(--page-gutter); }
	body > footer.footer { display: none; }
`;
const cornerRadius = 28;
const viewport = { width: 1100, height: 1360 };
const imageDirectory = join(__dirname, "../../data/images");

async function addRoundedCorners(imagePath: string, radius: number) {
	const dimensions = (await $`magick identify -format %w,%h ${imagePath}`.text()).trim();
	const [widthText, heightText] = dimensions.split(",");
	const width = Number(widthText);
	const height = Number(heightText);

	if (!Number.isFinite(width) || !Number.isFinite(height)) {
		throw new Error(`Unable to detect dimensions for ${imagePath}`);
	}

	const maskPath = `${imagePath}.mask.png`;
	const outputPath = `${imagePath}.rounded.png`;
	const drawCommand = `roundrectangle 0,0,${width - 1},${height - 1},${radius},${radius}`;

	await $`magick -size ${width}x${height} xc:none -fill white -draw ${drawCommand} ${maskPath}`;
	await $`magick ${imagePath} ${maskPath} -alpha off -compose CopyOpacity -composite ${outputPath}`;
	await $`mv ${outputPath} ${imagePath}`;
	await $`rm ${maskPath}`;
}

const executablePath = Bun.which("google-chrome") ?? Bun.which("google-chrome-stable");
if (!executablePath) throw new Error("google-chrome or google-chrome-stable not found on PATH");
await using browser = await puppeteer.launch({ executablePath });
const captures = [
	["liwan-desktop.png", false, "compact"],
	["liwan-desktop-dark.png", true, "compact"],
	["liwan-desktop-full-dark.png", true, "full"],
	["liwan-hero.png", false, "wide"],
	["liwan-hero-dark.png", true, "wide"],
	["liwan-hero-mobile.png", false, "mobile"],
	["liwan-hero-mobile-dark.png", true, "mobile"],
] as const;
for (const [name, darkMode, layout] of captures) {
	const page = await browser.newPage();
	const captureViewport =
		layout === "wide"
			? { width: 1360, height: 1020 }
			: layout === "mobile"
				? { width: 390, height: 740, deviceScaleFactor: 2 }
				: viewport;
	await page.setViewport(captureViewport);
	await page.emulateMediaFeatures([
		{ name: "prefers-color-scheme", value: darkMode ? "dark" : "light" },
		{ name: "prefers-reduced-motion", value: "reduce" },
	]);
	// Apply capture styles before the dashboard measures its charts.
	await page.evaluateOnNewDocument(
		(styles) => {
			const sheet = new CSSStyleSheet();
			sheet.replaceSync(styles);
			document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
		},
		`${screenshotStyles} ${layout === "full" ? fullPageStyles : layout === "mobile" ? "" : compactStyles}`,
	);
	await page.goto("https://demo.liwan.dev/p/liwan.dev", { waitUntil: "networkidle2" });
	await page.waitForSelector(".geocard", { visible: true });
	await page.evaluate(async () => {
		await document.fonts.ready;
	});
	if (layout === "wide") {
		await page.evaluate(() => {
			const range = [...document.querySelectorAll("button")].find(
				(button) => button.textContent.trim() === "Last 30 Days",
			);
			if (!range) throw new Error("Could not find the dashboard date range button");
			range.click();
		});
		await page.waitForFunction(() => {
			const compare = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
				(item) => item.textContent.trim() === "Compare",
			);
			if (!compare) return false;
			compare.click();
			return true;
		});
		await page.waitForFunction(() => Boolean(document.querySelector("#comparison-line")?.getAttribute("d")));
		await page.evaluate(() => {
			if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
		});
		await page.mouse.move(0, 0);
	}

	const imagePath = join(imageDirectory, name);
	if (layout !== "compact") {
		await page.screenshot({ path: imagePath, fullPage: true });
	} else {
		const height = await page.$eval(".geocard", (card) =>
			Math.ceil(card.getBoundingClientRect().bottom + Number.parseFloat(getComputedStyle(card).marginBottom)),
		);
		await page.screenshot({ path: imagePath, clip: { x: 0, y: 0, width: viewport.width, height } });
	}
	await page.close();
	if (layout === "compact" || layout === "full") await addRoundedCorners(imagePath, cornerRadius);
}

const preview = await browser.newPage();
await preview.setViewport({ width: 1280, height: 640 });
await preview.goto(new URL("./preview.html", import.meta.url).href, { waitUntil: "networkidle2" });
await preview.evaluate(async () => {
	await document.fonts.ready;
	await Promise.all(Array.from(document.images, (image) => image.decode()));
});
await preview.screenshot({ path: join(imageDirectory, "liwan-social-preview.png") });
