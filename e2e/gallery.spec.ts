import { expect, type Page, test } from '@playwright/test'

// Screenshots every state the /__ux gallery lists, so a new state needs no change here.
// Fails on console errors and on content wider than its frame.
const views = {
	phone: { width: 390, height: 844 },
	desktop: { width: 1280, height: 800 },
} as const

function watchConsole(page: Page) {
	const errors: string[] = []
	page.on('console', (m) => {
		if (m.type() === 'error') errors.push(m.text())
	})
	page.on('pageerror', (e) => errors.push(e.message))
	return errors
}

/** Opens the gallery and lists its flows. */
async function openGallery(page: Page, view: string) {
	await page.goto(`/__ux?view=${view}`)
	const picker = page.getByLabel('Flow', { exact: true })
	await expect(picker).toBeVisible({ timeout: 30_000 })
	const flows = await picker
		.locator('option')
		.evaluateAll((os) =>
			os.map((o) => (o as HTMLOptionElement).value).filter((v) => v !== 'all')
		)
	expect(flows.length, 'the gallery lists no flows').toBeGreaterThan(0)
	return flows
}

async function openFlow(page: Page, flow: string, view: string) {
	await page.getByLabel('Flow', { exact: true }).selectOption(flow)
	const frames = page.locator(`section[id="${flow}"] [data-frame="${view}"]`)
	await expect(frames.first()).toBeVisible({ timeout: 30_000 })
	return frames
}

test('the photo crop shows the pixels that will be saved', async ({ page }) => {
	await page.goto('/__ux?view=phone')
	await page.getByLabel('Flow', { exact: true }).selectOption('face')
	await page
		.locator('#face-mine input[type=file]')
		.setInputFiles('src/assets/waftlings/lion.webp')
	const dialog = page.getByRole('dialog', { name: 'Move and zoom' })
	const canvas = dialog.locator('canvas')
	await expect(canvas).toBeVisible()
	const pixels = () =>
		canvas.evaluate((el: HTMLCanvasElement) => el.toDataURL())
	const before = await pixels()
	await dialog.getByRole('slider').press('ArrowRight')
	await expect.poll(pixels).not.toBe(before)
	await dialog.getByRole('button', { name: 'Use this photo' }).click()
	await expect(dialog).toBeHidden()
})

// Elements marked data-steady="<group>: <state>" take each other's place in the app, so
// every state of a group has one size, with its buttons in one place.
for (const [name, view, size] of [
	['phone', 'phone', views.phone],
	['desktop', 'desktop', views.desktop],
	// The app's narrowest window; the gallery draws it in the phone frame.
	['narrow desktop', 'phone', { width: 360, height: 640 }],
] as const) {
	test(`what changes keeps its size (${name})`, async ({ page }) => {
		// It opens every flow, so its time grows with the gallery.
		test.setTimeout(120_000)
		await page.setViewportSize(size)
		const states = []
		for (const flow of await openGallery(page, view)) {
			const frames = await openFlow(page, flow, view)
			states.push(
				...(await frames.locator('[data-steady]').evaluateAll((els) =>
					els.map((el) => {
						// Its first child: a list's divider belongs to the wrapper.
						const box = (el.firstElementChild ?? el).getBoundingClientRect()
						const [group, state] = (
							(el as HTMLElement).dataset.steady ?? ''
						).split(': ')
						return {
							group: `${el.closest('figure')?.id} ${group}`,
							state,
							size: {
								width: Math.round(box.width),
								height: Math.round(box.height),
								buttons: [...el.querySelectorAll('button')].map((button) => {
									const { left, width } = button.getBoundingClientRect()
									return [Math.round(left - box.left), Math.round(width)]
								}),
							},
						}
					})
				))
			)
		}
		const first = new Map<string, (typeof states)[number]>()
		for (const now of states) {
			const other = first.get(now.group)
			if (!other) first.set(now.group, now)
			else
				expect
					.soft(now.size, `${now.group}: "${now.state}" and "${other.state}"`)
					.toEqual(other.size)
		}
		expect(states.length, 'nothing to compare').toBeGreaterThan(first.size)
	})
}

for (const [view, size] of Object.entries(views)) {
	for (const theme of ['light', 'dark']) {
		test(`${view} ${theme}`, async ({ page }, info) => {
			// One test shoots every state, so its time grows with the gallery.
			test.setTimeout(120_000)
			const errors = watchConsole(page)
			await page.setViewportSize(size)
			const flows = await openGallery(page, view)
			if (theme === 'dark')
				await page.getByRole('button', { name: 'Dark' }).click()

			let shots = 0
			for (const flow of flows) {
				const frames = await openFlow(page, flow, view)
				for (const frame of await frames.all()) {
					const state = await frame.evaluate((el) => el.closest('figure')?.id)
					if (state === 'contacts-own-devices') {
						await expect(frame).toContainText('up to 10 GB')
					}
					if (state === 'face-sizes') {
						const pictures = frame.locator('img')
						await expect(pictures).toHaveCount(48 * 2 * 2)
						const invalid = await pictures.evaluateAll(async (images) => {
							await Promise.all(
								images.map((image) => (image as HTMLImageElement).decode())
							)
							return images.filter((image, index) => {
								const expected = index < 96 ? 32 : 64
								return (
									image.clientWidth !== expected ||
									image.clientHeight !== expected
								)
							}).length
						})
						expect(invalid).toBe(0)
					}
					await frame.screenshot({
						path: info.outputPath(`${view}-${theme}`, `${state}.png`),
						animations: 'disabled',
						// The sticky gallery header would cover the top of the frame.
						style: 'body > .fixed > header { visibility: hidden }',
					})
					shots++
					if (state === 'face-animals') {
						const lion = frame.getByRole('radio', { name: 'Lion', exact: true })
						await expect(lion).toBeChecked()
						await lion.press('ArrowRight')
						await expect(
							frame.getByRole('radio', { name: 'Meerkat' })
						).toBeChecked()
					}
					// The frame clips, and a screen's scroll container would scroll sideways instead;
					// only rows marked overflow-x-auto (face rows) may scroll sideways on purpose.
					const over = await frame.evaluate((el) =>
						Math.max(
							el.scrollWidth - el.clientWidth,
							...[...el.querySelectorAll('*')]
								.filter(
									(e) =>
										!e.classList.contains('overflow-x-auto') &&
										['auto', 'scroll'].includes(getComputedStyle(e).overflowX)
								)
								.map((e) => e.scrollWidth - e.clientWidth)
						)
					)
					expect
						.soft(
							over,
							`${state} (${view}, ${theme}) is ${over}px wider than its frame`
						)
						.toBeLessThanOrEqual(1)
				}
			}
			const pageOver = await page.evaluate(
				() => document.documentElement.scrollWidth - window.innerWidth
			)
			expect
				.soft(pageOver, `the gallery page scrolls sideways by ${pageOver}px`)
				.toBeLessThanOrEqual(0)
			expect(
				errors,
				`console errors in the gallery (${view}, ${theme})`
			).toEqual([])
			info.annotations.push({ type: 'screenshots', description: String(shots) })
		})
	}
}
