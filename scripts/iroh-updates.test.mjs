// @vitest-environment node
import { expect, test } from 'vitest'
import {
	irohDeps,
	lockedVersions,
	newer,
	packageVersion,
} from './iroh-updates.mjs'

test('compares stable versions numerically', () => {
	expect(newer('0.105.0', '0.104.1')).toBe(true)
	expect(newer('0.10.0', '0.9.9')).toBe(true)
	expect(newer('1.6.0', '1.6.0')).toBe(false)
	expect(newer('1.6.0', '1.10.0')).toBe(false)
	expect(newer('0.6.1', '0.6.1-rc.1')).toBe(false)
})

test('finds iroh dependencies in every section', () => {
	const toml = `[dependencies]\niroh = "1.6"\niroh-blobs = { version = "0.105" }\nirpc = "1"\n[target.'cfg(wasm)'.dependencies]\niroh-mdns-address-lookup = "0.6"`
	expect(irohDeps(toml)).toEqual([
		'iroh',
		'iroh-blobs',
		'iroh-mdns-address-lookup',
	])
})

test('reads the package version and the highest locked version', () => {
	expect(
		packageVersion(
			'[package]\nname = "x"\nversion = "0.6.6"\n[dependencies]\nversion = "9"'
		)
	).toBe('0.6.6')
	const lock = `[[package]]\nname = "iroh"\nversion = "1.5.0"\n\n[[package]]\nname = "iroh"\nversion = "1.6.0"\n`
	expect(lockedVersions(lock).get('iroh')).toBe('1.6.0')
})
