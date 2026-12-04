// Adds the web app (the repo's `pnpm build:web` output in ../dist) to the
// built site: its page becomes /receive, where share links open, and /pair,
// where pairing links open (QR codes scanned without Waft installed). Its
// files sit beside the site's. Site files win where both have one.
// shortcut: the web app's other routes (/history, /settings…) work only by
// in-app navigation; a reload there gets the site's 404. Give it its own
// path prefix if people start bookmarking them.
import {
	cpSync,
	existsSync,
	readdirSync,
	readFileSync,
	writeFileSync,
} from 'node:fs'
import { join } from 'node:path'

const app = '../dist'
const out = 'dist'
if (!existsSync(join(app, 'index.html')) || !existsSync(join(app, 'wasm'))) {
	console.error(
		'Run `pnpm build:web` in the repo root first: ../dist has no web app.'
	)
	process.exit(1)
}
for (const name of readdirSync(app)) {
	const to = join(out, name === 'index.html' ? 'receive.html' : name)
	if (existsSync(to) && name !== 'assets') continue
	cpSync(join(app, name), to, { recursive: true })
}
cpSync(join(app, 'index.html'), join(out, 'pair.html'))
// Cloudflare Web Analytics (cookieless page counts), only on the website copy: the same
// index.html is the desktop app's page, which must not load it. Token as in BaseLayout.astro.
const beacon = `<script defer src="https://static.cloudflareinsights.com/beacon.min.js" data-cf-beacon='{"token": "3fb77db297824df5b670d264c36a7edd"}'></script>`
for (const page of ['receive.html', 'pair.html']) {
	const file = join(out, page)
	writeFileSync(
		file,
		readFileSync(file, 'utf8').replace('</head>', `${beacon}</head>`)
	)
}
console.log('Added the web app at /receive and /pair.')
