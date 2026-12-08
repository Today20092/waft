// Adds the web app (the repo's `pnpm build:web` output in ../dist) to the
// built site: its page becomes /receive, where share links open, and /pair,
// where pairing links open (QR codes scanned without Waft installed), and
// /request, where request links open to send files. Its
// files sit beside the site's, merged file by file: the site's copy wins
// where both have one (its favicon, its .well-known/assetlinks.json).
// `pnpm deploy` builds the web app first, so /receive never ships stale.
// shortcut: the web app's other routes (/history, /settings…) work only by
// in-app navigation; a reload there gets the site's 404. Give it its own
// path prefix if people start bookmarking them.
import { cpSync, existsSync, readdirSync } from 'node:fs'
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
	// force: false keeps the site's file wherever both builds have one.
	cpSync(join(app, name), to, { recursive: true, force: false })
}
cpSync(join(app, 'index.html'), join(out, 'pair.html'))
cpSync(join(app, 'index.html'), join(out, 'request.html'))
console.log('Added the web app at /receive, /pair and /request.')
