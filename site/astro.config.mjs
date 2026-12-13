// @ts-check
import sitemap from '@astrojs/sitemap'
import tailwindcss from '@tailwindcss/vite'
import { defineConfig, envField, fontProviders } from 'astro/config'

export default defineConfig({
	site: 'https://usewaft.app',
	// /privacy, not /privacy/: Cloudflare's assets serve privacy.html there.
	build: { format: 'file' },
	trailingSlash: 'never',
	// Pass the scope class to child components, so a section can style the <Icon> it renders.
	scopedStyleStrategy: 'class',
	devToolbar: { enabled: false },
	// Pages are tiny and static: fetch the next one as soon as a link is hovered or tapped.
	prefetch: { prefetchAll: true, defaultStrategy: 'hover' },
	// The family name matches --font-sans in src/styles/tokens.css; Astro adds a metric-matched
	// fallback so the swap doesn't shift the page. Latin subset of docs/brand/fonts (SIL OFL),
	// made with fonttools pyftsubset --flavor=woff2.
	fonts: [
		{
			provider: fontProviders.local(),
			name: 'Plus Jakarta Sans',
			cssVariable: '--font-jakarta',
			fallbacks: ['ui-sans-serif', 'system-ui', 'sans-serif'],
			options: {
				variants: [
					{
						weight: '200 800',
						style: 'normal',
						src: ['./src/assets/fonts/PlusJakartaSans.woff2'],
						display: 'swap',
					},
				],
			},
		},
	],
	env: {
		schema: {
			// Raises the GitHub API rate limit for the releases collection in CI; optional locally.
			GITHUB_TOKEN: envField.string({
				context: 'server',
				access: 'secret',
				optional: true,
			}),
		},
	},
	// Code stays in the page's own colours, so it follows light and dark.
	markdown: { syntaxHighlight: false },
	// The web app under /receive is a separate build (scripts/assemble.mjs), so it isn't listed.
	integrations: [sitemap()],
	// Tailwind v4, reading the app's tokens from ../src/styles/tokens.css (see styles/global.css).
	vite: { plugins: [tailwindcss()] },
})
