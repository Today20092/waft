// Copies Fluent Emoji Flat SVGs into public/emoji and writes the face picker's
// search index (src/assets/emoji.json).
// Fluent Emoji, © Microsoft, MIT: https://github.com/microsoft/fluentui-emoji
//
//   git clone --depth 1 --filter=blob:none --sparse https://github.com/microsoft/fluentui-emoji.git <dir>
//   git -C <dir> sparse-checkout set --no-cone '/assets/*/metadata.json' '/assets/*/Flat/*' '/assets/*/Default/Flat/*' '/LICENSE'
//   node scripts/fluent-emoji.mjs <dir>
import fs from 'node:fs'
import path from 'node:path'

const repo = process.argv[2]
if (!repo)
	throw new Error(
		'usage: node scripts/fluent-emoji.mjs <fluentui-emoji checkout>'
	)

// Picker order. People & Body (mostly hands, 2.5 MB), Symbols and Flags are left out.
const GROUPS = [
	'Smileys & Emotion',
	'Animals & Nature',
	'Food & Drink',
	'Activities',
	'Travel & Places',
	'Objects',
]

const out = path.resolve('public/emoji')
fs.rmSync(out, { recursive: true, force: true })
fs.mkdirSync(out, { recursive: true })

// Faces before hearts and monsters: emoticons, then newer faces, then the rest by code point.
const rank = (cp) =>
	cp >= 0x1f600 && cp <= 0x1f64f
		? cp
		: cp >= 0x1f910 && cp <= 0x1f9ff
			? cp + 0x10000
			: cp + 0x100000

const entries = []
const assets = path.join(repo, 'assets')
for (const dir of fs.readdirSync(assets)) {
	const meta = path.join(assets, dir, 'metadata.json')
	if (!fs.existsSync(meta)) continue
	const m = JSON.parse(fs.readFileSync(meta, 'utf8'))
	const group = GROUPS.indexOf(m.group)
	if (group < 0) continue
	const flat = [
		path.join(assets, dir, 'Flat'),
		path.join(assets, dir, 'Default', 'Flat'),
	].find((d) => fs.existsSync(d))
	const svg = flat && fs.readdirSync(flat).find((f) => f.endsWith('.svg'))
	if (!svg) continue
	const slug = svg.replace(/_flat(_default)?\.svg$/, '')
	fs.copyFileSync(path.join(flat, svg), path.join(out, `${slug}.svg`))
	// Unicode order within a group keeps related emoji together.
	entries.push({
		slug,
		group,
		words: [m.cldr, ...(m.keywords ?? [])].join(' ').toLowerCase(),
		order: rank(Number.parseInt(m.unicode, 16)),
	})
}
entries.sort((a, b) => a.group - b.group || a.order - b.order)

// [slug, group, words]: compact, loaded only when the picker opens.
const index = {
	groups: GROUPS,
	emoji: entries.map((e) => [e.slug, e.group, e.words]),
}
fs.writeFileSync('src/assets/emoji.json', `${JSON.stringify(index)}\n`)
fs.copyFileSync(path.join(repo, 'LICENSE'), path.join(out, 'LICENSE'))
console.log(`${entries.length} emoji`)
