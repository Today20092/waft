import { readFileSync } from 'node:fs'
import { expect, it } from 'vitest'
import { cascade, fade, spring } from './motion'

it('keeps the CSS fade durations equal to the ones motion uses', () => {
	const css = readFileSync('src/index.css', 'utf8')
	const ms = (name: string) =>
		Number(css.match(new RegExp(`--fade-${name}: (\\d+)ms`))?.[1])
	expect(ms('fast')).toBe(fade.fast.duration * 1000)
	expect(ms('slow')).toBe(fade.slow.duration * 1000)
})

it('cascades rows on the default spring, a beat apart, up to a cap', () => {
	expect(cascade(0)).toEqual({ ...spring.snappy, delay: 0 })
	expect(cascade(2)).toMatchObject({ delay: 0.06 })
	expect(cascade(50)).toEqual(cascade(8))
})
