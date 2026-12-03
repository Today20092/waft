// @ts-check
import { defineConfig } from 'astro/config'

export default defineConfig({
	site: 'https://usewaft.app',
	// /privacy, not /privacy/: Cloudflare's assets serve privacy.html there.
	build: { format: 'file' },
	trailingSlash: 'never',
	// Pass the scope class to child components, so a section can style the <Icon> it renders.
	scopedStyleStrategy: 'class',
	devToolbar: { enabled: false },
})
