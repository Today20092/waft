import assert from 'node:assert/strict'
import { test } from 'node:test'
import worker, { type Env } from './index.ts'

// #358: register saves a row for 270 days, so the push routes are capped per IP like /ping.
test('push routes answer 429 once the IP is over its limit, before touching D1', async () => {
	const keys: string[] = []
	const env = {
		PUSH_LIMIT: {
			limit: async ({ key }: { key: string }) => {
				keys.push(key)
				return { success: false }
			},
		},
		DB: new Proxy({}, { get: () => assert.fail('D1 used') }),
	} as unknown as Env
	for (const path of ['/push/register', '/push/unregister', '/push/wake']) {
		const res = await worker.fetch(
			new Request(`https://api.usewaft.app${path}`, {
				method: 'POST',
				headers: { 'cf-connecting-ip': '203.0.113.7' },
				body: '{}',
			}),
			env,
			{} as ExecutionContext
		)
		assert.equal(res.status, 429, path)
	}
	// #437: wakes have their own bucket, so they can't starve registers on a shared IP.
	assert.deepEqual(keys, [
		'register:203.0.113.7',
		'register:203.0.113.7',
		'wake:203.0.113.7',
	])
})
