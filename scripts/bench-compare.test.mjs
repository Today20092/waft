// @vitest-environment node
import { execFileSync } from 'node:child_process'
import { writeFileSync } from 'node:fs'
import { afterEach, expect, it, vi } from 'vitest'
import { main } from './bench.mjs'

// Exercise the command without building Rust or checking out another commit.
vi.mock('node:child_process', () => ({ execFileSync: vi.fn() }))
vi.mock('node:fs', () => ({
	existsSync: (path) => path === 'bench/budgets.json',
	readFileSync: () => '{"counts.send.connections":{"budget":0}}',
	mkdtempSync: () => 'base',
	copyFileSync: vi.fn(),
	rmSync: vi.fn(),
	writeFileSync: vi.fn(),
}))

afterEach(() => vi.unstubAllEnvs())

it('only relaxes count budgets for the report and still fails on missing builds', async () => {
	execFileSync.mockReturnValue('BENCH {"counts.send.connections":1}')
	expect(await main(['counts'])).toBe(1)
	expect(await main(['counts', '--report-only'])).toBe(0)
	expect(await main(['web', '--report-only'])).toBe(1)
})

it('compares both sides and names the test if its output is missing', async () => {
	vi.stubEnv('BENCH_RUNS', '1')
	let current = 'BENCH {"net.pair.ms":[12]}'
	execFileSync.mockImplementation((exe, args) => {
		if (exe === 'git') return
		if (exe === 'cargo')
			return '{"target":{"name":"waft_core"},"executable":"bench"}'
		expect(args[0]).toBe('bench_timings')
		return exe.includes('bench-here') ? current : 'BENCH {"net.pair.ms":[34]}'
	})
	const args = [
		'net',
		'--compare',
		'main',
		'--same-code',
		'--markdown',
		'bench.md',
		'--report-only',
	]
	expect(await main(args)).toBe(0)
	expect(writeFileSync).toHaveBeenCalledWith(
		'bench.md',
		expect.stringContaining('| net.pair.ms | 34 ms (34 ms to 34 ms) | 12 ms')
	)
	current = 'running 0 tests'
	await expect(main(args)).rejects.toThrow(
		'bench_timings printed no BENCH line'
	)
})
