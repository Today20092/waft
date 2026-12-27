import { expect, test } from '@playwright/test'

// Uses the browser core so saving, reloading and applying settings follow the app path.
test('keyboard selection changes the whole app and persists independently of brightness', async ({
	page,
}) => {
	await page.setViewportSize({ width: 320, height: 740 })
	await page.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' })
	await page.goto('/settings')
	await page.getByRole('heading', { name: 'Appearance' }).click()
	const radio = (name: string) => page.getByRole('radio', { name, exact: true })
	const background = () =>
		page
			.locator('main')
			.evaluate((el) => getComputedStyle(el).getPropertyValue('--background'))
	const start = await background()
	await radio('Periwinkle').focus()
	await page.keyboard.press('ArrowRight')
	await expect(radio('Teal')).toBeChecked()
	await expect(radio('Teal')).toBeFocused()
	const light = await background()
	expect(light).not.toBe(start)
	await page.emulateMedia({ colorScheme: 'dark' })
	expect(await background()).not.toBe(light)
	await radio('Light').click()
	await expect(radio('Light')).toBeChecked()
	expect(await background()).toBe(light)
	await page.getByRole('link', { name: 'History' }).click()
	await page.reload()
	await expect(page.getByRole('heading', { name: 'History' })).toBeVisible()
	await expect.poll(background).toBe(light)
})

test('all six palettes and every degree of device hue meet text and control contrast targets', async ({
	page,
}) => {
	await page.goto('/settings')
	await page.getByRole('heading', { name: 'Appearance' }).click()
	const swatches = page
		.getByRole('radiogroup', { name: 'Colour theme' })
		.locator('[data-palette]')
	await expect(swatches).toHaveCount(6)
	const failures = await swatches.evaluateAll((previews) => {
		// Paint resolved CSS colours into an sRGB pixel, including browser gamut mapping.
		const ctx = document
			.createElement('canvas')
			.getContext('2d', { willReadFrequently: true })
		if (!ctx) throw new Error('No canvas context')
		const probe = document.body.appendChild(document.createElement('div'))
		const style = getComputedStyle(probe)
		const luminance = (token: string) => {
			const colour = style.getPropertyValue(`--${token}`)
			if (!CSS.supports('color', colour))
				throw new Error(`Missing colour for ${token}`)
			ctx.fillStyle = colour
			ctx.fillRect(0, 0, 1, 1)
			const [r, g, b] = Array.from(
				ctx.getImageData(0, 0, 1, 1).data,
				(byte) => {
					const c = byte / 255
					return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4
				}
			)
			return 0.2126 * r + 0.7152 * g + 0.0722 * b
		}
		const surfaces = ['background', 'card', 'muted', 'secondary']
		const text = [
			'foreground',
			'muted-foreground',
			'primary',
			'destructive-foreground',
			'warning-foreground',
			'success-foreground',
		]
		const controls = ['input', 'ring']
		const failures: string[] = []
		const names = previews.map((p) => p.getAttribute('data-palette') || '')
		const hues = Array.from({ length: 360 }, (_, i) => i)
		for (const mode of ['light', 'dark']) {
			document.documentElement.dataset.theme = mode
			for (const name of [...names, ...hues]) {
				probe.dataset.palette = typeof name === 'number' ? 'device' : name
				if (typeof name === 'number')
					probe.style.setProperty('--device-hue', String(name))
				const tokens = [
					...surfaces,
					...text,
					...controls,
					'primary-foreground',
					'destructive',
				]
				const y = Object.fromEntries(tokens.map((t) => [t, luminance(t)]))
				const check = (fg: string, bg: string, min = 4.5) => {
					const ratio =
						(Math.max(y[fg], y[bg]) + 0.05) / (Math.min(y[fg], y[bg]) + 0.05)
					if (ratio < min)
						failures.push(
							`${mode} ${name}: ${fg} on ${bg} = ${ratio.toFixed(2)}`
						)
				}
				for (const bg of surfaces) {
					for (const fg of text) check(fg, bg)
					for (const fg of controls) check(fg, bg, 3)
				}
				check('primary-foreground', 'primary')
				check('primary-foreground', 'destructive')
			}
		}
		return failures
	})
	expect(failures).toEqual([])
})
