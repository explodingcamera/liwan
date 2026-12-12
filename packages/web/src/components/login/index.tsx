import styles from "./login.module.css";

import type { SubmitEvent } from "react";
import { useEffect, useState } from "react";
import { faGoogle, faMicrosoft, faOpenid } from "@fortawesome/free-brands-svg-icons";

import { api } from "@/api/client";
import { queryClient } from "@/api/query";
import { BrandIcon } from "@/components/ui/brand-icon";
import { appPath, basePath } from "@/config";
import type { ExternalAuthMetadata, ExternalAuthProvider } from "@/constants";

const getReturnTo = () => {
	if (typeof window === "undefined") return appPath("/");
	const requested = new URLSearchParams(window.location.search).get("returnTo") ?? appPath("/");
	if (!requested.startsWith(`${basePath}/`) || !URL.canParse(requested, window.location.origin)) return appPath("/");

	const url = new URL(requested, window.location.origin);
	return url.origin === window.location.origin &&
		url.pathname.startsWith(`${basePath}/`) &&
		!url.pathname.startsWith("//")
		? `${url.pathname}${url.search}${url.hash}`
		: appPath("/");
};

export const ProviderLogo = ({ provider }: { provider: ExternalAuthProvider }) => {
	if (provider === "google") return <BrandIcon icon={faGoogle} color="#4285f4" />;
	if (provider === "microsoft") return <BrandIcon icon={faMicrosoft} color="#0078d7" />;
	return <BrandIcon icon={faOpenid} color="#f78c40" />;
};

const providerName = (metadata: ExternalAuthMetadata) => {
	if (metadata.provider === "google") return "Google";
	if (metadata.provider === "microsoft") return "Microsoft";
	return metadata.displayName;
};

export const LoginPage = () => {
	const [externalAuth, setExternalAuth] = useState<ExternalAuthMetadata>();
	const [error, setError] = useState<string>();
	const [isSubmitting, setIsSubmitting] = useState(false);

	useEffect(() => {
		if (new URLSearchParams(window.location.search).get("externalAuthError") === "1") {
			setError("External sign-in failed. Please try again.");
		}

		let active = true;
		api["/api/internal/auth/providers"]
			.get()
			.json()
			.then((metadata) => {
				if (active && metadata.enabled) setExternalAuth(metadata);
			})
			.catch(() => {});
		return () => {
			active = false;
		};
	}, []);

	const handleSubmit = async (event: SubmitEvent<HTMLFormElement>) => {
		event.preventDefault();
		setError(undefined);
		setIsSubmitting(true);

		const { username, password } = Object.fromEntries(new FormData(event.currentTarget)) as {
			username: string;
			password: string;
		};

		try {
			await api["/api/internal/auth/login"].post({ json: { username, password } });
			queryClient.clear();
			window.location.href = getReturnTo();
		} catch {
			setError("Invalid username or password");
			setIsSubmitting(false);
		}
	};

	return (
		<section className={styles.page}>
			<h1>Sign in</h1>
			{externalAuth && (
				<div>
					<a
						className={`button-secondary ${styles.externalAuth}`}
						href={appPath(`/auth/oidc/start?${new URLSearchParams({ return_to: getReturnTo() })}`)}
					>
						<span className={styles.providerIcon}>
							<ProviderLogo provider={externalAuth.provider} />
						</span>
						Continue with {providerName(externalAuth)}
					</a>
					<div className={styles.separator}>or</div>
				</div>
			)}
			<form className={styles.form} onSubmit={handleSubmit}>
				<input
					type="text"
					name="username"
					placeholder="Username"
					aria-label="Username"
					autoComplete="username"
					required
				/>
				<input
					type="password"
					name="password"
					placeholder="Password"
					aria-label="Password"
					autoComplete="current-password"
					required
				/>
				<button type="submit" disabled={isSubmitting}>
					{isSubmitting ? "Signing in..." : "Login"}
				</button>
				{error && (
					<article className={styles.error} role="alert" aria-live="assertive">
						{error}
					</article>
				)}
			</form>
		</section>
	);
};
