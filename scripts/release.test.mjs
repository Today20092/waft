// @vitest-environment node
import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import {
	mkdirSync,
	mkdtempSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'

const script = resolve('scripts/release.mjs')
let repo
const conf = (version, code) =>
	`{ "version": "${version}", "bundle": { "android": { "versionCode": ${code} } } }\n`

const run = (args, cwd = repo) =>
	spawnSync(process.execPath, [script, ...args], { cwd, encoding: 'utf8' })
const write = (path, text) => writeFileSync(join(repo, path), text)

const entry = (name, version) =>
	`[[package]]\nname = "${name}"\nversion = "${version}"\n\n`
// Only Waft's crates follow the version, not a dependency with a similar name.
const lock = (version) =>
	[
		...['waft', 'waft-core', 'waft-holder', 'waft-web'].map((name) =>
			entry(name, version)
		),
		entry('waft-bindgen', '9.9.9'),
	].join('')

beforeEach(() => {
	repo = mkdtempSync(join(tmpdir(), 'waft-release-'))
	mkdirSync(join(repo, 'src-tauri'))
	write('package.json', '{\n\t"name": "waft",\n\t"version": "0.8.0"\n}\n')
	write(
		'Cargo.toml',
		'[workspace.package]\nversion = "0.8.0"\nrust-version = "1.91"\n'
	)
	write('Cargo.lock', lock('0.8.0'))
	write('src-tauri/tauri.conf.json', conf('../package.json', 80099))
})
afterEach(() => rmSync(repo, { recursive: true, force: true }))

describe('release check', () => {
	it('passes in this repository', () => {
		const result = run(['check'], resolve('.'))
		expect(result.stderr).toBe('')
		expect(result.status).toBe(0)
	})

	it.each([
		['Cargo.toml', '[workspace.package]\nversion = "0.7.0"\n'],
		['Cargo.lock', lock('0.7.0')],
		['src-tauri/tauri.conf.json', conf('0.8.0', 80099)],
		['src-tauri/tauri.conf.json', conf('../package.json', 8000)],
	])('fails and names %s when it drifts', (path, text) => {
		write(path, text)
		const result = run(['check'])
		expect(result.status).toBe(1)
		expect(result.stderr).toContain(path)
	})
})

describe('release notes', () => {
	it('says the Android files are unsigned when they are', () => {
		const { stdout, status } = run(['notes', 'false'])
		expect(status).toBe(0)
		expect(stdout).toContain('Android APK and AAB are **unsigned**')
		expect(stdout).toContain('Windows installers are **unsigned**')
	})

	it('says the Android files are signed when they are', () => {
		const { stdout } = run(['notes', 'true'])
		expect(stdout).toContain('Android APK and AAB are signed')
		expect(stdout).toContain('Windows installers are **unsigned**')
	})

	it('warns that the macOS and Linux packages carry no trusted signature', () => {
		const { stdout } = run(['notes', 'true'])
		expect(stdout).toContain('macOS app is ad-hoc signed and **not notarized**')
		expect(stdout).toContain('Linux packages are **unsigned**')
	})

	it('refuses to guess', () => {
		expect(run(['notes', '']).status).toBe(1)
	})
})

describe('release set', () => {
	const read = (path) => readFileSync(join(repo, path), 'utf8')

	it('writes the version to every copy and leaves other versions alone', () => {
		expect(run(['set', '0.9.0-rc.1']).status).toBe(0)
		expect(read('package.json')).toBe(
			'{\n\t"name": "waft",\n\t"version": "0.9.0-rc.1"\n}\n'
		)
		expect(read('Cargo.toml')).toBe(
			'[workspace.package]\nversion = "0.9.0-rc.1"\nrust-version = "1.91"\n'
		)
		expect(read('Cargo.lock')).toBe(lock('0.9.0-rc.1'))
		expect(read('src-tauri/tauri.conf.json')).toBe(
			conf('../package.json', 90001)
		)
		expect(run(['check']).status).toBe(0)
	})

	it('gives each rc a higher Android version code than the last release', () => {
		const code = (v) => {
			run(['set', v])
			return JSON.parse(read('src-tauri/tauri.conf.json')).bundle.android
				.versionCode
		}
		const codes = [
			'0.9.0',
			'0.10.0-rc.1',
			'0.10.0-rc.6',
			'0.10.0',
			'0.10.1-rc.1',
			'1.0.0',
		].map(code)
		expect(codes).toEqual([90099, 100001, 100006, 100099, 100101, 10000099])
	})

	it.each(['0.10.12', '12.34.56-rc.10', '1.0.0'])('accepts %s', (v) => {
		expect(run(['set', v]).stderr).toBe('')
		expect(read('package.json')).toContain(`"${v}"`)
	})

	it.each([
		'',
		'v0.8.0',
		'0x8x0',
		'0.8.0-rc..1',
		'0.8.0-01',
		'0.8',
		'0.08.0',
		'0.8.0+5',
		'0.8.0-',
		'0.8.0; echo hi',
		'0.7.9',
		'0.1000.0',
		// Android's version code leaves patch and rc two digits each.
		'0.8.100',
		'0.8.0-rc.99',
		'0.8.0-rc.100',
		'210.0.0',
		// Only rc pre-releases: api.usewaft.app/ping takes no other.
		'12.34.567-alpha-1.10',
		'0.9.0-beta.1',
	])('rejects %j and writes nothing', (version) => {
		expect(run(['set', version]).status).toBe(1)
		expect(read('package.json')).toContain('"0.8.0"')
		expect(read('Cargo.toml')).toContain('"0.8.0"')
	})
})

describe('release feed', () => {
	const BASE = 'https://example.test/releases/download/v0.9.0'
	// In the folders upload-artifact keeps.
	const FILES = {
		'nsis/Waft_0.9.0_x64-setup.exe': 'sig-windows',
		'msi/Waft_0.9.0_x64_en-US.msi': 'sig-msi',
		'appimage/Waft_0.9.0_amd64.AppImage': 'sig-linux',
		'deb/Waft_0.9.0_amd64.deb': 'sig-deb',
		'macos/Waft.app.tar.gz': 'sig-macos',
		// Android checks a hash, not an updater signature.
		'android/Waft_0.9.0_android.apk': '',
	}
	let dir
	const feed = (version = '0.9.0') => run(['feed', dir, version, BASE])
	const put = (files) => {
		for (const [name, signature] of Object.entries(files)) {
			mkdirSync(join(repo, 'artifacts', name, '..'), { recursive: true })
			write(join('artifacts', name), 'bundle')
			if (signature) write(join('artifacts', `${name}.sig`), `${signature}\n`)
		}
	}

	beforeEach(() => {
		mkdirSync(join(repo, 'artifacts'))
		dir = join(repo, 'artifacts')
	})

	it('lists each platform with its signature and download link', () => {
		put(FILES)
		const result = feed()
		expect(result.status).toBe(0)
		const { version, platforms, android } = JSON.parse(result.stdout)
		expect(version).toBe('0.9.0')
		// The SHA-256 of the APK's bytes ("bundle").
		expect(android).toEqual({
			url: `${BASE}/Waft_0.9.0_android.apk`,
			sha256: createHash('sha256').update('bundle').digest('hex'),
		})
		expect(platforms).toEqual({
			'windows-x86_64': {
				signature: 'sig-windows',
				url: `${BASE}/Waft_0.9.0_x64-setup.exe`,
			},
			// An MSI install updates with the MSI.
			'windows-x86_64-msi': {
				signature: 'sig-msi',
				url: `${BASE}/Waft_0.9.0_x64_en-US.msi`,
			},
			'linux-x86_64': {
				signature: 'sig-linux',
				url: `${BASE}/Waft_0.9.0_amd64.AppImage`,
			},
			'linux-x86_64-appimage': {
				signature: 'sig-linux',
				url: `${BASE}/Waft_0.9.0_amd64.AppImage`,
			},
			// A .deb install updates with a .deb, not the AppImage.
			'linux-x86_64-deb': {
				signature: 'sig-deb',
				url: `${BASE}/Waft_0.9.0_amd64.deb`,
			},
			// One universal app serves both Macs.
			'darwin-aarch64': {
				signature: 'sig-macos',
				url: `${BASE}/Waft.app.tar.gz`,
			},
			'darwin-x86_64': {
				signature: 'sig-macos',
				url: `${BASE}/Waft.app.tar.gz`,
			},
		})
	})

	it('refuses a feed that leaves a platform out', () => {
		put({ ...FILES, 'appimage/Waft_0.9.0_amd64.AppImage': '' })
		const result = feed()
		expect(result.status).toBe(1)
		expect(result.stderr).toContain('AppImage')
	})

	it('needs the MSI for a stable release only', () => {
		const { 'msi/Waft_0.9.0_x64_en-US.msi': _, ...noMsi } = FILES
		put(noMsi)
		expect(feed().stderr).toContain('msi')
		const pre = feed('0.10.0-rc.1')
		expect(pre.status).toBe(0)
		expect(
			JSON.parse(pre.stdout).platforms['windows-x86_64-msi']
		).toBeUndefined()
	})

	it('refuses a feed without the Android APK', () => {
		const { 'android/Waft_0.9.0_android.apk': _, ...noApk } = FILES
		put(noApk)
		const result = feed()
		expect(result.status).toBe(1)
		expect(result.stderr).toContain('Android APK')
	})

	it('refuses a version that is not one', () => {
		put(FILES)
		expect(feed('v0.9.0').status).toBe(1)
	})
})
