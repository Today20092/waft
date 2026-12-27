// Release helper, run from the repo root. package.json holds the version;
// tauri.conf.json points at it and holds the Android version code made from
// it, and Cargo.toml and Cargo.lock hold copies.
//   node scripts/release.mjs check
//   node scripts/release.mjs set <version>
//   node scripts/release.mjs notes <true|false: is the Android build signed>
//   node scripts/release.mjs feed <folder of signed bundles> <version> <download base URL>
import { createHash } from 'node:crypto'
import { readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { basename, join, sep } from 'node:path'

const read = (path) => readFileSync(path, 'utf8')

// Each pattern captures what precedes a copy of the version, then the version.
const COPIES = {
	'Cargo.toml': /(\[workspace\.package\][^[]*?\bversion = ")([^"]*)/g,
	'Cargo.lock':
		/(name = "(?:waft|waft-core|waft-holder|waft-web)"\r?\nversion = ")([^"]*)/g,
}

function check() {
	const { version } = JSON.parse(read('package.json'))
	const wrong = Object.entries(COPIES)
		.filter(([path, pattern]) => {
			const found = [...read(path).matchAll(pattern)]
			return !found.length || found.some((match) => match[2] !== version)
		})
		.map(([path]) => `${path} does not say ${version}`)
	const tauri = 'src-tauri/tauri.conf.json'
	const config = JSON.parse(read(tauri))
	if (config.version !== '../package.json')
		wrong.push(`${tauri} version must be "../package.json"`)
	if (config.bundle?.android?.versionCode !== versionCode(version))
		wrong.push(`${tauri} versionCode must be ${versionCode(version)}`)
	if (wrong.length)
		throw new Error(
			`${wrong.join('\n')}\nFix: node scripts/release.mjs set ${version}`
		)
}

// Semver without build metadata: a pre-release part is a number or has a letter.
const NUMBER = String.raw`(0|[1-9]\d*)`
const PART = String.raw`(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)`
const SEMVER = new RegExp(
	String.raw`^${NUMBER}\.${NUMBER}\.${NUMBER}(?:-${PART}(?:\.${PART})*)?$`
)

// Releases use only X.Y.Z or X.Y.Z-rc.N; api.usewaft.app/ping checks the same pattern.
const RELEASE = /^\d{1,3}\.\d{1,3}\.\d{1,3}(-rc\.\d{1,3})?$/

// Google Play takes each version code once, and only higher ones, so every rc
// needs its own: major·10^7 + minor·10^4 + patch·100 + rc, with 99 for the
// final release (0.10.0-rc.6 is 100006, 0.10.0 is 100099).
function versionCode(version) {
	const [, major, minor, patch, rc] = version.match(
		/^(\d+)\.(\d+)\.(\d+)(?:-rc\.(\d+))?$/
	)
	return +major * 1e7 + +minor * 1e4 + +patch * 100 + (rc ? +rc : 99)
}

function set(version = '') {
	const match = version.match(SEMVER)
	if (!match || !RELEASE.test(version))
		throw new Error(`"${version}" is not a version like 0.8.0 or 0.8.0-rc.1`)
	const [major, minor, patch] = match.slice(1).map(Number)
	if (major === 0 && minor < 8) throw new Error('versions start at 0.8.0')
	// MSI caps minor at 255; Play caps the version code at 2100000000, and
	// the code leaves patch and rc two digits each (rc.99 would be the final).
	const rc = Number(version.split('-rc.')[1] ?? 0)
	if (major > 209 || minor > 255 || patch > 99 || rc > 98)
		throw new Error('major goes up to 209, minor to 255, patch to 99, rc to 98')
	const tauri = 'src-tauri/tauri.conf.json'
	const config = read(tauri)
	if (!/"versionCode": \d+/.test(config))
		throw new Error(`${tauri} has no bundle.android.versionCode to update`)
	const patterns = {
		'package.json': /("version": ")([^"]*)/,
		...COPIES,
	}
	for (const [path, pattern] of Object.entries(patterns))
		writeFileSync(path, read(path).replace(pattern, `$1${version}`))
	writeFileSync(
		tauri,
		config.replace(/("versionCode": )\d+/, `$1${versionCode(version)}`)
	)
	const changed = [...Object.keys(patterns), tauri].join(' ')
	console.log(`Set ${version} in ${changed}\nUndo: git checkout -- ${changed}`)
}

// Prepended to GitHub's generated notes.
function notes(androidSigned) {
	if (androidSigned !== 'true' && androidSigned !== 'false')
		throw new Error('notes needs true or false: is the Android build signed?')
	const android =
		androidSigned === 'true'
			? 'Android APK and AAB are signed with the upload key.'
			: 'Android APK and AAB are **unsigned** (signing secrets were missing). Android will not install the APK until it is signed.'
	console.log(`## Signing

- Windows installers are **unsigned**, so SmartScreen warns before running them.
- The macOS app is ad-hoc signed and **not notarized**, so macOS blocks the first launch: allow it under System Settings → Privacy & Security → Open Anyway.
- Linux packages are **unsigned**.
- ${android}`)
}

// The updater feed (`latest.json`): which signed bundle updates which platform.
const BUNDLES = [
	[/-setup\.exe$/, ['windows-x86_64']],
	// An MSI install (Program Files) gets the MSI, not a second per-user NSIS
	// copy. Pre-releases build NSIS only (MSI needs a numeric version).
	[/\.msi$/, ['windows-x86_64-msi'], 'stable'],
	// The updater asks for `{os}-{arch}-{bundle}` first, so a .deb install gets
	// a .deb (installed with dpkg), not the AppImage it can't install.
	[/\.AppImage$/, ['linux-x86_64', 'linux-x86_64-appimage']],
	[/\.deb$/, ['linux-x86_64-deb']],
	// One universal app serves both Macs.
	[/\.app\.tar\.gz$/, ['darwin-aarch64', 'darwin-x86_64']],
]

function feed(folder, version, base) {
	if (!SEMVER.test(version ?? '') || !folder || !base)
		throw new Error('usage: feed <folder> <version> <download base URL>')
	// Downloaded artifacts keep their folders (nsis/, macos/, appimage/).
	const files = readdirSync(folder, { recursive: true }).map((file) =>
		String(file).split(sep).join('/')
	)
	const platforms = {}
	for (const [pattern, keys, only] of BUNDLES) {
		const name = files.find((file) => pattern.test(file))
		if (only === 'stable' && !name && version.includes('-')) continue
		if (!name || !files.includes(`${name}.sig`))
			throw new Error(`no signed bundle matching ${pattern} in ${folder}`)
		const entry = {
			signature: read(join(folder, `${name}.sig`)).trim(),
			url: `${base}/${encodeURIComponent(basename(name))}`,
		}
		for (const key of keys) platforms[key] = entry
	}
	// Android updates itself from the APK (#523). Not under `platforms`, where
	// the desktop updater wants a signature: Android checks this hash, and its
	// installer checks the signing key.
	const apk = files.find((file) => /_android\.apk$/.test(file))
	if (!apk) throw new Error(`no signed Android APK in ${folder}`)
	const android = {
		url: `${base}/${encodeURIComponent(basename(apk))}`,
		sha256: createHash('sha256')
			.update(readFileSync(join(folder, apk)))
			.digest('hex'),
	}
	const pub_date = new Date().toISOString()
	console.log(
		JSON.stringify({ version, pub_date, platforms, android }, null, 2)
	)
}

const [command, argument, ...rest] = process.argv.slice(2)
try {
	if (command === 'check') check()
	else if (command === 'set') set(argument)
	else if (command === 'notes') notes(argument)
	else if (command === 'feed') feed(argument, ...rest)
	else
		throw new Error(
			'usage: node scripts/release.mjs check | set <version> | notes <true|false> | feed <folder> <version> <base URL>'
		)
} catch (error) {
	console.error(error.message)
	process.exit(1)
}
