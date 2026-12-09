// @vitest-environment node
import { expect, test } from 'vitest'
import { strayServiceCalls } from './check-android-services.mjs'

test('allows starts and stops inside the service file', () => {
	const ok = `class PresenceService : Service() {\n  companion object {\n    fun set(c: Context) { c.stopService(i) }\n  }\n}`
	expect(strayServiceCalls(ok)).toEqual([])
})

test('flags starts and stops elsewhere, ignoring comments', () => {
	const bad = `class WaftPlugin : Plugin(a) {\n  // never stopService(i) here\n  fun a() { ContextCompat.startForegroundService(activity, i) }\n  fun b() { activity.stopService(i) }\n}`
	expect(strayServiceCalls(bad)).toEqual([3, 4])
})
