// The 3D Waftling: the same recipe built as a soft vinyl toy and lit live.
// Imported lazily, so three.js loads only where a 3D face is on screen.
import {
	BoxGeometry,
	BufferAttribute,
	CanvasTexture,
	CatmullRomCurve3,
	CircleGeometry,
	Color,
	ConeGeometry,
	CylinderGeometry,
	DirectionalLight,
	DoubleSide,
	ExtrudeGeometry,
	Group,
	HemisphereLight,
	IcosahedronGeometry,
	type Material,
	Mesh,
	MeshBasicMaterial,
	MeshPhysicalMaterial,
	type MeshPhysicalMaterialParameters,
	MeshStandardMaterial,
	NeutralToneMapping,
	type Object3D,
	PerspectiveCamera,
	PlaneGeometry,
	PMREMGenerator,
	Raycaster,
	Scene,
	Shape,
	SphereGeometry,
	SRGBColorSpace,
	TorusGeometry,
	TubeGeometry,
	Vector2,
	Vector3,
	WebGLRenderer,
} from 'three'
import { RoomEnvironment } from 'three/examples/jsm/environments/RoomEnvironment.js'
import { faceFor, inkFor } from './flat'
import { animate, type Rig, reducedMotion } from './loop'
import { BODY_COLORS, INK } from './palette'
import { Body } from './physics'
import type { Mood, Recipe } from './recipe'

const TAU = Math.PI * 2
const PI = Math.PI
const clamp = (v: number, a: number, b: number) => Math.max(a, Math.min(b, v))
const C = (hex: string) => new Color(hex)
/** Lighting lifts and greys pastels a little, so 3D bodies start from a slightly richer swatch. */
function rich(hex: string) {
	const c = new Color(hex)
	const o = { h: 0, s: 0, l: 0 }
	c.getHSL(o, SRGBColorSpace)
	return c.setHSL(
		o.h,
		// Scale saturation rather than add to it, so snow stays white instead of turning lilac.
		Math.min(1, o.s * 1.1),
		o.l * 0.93,
		SRGBColorSpace
	)
}
const physical = (color: Color, o: MeshPhysicalMaterialParameters = {}) =>
	new MeshPhysicalMaterial({
		color,
		roughness: 0.5,
		clearcoat: 0.3,
		clearcoatRoughness: 0.45,
		...o,
	})

let unitSphere: SphereGeometry | undefined
const sphere = () => {
	unitSphere ??= new SphereGeometry(1, 32, 24)
	return unitSphere
}
// Round lumps for the puff body, spread evenly over the sphere.
const BUMPS = Array.from({ length: 12 }, (_, i) => {
	const y = 1 - ((i + 0.5) / 12) * 2
	const r = Math.sqrt(1 - y * y)
	const a = i * 2.39996
	return [r * Math.cos(a), y, r * Math.sin(a)] as const
})

function heart(k: number) {
	const s = new Shape()
	s.moveTo(0, -7 * k)
	s.bezierCurveTo(-10 * k, 0, -9 * k, 9 * k, -3.5 * k, 8 * k)
	s.bezierCurveTo(-1.5 * k, 7.6 * k, 0, 6 * k, 0, 4.5 * k)
	s.bezierCurveTo(0, 6 * k, 1.5 * k, 7.6 * k, 3.5 * k, 8 * k)
	s.bezierCurveTo(9 * k, 9 * k, 10 * k, 0, 0, -7 * k)
	return s
}

type Uniforms = {
	uT: { value: number }
	uW: { value: number }
	/** How far the base spreads past the volume-keeping squash, like a gummy pressed down. */
	uSpread: { value: number }
	/** A dent where a finger pokes, at uPoke in the body's space. */
	uDent: { value: number }
	uPoke: { value: Vector3 }
}
type Toy = Group & {
	userData: { body: Mesh; eyes: Group[]; extra: Group | null; foot: number }
}

// Shaping a body is the slow part of a build; a mood change rebuilds the face around a copy.
const bodies = new Map<Recipe['body'], SphereGeometry>()
function bodyGeometry(kind: Recipe['body']) {
	let geo = bodies.get(kind)
	if (!geo) {
		geo = shapeBody(kind)
		bodies.set(kind, geo)
	}
	return geo.clone()
}

function shapeBody(kind: Recipe['body']) {
	const geo = new SphereGeometry(1, 112, 84)
	const p = geo.attributes.position
	const v = new Vector3()
	for (let i = 0; i < p.count; i++) {
		v.fromBufferAttribute(p, i)
		let { x, y, z } = v
		if (kind === 'puff') {
			let f = 1
			for (const b of BUMPS) {
				const d = x * b[0] + y * b[1] + z * b[2]
				if (d > 0.62) {
					const u = (d - 0.62) / 0.38
					f += 0.06 * u * u * (3 - 2 * u)
				}
			}
			x *= f
			y *= f * 0.95
			z *= f
		} else if (kind === 'bean') {
			// A gummy bean, round at the corners: a lower power turns it into a box.
			const q = (e: number) => Math.sign(e) * Math.abs(e) ** 0.8
			x = q(x) * 0.9
			y = q(y) * 1.08
			z = q(z) * 0.86
		} else if (kind === 'drop') {
			if (y > 0) {
				const k = 1 - 0.6 * y * y
				x *= k
				z *= k
				y += 0.6 * y ** 4
			}
		} else if (kind === 'mochi') {
			x *= 1.3
			z *= 1.12
			y *= 0.84
			if (y < -0.45) y = -0.45 + (y + 0.45) * 0.25
		} else {
			const f =
				1 +
				0.05 * Math.sin(2 * x + 3 * y + 1) +
				0.035 * Math.sin(3 * z - 2 * y + 2)
			x *= f
			y *= f
			z *= f * 0.95
		}
		p.setXYZ(i, x, y, z)
	}
	geo.computeBoundingBox()
	geo.translate(0, -(geo.boundingBox?.min.y ?? -1), 0)
	geo.computeBoundingBox()
	geo.computeVertexNormals()
	return geo
}

function build(r: Recipe, mood: Mood, U: Uniforms): Toy {
	const S = sphere()
	const G = new Group() as Toy
	const col = rich(BODY_COLORS[r.color])
	const geo = bodyGeometry(r.body)
	const H = geo.boundingBox?.max.y ?? 2
	// Lighter on top, a touch deeper underneath, like light through soft vinyl.
	const light = col.clone().lerp(C(INK.paper), 0.12)
	const deep = col.clone().lerp(C(INK.deep), 0.16)
	const p = geo.attributes.position
	const colors = new Float32Array(p.count * 3)
	const tc = new Color()
	for (let i = 0; i < p.count; i++) {
		const h = p.getY(i) / H
		tc.copy(deep)
			.lerp(col, Math.min(1, h * 1.7))
			.lerp(light, Math.max(0, h - 0.62) * 1.8)
		colors.set([tc.r, tc.g, tc.b], i * 3)
	}
	geo.setAttribute('color', new BufferAttribute(colors, 3))
	const skin = new MeshPhysicalMaterial({
		vertexColors: true,
		roughness: 0.5,
		clearcoat: 0.4,
		clearcoatRoughness: 0.3,
		sheen: 0.3,
		sheenRoughness: 0.6,
		sheenColor: light,
		emissive: col.clone().multiplyScalar(0.14),
	})
	// Jelly: the body sways in the shader after a landing.
	skin.onBeforeCompile = (sh) => {
		Object.assign(sh.uniforms, U, { uRim: { value: light } })
		sh.vertexShader = `uniform float uT;uniform float uW;uniform float uSpread;uniform float uDent;uniform vec3 uPoke;\n${sh.vertexShader
			.replace(
				'#include <beginnormal_vertex>',
				// The dent tilts the normals toward its middle, or the light would read it as still smooth.
				`#include <beginnormal_vertex>
				vec3 dp = position - uPoke;
				float dent = uDent * exp(-dot(dp, dp) * 9.0);
				objectNormal = normalize(objectNormal - 18.0 * dent * (dp - dot(dp, normal) * normal));`
			)
			.replace(
				'#include <begin_vertex>',
				`#include <begin_vertex>
				float hh = position.y;
				transformed.x += sin(hh * 5.0 + uT * 14.0) * uW * hh;
				transformed.z += cos(hh * 4.0 + uT * 11.0) * uW * hh * .7;
				float base = max(0.0, 1.0 - hh * 0.6);
				transformed.xz *= 1.0 + uSpread * base * base;
				transformed -= normal * dent;`
			)}`
		// A thin bright edge, lit from inside, keeps the toy from sinking into its sky.
		sh.fragmentShader = `uniform vec3 uRim;\n${sh.fragmentShader.replace(
			'#include <emissivemap_fragment>',
			`#include <emissivemap_fragment>
			totalEmissiveRadiance += uRim * pow(1.0 - saturate(dot(normal, normalize(vViewPosition))), 3.0) * 0.4;`
		)}`
	}
	const body = new Mesh(geo, skin)
	G.add(body)
	body.updateMatrixWorld()

	const ray = new Raycaster()
	const front = (x: number, y: number) => {
		ray.set(new Vector3(x, y, 6), new Vector3(0, 0, -1))
		const h = ray.intersectObject(body)[0]
		return h?.face ? { p: h.point.clone(), n: h.face.normal.clone() } : null
	}
	const topY = () => {
		ray.set(new Vector3(0, 9, 0), new Vector3(0, -1, 0))
		return ray.intersectObject(body)[0]?.point.y ?? H
	}
	const halfWidth = (y: number) => {
		ray.set(new Vector3(6, y, 0), new Vector3(-1, 0, 0))
		return ray.intersectObject(body)[0]?.point.x ?? 0.8
	}
	const place = (o: Object3D, x: number, y: number, off = 0) => {
		const h = front(x, y)
		if (!h) return
		o.position.copy(h.p).addScaledVector(h.n, off)
		o.lookAt(h.p.clone().addScaledVector(h.n, 2))
		G.add(o)
	}

	const top = topY()
	// Mini-character proportions: big eyes set wide and below the middle, the mouth tucked close under them.
	const eyeY = r.body === 'drop' ? H * 0.36 : H * 0.45
	const hw = halfWidth(eyeY)
	const ex = hw * 0.42
	const mouthY = eyeY - 0.27
	const E = 1.3
	const face = faceFor(r, mood)
	const kinds =
		face.eyes === 'wink' ? (['dot', 'happy'] as const) : [face.eyes, face.eyes]
	const ink = inkFor(r)
	const inkMat = physical(C(ink), {
		roughness: 0.12,
		clearcoat: 1,
		clearcoatRoughness: 0.05,
	})
	// Catch lights skip tone mapping so they stay pure white at any size.
	const white = new MeshBasicMaterial({
		color: C(INK.paper),
		toneMapped: false,
	})
	const glint = (g: Group, x: number, y: number, z: number, s: number) => {
		const m = new Mesh(S, white)
		m.scale.setScalar(s)
		m.position.set(x, y, z)
		g.add(m)
	}

	const eyes: Group[] = []
	kinds.forEach((k, i) => {
		const g = new Group()
		if (k === 'dot' || k === 'sparkle') {
			const b = (k === 'sparkle' ? 1.3 : 1) * E
			const e = new Mesh(S, inkMat)
			e.scale.set(0.12 * b, 0.15 * b, 0.06)
			g.add(e)
			glint(g, 0.042 * b, 0.054 * b, 0.055, 0.036 * b)
			glint(g, -0.036 * b, -0.05 * b, 0.055, 0.016 * b)
		} else if (k === 'big') {
			const w = new Mesh(S, physical(C(INK.paper), { roughness: 0.2 }))
			w.scale.set(0.15 * E, 0.17 * E, 0.06)
			g.add(w)
			const pupil = new Mesh(S, inkMat)
			pupil.scale.set(0.075 * E, 0.075 * E, 0.04)
			pupil.position.z = 0.045
			g.add(pupil)
			glint(g, 0.025, 0.03, 0.085, 0.022)
		} else if (k === 'heart') {
			const shape = new ExtrudeGeometry(heart(0.013 * E), {
				depth: 0.03,
				bevelEnabled: true,
				bevelSize: 0.015,
				bevelThickness: 0.015,
				bevelSegments: 3,
			})
			g.add(
				new Mesh(
					shape,
					physical(C(INK.heart), { roughness: 0.25, clearcoat: 1 })
				)
			)
			glint(g, -0.04, 0.05, 0.06, 0.018)
		} else {
			const up = k === 'happy'
			const arc = new CatmullRomCurve3([
				new Vector3(-0.09 * E, up ? -0.02 : 0.02, 0),
				new Vector3(0, up ? 0.06 * E : -0.045 * E, 0),
				new Vector3(0.09 * E, up ? -0.02 : 0.02, 0),
			])
			g.add(new Mesh(new TubeGeometry(arc, 24, 0.028, 10), inkMat))
		}
		place(g, (i ? 1 : -1) * ex, eyeY, 0.005)
		g.userData.home = g.position.clone()
		eyes.push(g)
	})

	const lip = physical(C(INK.mouth), { roughness: 0.35 })
	if (face.mouth === 'smile' || face.mouth === 'cat') {
		const pts: Vector3[] = []
		const w = face.mouth === 'cat' ? 0.13 : 0.11
		for (let i = 0; i <= 16; i++) {
			const u = (i / 16) * 2 - 1
			const y =
				face.mouth === 'cat'
					? mouthY - 0.045 * Math.abs(Math.sin(u * PI))
					: mouthY - 0.07 * (1 - u * u)
			const h = front(u * w, y)
			if (h) pts.push(h.p.addScaledVector(h.n, 0.012))
		}
		if (pts.length > 2)
			G.add(
				new Mesh(
					new TubeGeometry(new CatmullRomCurve3(pts), 40, 0.022, 10),
					inkMat
				)
			)
	} else if (face.mouth === 'o') {
		const o = new Mesh(S, lip)
		o.scale.set(0.045, 0.058, 0.025)
		place(o, 0, mouthY - 0.02)
	} else {
		const s = new Shape()
		s.moveTo(-0.12, 0)
		s.lineTo(0.12, 0)
		s.quadraticCurveTo(0, face.mouth === 'grin' ? -0.26 : -0.3, -0.12, 0)
		const m = new Group()
		m.add(
			new Mesh(
				new ExtrudeGeometry(s, {
					depth: 0.02,
					bevelEnabled: true,
					bevelSize: 0.012,
					bevelThickness: 0.01,
					bevelSegments: 2,
				}),
				lip
			)
		)
		if (face.mouth === 'open') {
			const tongue = new Mesh(S, physical(C(INK.tongue), { roughness: 0.4 }))
			tongue.scale.set(0.055, 0.03, 0.02)
			tongue.position.set(0, -0.09, 0.03)
			m.add(tongue)
		} else {
			const teeth = new Mesh(
				new BoxGeometry(0.19, 0.03, 0.02),
				physical(C(INK.paper), { roughness: 0.3 })
			)
			teeth.position.set(0, -0.02, 0.03)
			m.add(teeth)
		}
		place(m, 0, mouthY + 0.02, -0.004)
	}

	if (r.cheeks)
		for (const s of [-1, 1]) {
			const c = new Mesh(
				new CircleGeometry(0.12, 24),
				new MeshStandardMaterial({
					color: C(INK.cheek),
					transparent: true,
					opacity: 0.7,
					depthWrite: false,
					roughness: 0.8,
				})
			)
			c.scale.y = 0.62
			place(c, s * hw * 0.66, eyeY - 0.19, 0.01)
		}

	const A = new Group()
	A.position.y = top
	switch (r.extra) {
		case 'sprout': {
			const stem = new Mesh(
				new CylinderGeometry(0.025, 0.035, 0.32, 10),
				physical(C(INK.stem))
			)
			stem.position.y = 0.12
			A.add(stem)
			for (const [s, c] of [
				[-1, INK.leaf],
				[1, INK.leafLight],
			] as const) {
				const leaf = new Mesh(S, physical(C(c), { roughness: 0.45 }))
				leaf.scale.set(0.2, 0.035, 0.09)
				leaf.position.set(s * 0.15, 0.3, 0)
				leaf.rotation.z = s * 0.45
				A.add(leaf)
			}
			break
		}
		case 'seed': {
			const fluff = physical(C(INK.paper), { roughness: 0.4 })
			const stem = new Mesh(new CylinderGeometry(0.012, 0.016, 0.38, 8), fluff)
			stem.position.y = 0.17
			A.add(stem)
			const tip = new Vector3(0, 0.36, 0)
			const up = new Vector3(0, 1, 0)
			for (let i = 0; i < 18; i++) {
				const y = 0.2 + 0.8 * (i / 18)
				const rr = Math.sqrt(1 - y * y)
				const dir = new Vector3(
					rr * Math.cos(i * 2.4),
					y,
					rr * Math.sin(i * 2.4)
				)
				const filament = new Mesh(
					new CylinderGeometry(0.006, 0.006, 0.2, 5),
					fluff
				)
				filament.position.copy(tip).addScaledVector(dir, 0.1)
				filament.quaternion.setFromUnitVectors(up, dir)
				A.add(filament)
				const dot = new Mesh(S, fluff)
				dot.scale.setScalar(0.02)
				dot.position.copy(tip).addScaledVector(dir, 0.2)
				A.add(dot)
			}
			const husk = new Mesh(S, physical(C(INK.seedHusk)))
			husk.scale.set(0.03, 0.05, 0.03)
			husk.position.y = 0.01
			A.add(husk)
			break
		}
		case 'beanie': {
			const w = Math.max(0.45, halfWidth(top - 0.35) * 1.08)
			const knit = physical(C(INK.beanie), {
				roughness: 0.85,
				sheen: 1,
				sheenColor: C(INK.paper),
			})
			const cap = new Mesh(
				new SphereGeometry(w, 48, 24, 0, TAU, 0, PI / 2),
				knit
			)
			cap.position.y = -0.38
			cap.scale.y = 0.85
			A.add(cap)
			const band = new Mesh(
				new TorusGeometry(w, 0.085, 16, 64),
				physical(C(INK.beanieBand), { roughness: 0.85 })
			)
			band.rotation.x = PI / 2
			band.position.y = -0.36
			A.add(band)
			const pom = new Mesh(
				new IcosahedronGeometry(0.15, 3),
				physical(C(INK.paper), { roughness: 0.9, sheen: 1 })
			)
			pom.position.y = w * 0.85 - 0.3
			A.add(pom)
			break
		}
		case 'crown': {
			const gold = physical(C(INK.gold), {
				metalness: 1,
				roughness: 0.22,
				clearcoat: 0.5,
				side: DoubleSide,
			})
			const ring = new Mesh(
				new CylinderGeometry(0.3, 0.33, 0.13, 40, 1, true),
				gold
			)
			ring.position.y = 0.02
			A.add(ring)
			for (let i = 0; i < 6; i++) {
				const a = (i / 6) * TAU
				const point = new Mesh(new ConeGeometry(0.06, 0.18, 12), gold)
				point.position.set(Math.cos(a) * 0.3, 0.17, Math.sin(a) * 0.3)
				A.add(point)
				const gem = new Mesh(
					S,
					physical(C(i % 2 ? INK.gemAlt : INK.gem), {
						roughness: 0.1,
						clearcoat: 1,
					})
				)
				gem.scale.setScalar(0.035)
				gem.position.set(Math.cos(a) * 0.325, 0.02, Math.sin(a) * 0.325)
				A.add(gem)
			}
			A.position.y = top - 0.1
			break
		}
		case 'flower': {
			const fl = new Group()
			for (let i = 0; i < 5; i++) {
				const a = (i / 5) * TAU
				const petal = new Mesh(S, physical(C(INK.petal), { roughness: 0.5 }))
				petal.scale.set(0.075, 0.075, 0.035)
				petal.position.set(Math.cos(a) * 0.075, Math.sin(a) * 0.075, 0)
				fl.add(petal)
			}
			const middle = new Mesh(S, physical(C(INK.gold)))
			middle.scale.set(0.05, 0.05, 0.04)
			middle.position.z = 0.02
			fl.add(middle)
			fl.scale.setScalar(1.9)
			place(fl, halfWidth(top - 0.35) * 0.6, top - 0.35, 0.04)
			break
		}
		case 'headphones': {
			// Ears sit higher than the lowered eyes; at eye height the band reads as a visor.
			const earY = r.body === 'drop' ? eyeY : H * 0.52
			const rr = halfWidth(earY) + 0.06
			const band = new Mesh(
				new TorusGeometry(rr, 0.05, 16, 64, PI),
				physical(C(INK.headband), { roughness: 0.4 })
			)
			band.position.y = earY
			band.scale.y = (top - earY + 0.08) / rr
			G.add(band)
			for (const s of [-1, 1]) {
				const cup = new Mesh(
					new CylinderGeometry(0.16, 0.16, 0.12, 32),
					physical(C(INK.cup), { roughness: 0.35, clearcoat: 0.6 })
				)
				cup.rotation.z = PI / 2
				cup.position.set(s * rr, earY, 0)
				G.add(cup)
			}
			break
		}
		case 'glasses': {
			const frame = physical(C(ink), { roughness: 0.2, clearcoat: 1 })
			for (const s of [-1, 1]) {
				const h = front(s * ex, eyeY)
				if (!h) continue
				const ring = new Mesh(new TorusGeometry(0.19, 0.03, 12, 40), frame)
				ring.position.copy(h.p).addScaledVector(h.n, 0.07)
				ring.lookAt(ring.position.clone().add(h.n))
				G.add(ring)
				const lens = new Mesh(
					new CircleGeometry(0.19, 32),
					new MeshPhysicalMaterial({
						color: C(INK.paper),
						transparent: true,
						opacity: 0.15,
						roughness: 0.1,
						// The room's reflection would turn the lenses white and hide the eyes.
						envMapIntensity: 0.1,
					})
				)
				lens.position.copy(ring.position)
				lens.quaternion.copy(ring.quaternion)
				G.add(lens)
			}
			const mid = front(0, eyeY + 0.03)
			if (mid) {
				const bridge = new Mesh(
					new CylinderGeometry(0.015, 0.015, Math.max(0.05, ex * 2 - 0.38), 8),
					frame
				)
				bridge.rotation.z = PI / 2
				bridge.position.copy(mid.p).addScaledVector(mid.n, 0.08)
				G.add(bridge)
			}
			break
		}
	}
	// Extras on top read at face size only when larger than life, as the flat ones are drawn.
	// The drop's tip sits higher and narrower, so its extras stay smaller to fit the frame.
	if (['sprout', 'seed', 'crown'].includes(r.extra))
		A.scale.setScalar(
			r.body === 'drop' ? 1.3 : r.extra === 'crown' ? 1.45 : 1.8
		)
	if (r.body === 'drop') A.position.y -= 0.16
	if (A.children.length) G.add(A)
	occlude(body, G)
	G.userData = {
		body,
		eyes,
		extra: A.children.length ? A : null,
		foot: halfWidth(H * 0.15) * 2.3,
	}
	return G
}

/**
 * Bakes soft shade into the body's vertex colours: under hats, around the eyes, near the
 * ground. Each part counts as a sphere, which occludes about (r/d)² toward the normal.
 * It costs nothing per frame, so it replaces live shadows.
 */
function occlude(body: Mesh, G: Group) {
	G.updateMatrixWorld(true)
	const blockers: [Vector3, number][] = []
	G.traverse((o) => {
		if (o === body || !(o instanceof Mesh)) return
		const g = o.geometry
		// Long thin parts make poor spheres; tiny ones shade nothing.
		if (g instanceof TubeGeometry || g instanceof TorusGeometry) return
		if (g instanceof CircleGeometry) return
		g.computeBoundingSphere()
		const bs = g.boundingSphere
		if (!bs) return
		const c = bs.center.clone().applyMatrix4(o.matrixWorld)
		const sc = new Vector3().setFromMatrixScale(o.matrixWorld)
		const r = bs.radius * Math.max(sc.x, sc.y, sc.z)
		if (r > 0.03) blockers.push([c, Math.min(r, 0.7)])
	})
	const geo = body.geometry
	const p = geo.attributes.position
	const n = geo.attributes.normal
	const col = geo.attributes.color
	const v = new Vector3()
	const nv = new Vector3()
	const d = new Vector3()
	for (let i = 0; i < p.count; i++) {
		v.fromBufferAttribute(p, i)
		nv.fromBufferAttribute(n, i)
		let occ = 0
		for (const [c, r] of blockers) {
			d.subVectors(c, v)
			const l2 = Math.max(d.lengthSq(), 1e-4)
			const facing = nv.dot(d) / Math.sqrt(l2)
			if (facing > 0) occ += Math.min(1, (r * r) / l2) * facing
		}
		// The floor shades the underside.
		const ground =
			0.62 + 0.38 * Math.min(1, Math.max(0, (v.y + nv.y * 0.25) / 0.5))
		const k = (1 - Math.min(1, occ) * 0.5) * ground
		col.setXYZ(i, col.getX(i) * k, col.getY(i) * k, col.getZ(i) * k)
	}
	col.needsUpdate = true
}

function dispose(g: Object3D) {
	g.traverse((o) => {
		if (!(o instanceof Mesh)) return
		if (o.geometry !== unitSphere) o.geometry.dispose()
		for (const m of ([] as Material[]).concat(o.material)) m.dispose()
	})
}

/** A soft dark blob for the contact shadow: contact sells that the toy stands on something. */
function contactShadow() {
	const c = document.createElement('canvas')
	c.width = c.height = 64
	const g = c.getContext('2d')
	if (g) {
		const grad = g.createRadialGradient(32, 32, 0, 32, 32, 32)
		grad.addColorStop(0, INK.shade)
		grad.addColorStop(0.45, `${INK.shade}99`)
		grad.addColorStop(1, `${INK.shade}00`)
		g.fillStyle = grad
		g.fillRect(0, 0, 64, 64)
	}
	const m = new Mesh(
		new PlaneGeometry(1, 0.62),
		new MeshBasicMaterial({
			map: new CanvasTexture(c),
			transparent: true,
			depthWrite: false,
		})
	)
	m.rotation.x = -PI / 2
	m.position.y = -1.05 + 0.002
	return m
}

/** keep: hold the last frame so it can be copied into a picture. */
type Options = { keep?: boolean }

class Stage {
	renderer: WebGLRenderer
	scene = new Scene()
	camera: PerspectiveCamera
	U: Uniforms = {
		uT: { value: 0 },
		uW: { value: 0 },
		uSpread: { value: 0 },
		uDent: { value: 0 },
		uPoke: { value: new Vector3() },
	}
	toy?: Toy
	shadow = contactShadow()
	constructor(
		public canvas: HTMLCanvasElement,
		o: Options
	) {
		const r = new WebGLRenderer({
			canvas,
			antialias: true,
			alpha: true,
			preserveDrawingBuffer: !!o.keep,
		})
		r.setPixelRatio(Math.min(devicePixelRatio, 2))
		// Neutral keeps pastels close to their swatch; ACES darkened and shifted them.
		r.toneMapping = NeutralToneMapping
		this.renderer = r
		// A soft studio room to reflect: the clearcoat picks up window strips like a real vinyl toy.
		const pm = new PMREMGenerator(r)
		this.scene.environment = pm.fromScene(new RoomEnvironment(), 0.04).texture
		this.scene.environmentIntensity = 0.5
		pm.dispose()
		this.scene.add(this.shadow)
		this.camera = new PerspectiveCamera(28, 1, 0.1, 50)
		this.camera.position.set(0, 0.7, 7.6)
		this.camera.lookAt(0, 0.28, 0)
		// Intensities are physical since three r155; ×π matches the legacy look this was tuned with.
		const s = this.scene
		s.add(new HemisphereLight(C(INK.paper), C(INK.hemiGround), 0.45 * PI))
		const key = new DirectionalLight(C(INK.keyLight), 1.3 * PI)
		key.position.set(2.6, 4.2, 3.4)
		s.add(key)
		const rim = new DirectionalLight(C(INK.rimLight), 0.95 * PI)
		rim.position.set(-3.5, 2.5, -3)
		s.add(rim)
		const fill = new DirectionalLight(C(INK.fillLight), 0.25 * PI)
		fill.position.set(-3, 0, 3)
		s.add(fill)
	}
	set(r: Recipe, mood: Mood) {
		if (this.toy) {
			this.scene.remove(this.toy)
			dispose(this.toy)
		}
		this.toy = build(r, mood, this.U)
		this.toy.position.y = -1.05
		this.shadow.scale.setScalar(this.toy.userData.foot)
		this.scene.add(this.toy)
	}
	size(w: number, h: number) {
		this.renderer.setSize(w, h, false)
		this.camera.aspect = w / h
		this.camera.updateProjectionMatrix()
	}
	render() {
		this.renderer.render(this.scene, this.camera)
	}
	destroy() {
		if (this.toy) dispose(this.toy)
		dispose(this.shadow)
		this.scene.environment?.dispose()
		this.renderer.dispose()
		this.renderer.forceContextLoss()
	}
}

/** A live 3D Waftling inside `host`. */
export class ToyRig implements Rig {
	body = new Body()
	visible = true
	private stage: Stage
	private recipe: Recipe
	private yaw = { x: 0, v: 0 }
	private next?: { mood: Mood; at: number }
	private poked = this.body.pokeAt
	private stop: () => void
	private resize: ResizeObserver

	constructor(
		public host: HTMLElement,
		recipe: Recipe,
		mood: Mood = 'none',
		o: Options = {}
	) {
		const canvas = document.createElement('canvas')
		canvas.style.cssText = 'width:100%;height:100%;display:block'
		host.replaceChildren(canvas)
		this.stage = new Stage(canvas, o)
		this.body.mood = mood
		this.recipe = recipe
		this.set(recipe)
		this.resize = new ResizeObserver(() => {
			if (host.clientWidth && host.clientHeight)
				this.stage.size(host.clientWidth, host.clientHeight)
			this.draw(0)
		})
		this.resize.observe(host)
		this.stop = animate(this)
	}

	set(recipe: Recipe) {
		this.recipe = recipe
		this.body.feel = recipe.feel
		this.body.energy = recipe.energy
		this.stage.set(recipe, this.body.mood)
		this.draw(0)
	}

	mood(mood: Mood) {
		this.body.setMood(mood)
		// The new face swaps in while the blink has the eyes shut, so a mood plays as a take, not a snap.
		if (reducedMotion()) this.stage.set(this.recipe, mood)
		else this.next = { mood, at: this.body.t + 0.06 }
	}

	draw(dt: number) {
		const b = this.body
		if (this.next && b.t >= this.next.at) {
			this.stage.set(this.recipe, this.next.mood)
			this.next = undefined
		}
		const toy = this.stage.toy
		if (!toy) return
		this.stage.U.uT.value = b.t
		const U = this.stage.U
		U.uW.value = b.wob * 1.6
		U.uSpread.value = Math.max(0, b.sx - 1) * 1.1
		U.uDent.value = clamp(b.dent.x * 0.35, -0.05, 0.3)
		if (b.pokeAt !== this.poked) {
			this.poked = b.pokeAt
			this.aim(toy, b.pokeAt.u, b.pokeAt.v)
		}
		toy.position.y = -1.05 - b.y * 0.0042
		toy.scale.set(b.sx, b.sy, b.sx)
		if (dt) {
			this.yaw.v += (-40 * (this.yaw.x - b.look.x * 0.35) - 9 * this.yaw.v) * dt
			this.yaw.x += this.yaw.v * dt
		}
		// Rocks back on the way up and forward on the way down.
		toy.rotation.set(
			b.look.y * 0.12 + b.vy * 0.00018,
			this.yaw.x + b.spin * TAU,
			(-b.lean.x * PI) / 180
		)
		// The eyes lead the look; the body turns after them.
		for (const e of toy.userData.eyes) {
			e.scale.y = clamp(b.blink, 0.05, 1)
			const home = e.userData.home as Vector3
			e.position.set(home.x + b.look.x * 0.05, home.y - b.look.y * 0.04, home.z)
		}
		const lift = clamp(-b.y / 140, 0, 1)
		this.stage.shadow.scale.setScalar(
			toy.userData.foot * b.sx * (1 - 0.4 * lift)
		)
		;(this.stage.shadow.material as MeshBasicMaterial).opacity =
			0.5 * (1 - 0.6 * lift)
		if (toy.userData.extra)
			toy.userData.extra.rotation.z = ((-b.extra.x * PI) / 180) * 0.8
		this.stage.render()
	}

	/** Points the poke dent at what's under `u`, `v` on the canvas. */
	private aim(toy: Toy, u: number, v: number) {
		const ray = new Raycaster()
		ray.setFromCamera(new Vector2(u * 2 - 1, 1 - v * 2), this.stage.camera)
		const hit = ray.intersectObject(toy.userData.body)[0]
		const at = this.stage.U.uPoke.value
		if (hit) at.copy(toy.worldToLocal(hit.point))
		else at.set(0, 1, 1)
	}

	destroy() {
		this.stop()
		this.resize.disconnect()
		this.stage.destroy()
		this.host.replaceChildren()
	}
}

/** The 3D Waftling at rest, drawn once on a transparent canvas (for the saved picture). */
export function toyPicture(r: Recipe, size: number): HTMLCanvasElement {
	const canvas = document.createElement('canvas')
	const stage = new Stage(canvas, { keep: true })
	stage.renderer.setPixelRatio(1)
	stage.size(size, size)
	stage.set(r, 'none')
	if (stage.toy) stage.toy.rotation.y = -0.2
	stage.render()
	const out = document.createElement('canvas')
	out.width = out.height = size
	out.getContext('2d')?.drawImage(canvas, 0, 0)
	stage.destroy()
	return out
}
