// Adds the web app (the repo's `pnpm build:web` output in ../dist) to the
// built site: its page is served at every address in app-pages.json, one for
// each screen, so a reload, a bookmark or a share, pairing or request link
// opens the app there. Any other address gets the site's 404. Its
// files sit beside the site's, merged file by file: the site's copy wins
// where both have one (its favicon, its .well-known/assetlinks.json).
// `pnpm deploy` builds the web app first, so /receive never ships stale.
import { cpSync, existsSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import pages from './app-pages.json' with { type: 'json' }

const app = '../dist'
const out = 'dist'
if (!existsSync(join(app, 'index.html')) || !existsSync(join(app, 'wasm'))) {
	console.error(
		'Run `pnpm build:web` in the repo root first: ../dist has no web app.'
	)
	process.exit(1)
}
for (const name of readdirSync(app)) {
	// The site's own home page stays at /.
	if (name === 'index.html') continue
	// force: false keeps the site's file wherever both builds have one.
	cpSync(join(app, name), join(out, name), { recursive: true, force: false })
}
for (const page of pages)
	cpSync(join(app, 'index.html'), join(out, `${page}.html`))
console.log(`Added the web app at /${pages.join(', /')}.`)
