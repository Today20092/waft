// Renders Waft's five UI sounds (public/sounds/*.mp3): one plucked nylon-string voice,
// one melody in C, loudness matched. Recipe and sources: docs/research/ui-sound-design.md §7.
//
//   node scripts/ui-sounds.mjs        (needs ffmpeg on PATH)
//
// Each file carries its own level, so src/lib/sounds.ts plays it at gain 1: the event
// sounds at -18 LUFS, tap 9 LU quieter, every peak at or below -1 dBFS. The script decodes
// the MP3s it wrote, measures them again, and fails if one misses its target.
import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'

const SR = 48000
const OUT = path.join(import.meta.dirname, '..', 'public', 'sounds')
const EVENT_LUFS = -18
const TAP_LUFS = -27
const PEAK_CEILING = 10 ** (-1 / 20)

// The nylon voice: a Karplus-Strong string. ring: T60 in seconds; damp 0–0.5: how dark the
// loop filter is; smooth: softening passes over the pluck noise; position: where it's plucked.
const NYLON = { ring: 1, damp: 0.45, smooth: 5, position: 0.2 }

// Fundamentals C5–G6, one key. The cues differ by rhythm and contour, not pitch alone.
// notes: [start s, MIDI note, velocity, ring scale]
// biome-ignore format: one cue per line reads as a score
const MELODY = {
	send: { notes: [[0, 79, 0.85, 0.45], [0.085, 84, 1, 0.55]], bright: 1, attack: 0.003, room: true }, // up a 4th
	incoming: { notes: [[0, 84, 0.8, 0.55], [0.07, 88, 0.85, 0.55], [0.14, 91, 1, 0.85]], bright: 1.25, attack: 0.003, room: true }, // three quick, up
	done: { notes: [[0, 76, 0.8, 0.45], [0.1, 79, 0.85, 0.45], [0.2, 84, 1, 1.1]], bright: 1, attack: 0.003, room: true }, // up to a held tonic
	failed: { notes: [[0, 75, 1, 0.5], [0.13, 72, 0.9, 0.7]], bright: 0.65, attack: 0.007, room: true }, // down a minor 3rd, duller
	tap: { notes: [[0, 91, 1, 0.1]], bright: 0.6, attack: 0.002, room: false }, // one short, dark note
}

const mtof = (m) => 440 * 2 ** ((m - 69) / 12)

/** Seeded noise, so every run writes the same sounds. */
function rng(seed) {
	let s = seed >>> 0 || 1
	return () => {
		s = (s * 1664525 + 1013904223) >>> 0
		return (s / 2 ** 32) * 2 - 1
	}
}

function pluck(out, start, n, f, vel, t60, S, passes, position, attack, seed) {
	const r = rng(seed)
	const P = SR / f
	const N = Math.round(P)
	const exc = new Float32Array(N)
	for (let i = 0; i < N; i++) exc[i] = r()
	for (let p = 0; p < passes; p++)
		for (let i = 1; i < N; i++) exc[i] = (exc[i] + exc[i - 1]) / 2
	const d = Math.max(1, Math.round(position * N))
	for (let i = N - 1; i >= d; i--) exc[i] -= exc[i - d]
	const mean = exc.reduce((a, b) => a + b, 0) / N
	let peak = 0
	for (let i = 0; i < N; i++) {
		exc[i] -= mean
		peak = Math.max(peak, Math.abs(exc[i]))
	}
	// A fractional loop delay keeps high notes in tune; the two-tap filter adds S samples.
	const D = P - S
	const g = 10 ** (-3 / (f * t60))
	const y = new Float32Array(n)
	const at = (k) => (k >= 0 ? y[k] : 0)
	for (let i = 0; i < n; i++) {
		const t = i - D
		const i0 = Math.floor(t)
		const fr = t - i0
		const a = at(i0) * (1 - fr) + at(i0 + 1) * fr
		const b = at(i0 - 1) * (1 - fr) + at(i0) * fr
		y[i] = (i < N ? exc[i] / peak : 0) + g * ((1 - S) * a + S * b)
		out[start + i] += vel * y[i] * Math.min(1, i / (attack * SR))
	}
}

function render(cue) {
	const M = MELODY[cue]
	const longest = Math.max(...M.notes.map(([t, , , s]) => t + NYLON.ring * s))
	const total = Math.ceil(SR * (longest + (M.room ? 0.45 : 0.05)))
	const out = new Float32Array(total)
	M.notes.forEach(([t0, m, vel, scale], idx) => {
		const start = Math.floor(t0 * SR)
		const ring = NYLON.ring * scale
		const n = Math.min(total - start, Math.ceil(SR * (ring * 1.2 + 0.02)))
		const S = Math.min(0.5, NYLON.damp / M.bright)
		const passes = Math.round(NYLON.smooth / M.bright)
		pluck(
			out,
			start,
			n,
			mtof(m),
			vel,
			ring,
			S,
			passes,
			NYLON.position,
			M.attack,
			1 + idx * 7919 + m
		)
	})
	if (M.room) {
		// One short shared room, well below the dry sound.
		const wet = new Float32Array(total)
		for (const d of [1695, 1760, 1623, 1548]) {
			const line = new Float32Array(d)
			let idx = 0
			let lp = 0
			for (let i = 0; i < total; i++) {
				const y = line[idx]
				lp += 0.4 * (y - lp)
				line[idx] = out[i] + lp * 0.7
				idx = (idx + 1) % d
				wet[i] += y * 0.25
			}
		}
		for (let i = 0; i < total; i++) out[i] += wet[i] * 0.1
	}
	const fade = Math.floor(SR * 0.02)
	for (let i = 0; i < total; i++) out[i] *= Math.min(1, (total - i) / fade)
	return out
}

// BS.1770 K-weighting. Filter design after pyloudnorm (MIT, github.com/csteinmetz1/pyloudnorm).
function kWeight(input) {
	let x = input
	const biquad = (b, a) => {
		const y = new Float32Array(x.length)
		let x1 = 0,
			x2 = 0,
			y1 = 0,
			y2 = 0
		for (let i = 0; i < x.length; i++) {
			const v = b[0] * x[i] + b[1] * x1 + b[2] * x2 - a[1] * y1 - a[2] * y2
			x2 = x1
			x1 = x[i]
			y2 = y1
			y1 = v
			y[i] = v
		}
		x = y
	}
	let K = Math.tan((Math.PI * 1681.974450955533) / SR)
	let Q = 0.7071752369554196
	const Vh = 10 ** (3.999843853973347 / 20)
	const Vb = Vh ** 0.4996667741545416
	let a0 = 1 + K / Q + K * K
	biquad(
		[
			(Vh + (Vb * K) / Q + K * K) / a0,
			(2 * (K * K - Vh)) / a0,
			(Vh - (Vb * K) / Q + K * K) / a0,
		],
		[1, (2 * (K * K - 1)) / a0, (1 - K / Q + K * K) / a0]
	)
	K = Math.tan((Math.PI * 38.13547087602444) / SR)
	Q = 0.5003270373238773
	a0 = 1 + K / Q + K * K
	biquad([1, -2, 1], [1, (2 * (K * K - 1)) / a0, (1 - K / Q + K * K) / a0])
	return x
}

/**
 * Loudness of a short sound: K-weighted power through the Glasberg–Moore time constants
 * (22 ms attack / 50 ms release, then 100 ms / 2 s), peak taken. A BS.1770 meter drops
 * blocks under 400 ms, so it can't measure a tap (research §1).
 */
function loudness(samples) {
	const k = kWeight(samples)
	const coef = (tau) => 1 - Math.exp(-1 / (SR * tau))
	const [a1, r1, a2, r2] = [coef(0.022), coef(0.05), coef(0.1), coef(2)]
	let s1 = 0,
		s2 = 0,
		best = 0
	for (let i = 0; i < k.length + SR / 2; i++) {
		const p = (k[i] ?? 0) ** 2
		s1 += (p > s1 ? a1 : r1) * (p - s1)
		s2 += (s1 > s2 ? a2 : r2) * (s1 - s2)
		best = Math.max(best, s2)
	}
	// The fast-attack smoother rides a tone's ripple about 1 dB high; -0.99 makes a
	// full-scale 1 kHz sine read -3.0, as on a BS.1770 meter.
	return -0.691 - 0.99 + 10 * Math.log10(best || 1e-12)
}

const peakOf = (x) => x.reduce((m, v) => Math.max(m, Math.abs(v)), 0)

function wav(samples) {
	const data = Buffer.alloc(samples.length * 4)
	for (let i = 0; i < samples.length; i++) data.writeFloatLE(samples[i], i * 4)
	const h = Buffer.alloc(44)
	h.write('RIFF', 0)
	h.writeUInt32LE(36 + data.length, 4)
	h.write('WAVEfmt ', 8)
	h.writeUInt32LE(16, 16)
	h.writeUInt16LE(3, 20) // IEEE float
	h.writeUInt16LE(1, 22)
	h.writeUInt32LE(SR, 24)
	h.writeUInt32LE(SR * 4, 28)
	h.writeUInt16LE(4, 32)
	h.writeUInt16LE(32, 34)
	h.write('data', 36)
	h.writeUInt32LE(data.length, 40)
	return Buffer.concat([h, data])
}

const ffmpeg = (args) =>
	execFileSync('ffmpeg', ['-v', 'error', '-y', ...args], { maxBuffer: 1 << 26 })

// The files are checked with this meter, so check the meter first: a full-scale 1 kHz sine
// reads -3.0 on a BS.1770 meter.
const sine = new Float32Array(SR).map((_, i) =>
	Math.sin((2 * Math.PI * 1000 * i) / SR)
)
if (Math.abs(loudness(sine) + 3) > 0.1)
	throw new Error(
		`the loudness meter reads ${loudness(sine).toFixed(2)} for its -3.0 reference`
	)

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'waft-sounds-'))
try {
	for (const cue of Object.keys(MELODY)) {
		const target = cue === 'tap' ? TAP_LUFS : EVENT_LUFS
		const dry = render(cue)
		const src = path.join(tmp, `${cue}.wav`)
		const mp3 = path.join(tmp, `${cue}.mp3`)
		let gain = 10 ** ((target - loudness(dry)) / 20)
		let decoded, L, peak
		// The encoder trims some highs, which lowers the reading: measure what ships and correct.
		for (let pass = 0; pass < 3; pass++) {
			const x = dry.map((v) => v * gain)
			// Cut the tail once it stays under -60 dBFS, then fade, to keep the files small.
			let end = x.length
			while (end > 0 && Math.abs(x[end - 1]) < 0.001) end--
			const fade = Math.floor(SR * 0.02)
			const kept = x.subarray(0, Math.min(x.length, end + fade))
			for (let i = 0; i < fade && i < kept.length; i++)
				kept[kept.length - 1 - i] *= i / fade
			fs.writeFileSync(src, wav(kept))
			ffmpeg([
				'-i',
				src,
				'-ac',
				'1',
				'-c:a',
				'libmp3lame',
				'-b:a',
				'64k',
				'-map_metadata',
				'-1',
				mp3,
			])
			const raw = ffmpeg([
				'-i',
				mp3,
				'-f',
				'f32le',
				'-ac',
				'1',
				'-ar',
				String(SR),
				'-',
			])
			decoded = new Float32Array(raw.buffer, raw.byteOffset, raw.length / 4)
			L = loudness(decoded)
			peak = 20 * Math.log10(peakOf(decoded))
			if (Math.abs(L - target) <= 0.1) break
			gain *= 10 ** ((target - L) / 20)
		}
		console.log(
			`${cue.padEnd(8)} ${L.toFixed(1)} LUFS  peak ${peak.toFixed(1)} dBFS  ${(decoded.length / SR).toFixed(2)} s  ${fs.statSync(mp3).size} B`
		)
		if (Math.abs(L - target) > 0.5 || peakOf(decoded) > PEAK_CEILING)
			throw new Error(
				`${cue}.mp3 missed its target (${target} LUFS, peak <= -1 dBFS)`
			)
	}
	// Replace the shipped files only once all five pass, never a mix of old and new.
	for (const cue of Object.keys(MELODY))
		fs.copyFileSync(path.join(tmp, `${cue}.mp3`), path.join(OUT, `${cue}.mp3`))
} finally {
	fs.rmSync(tmp, { recursive: true, force: true })
}
