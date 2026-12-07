import { afterEach, describe, expect, it, vi } from 'vitest'

const platform = vi.hoisted(() => ({ tauri: true, mobile: true }))
vi.mock('@/lib/platform', () => ({
	get IS_TAURI() {
		return platform.tauri
	},
	get IS_MOBILE() {
		return platform.mobile
	},
}))
const plugin = vi.hoisted(() => ({
	notificationFeedback: vi.fn(async () => ({ status: 'ok' })),
	impactFeedback: vi.fn(async () => ({ status: 'ok' })),
	selectionFeedback: vi.fn(async () => ({ status: 'ok' })),
}))
vi.mock('@tauri-apps/plugin-haptics', () => plugin)

const { buzz } = await import('./haptics')
const settle = () => new Promise((r) => setTimeout(r, 0))

describe('buzz', () => {
	afterEach(() => {
		vi.clearAllMocks()
		platform.tauri = true
		platform.mobile = true
	})

	it('plays once in the phone app, however many recipients finish', async () => {
		buzz('success')
		buzz('success')
		buzz('impact')
		buzz('selection')
		await vi.waitFor(() => expect(plugin.impactFeedback).toHaveBeenCalled())
		await vi.waitFor(() => expect(plugin.selectionFeedback).toHaveBeenCalled())
		expect(plugin.notificationFeedback).toHaveBeenCalledTimes(1)
		expect(plugin.notificationFeedback).toHaveBeenCalledWith('success')
		expect(plugin.impactFeedback).toHaveBeenCalledWith('medium')
	})

	it('stays still on a desktop, in a browser and while hidden', async () => {
		platform.mobile = false
		buzz('error')
		platform.mobile = true
		platform.tauri = false
		buzz('error')
		platform.tauri = true
		vi.spyOn(document, 'hidden', 'get').mockReturnValue(true)
		buzz('error')
		await settle()
		expect(plugin.notificationFeedback).not.toHaveBeenCalled()
		vi.restoreAllMocks()
	})
})
