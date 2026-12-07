// Short UI sounds through one shared Web Audio context (docs/research/ui-sounds.md §3).
// The files are Kenney CC0 sounds in public/sounds (see its LICENSE.txt).

export type Sound = 'send' | 'done' | 'failed' | 'incoming' | 'tap'

const GAIN = 0.3
/** A tap plays under the user's finger: keep it well below the event sounds. */
const TAP_GAIN = 0.12
/** One send to five recipients can finish five times: play once. */
const REPEAT_MS = 100

let audio: AudioContext | undefined
const buffers = new Map<Sound, Promise<AudioBuffer>>()
const lastPlayed = new Map<Sound, number>()

function context(): AudioContext | undefined {
	if (!audio && typeof AudioContext !== 'undefined') audio = new AudioContext()
	return audio
}

function load(ctx: AudioContext, sound: Sound): Promise<AudioBuffer> {
	let buffer = buffers.get(sound)
	if (!buffer) {
		buffer = fetch(`${import.meta.env.BASE_URL}sounds/${sound}.mp3`)
			.then((r) => r.arrayBuffer())
			.then((data) => ctx.decodeAudioData(data))
		// Try again next time rather than stay silent for good.
		buffer.catch(() => buffers.delete(sound))
		buffers.set(sound, buffer)
	}
	return buffer
}

/**
 * Browsers keep audio suspended until the user taps or types: resume it then.
 * The apps' webviews allow audio without a tap, so there it is a no-op.
 * Returns a function that stops listening.
 */
export function resumeOnGesture(): () => void {
	const resume = () =>
		void context()
			?.resume()
			.catch(() => {})
	const opts = { capture: true, passive: true }
	window.addEventListener('pointerdown', resume, opts)
	window.addEventListener('keydown', resume, opts)
	return () => {
		window.removeEventListener('pointerdown', resume, opts)
		window.removeEventListener('keydown', resume, opts)
	}
}

/** Plays `sound` softly, unless Waft is hidden (the OS notification rang) or it just played. */
export function play(sound: Sound): void {
	if (document.hidden) return
	const now = performance.now()
	if (now - (lastPlayed.get(sound) ?? Number.NEGATIVE_INFINITY) < REPEAT_MS)
		return
	lastPlayed.set(sound, now)
	const ctx = context()
	if (!ctx) return
	if (ctx.state === 'suspended') ctx.resume().catch(() => {})
	load(ctx, sound)
		.then((buffer) => {
			const source = ctx.createBufferSource()
			source.buffer = buffer
			const gain = ctx.createGain()
			gain.gain.value = sound === 'tap' ? TAP_GAIN : GAIN
			source.connect(gain).connect(ctx.destination)
			source.start()
		})
		// A sound that can't load or decode just stays silent.
		.catch(() => {})
}
