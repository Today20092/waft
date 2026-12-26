// Builds the browser core into public/wasm, where the web app loads it from.
// `--dev` skips optimisation for a faster first build.
import { execFileSync } from 'node:child_process'
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'

const dev = process.argv.includes('--dev')
const target = 'wasm32-unknown-unknown'
const targetDir = process.env.CARGO_TARGET_DIR ?? 'target'
const env = { ...process.env }

// ring compiles C for wasm and needs clang; use LLVM's default Windows install.
const llvm = 'C:/Program Files/LLVM/bin'
if (
	process.platform === 'win32' &&
	!env.CC_wasm32_unknown_unknown &&
	existsSync(llvm)
) {
	env.CC_wasm32_unknown_unknown = `${llvm}/clang.exe`
	env.AR_wasm32_unknown_unknown = `${llvm}/llvm-ar.exe`
}

// wasm-bindgen's CLI must match the library version exactly.
const lock = readFileSync('Cargo.lock', 'utf8')
const wanted = lock.match(/name = "wasm-bindgen"\r?\nversion = "([^"]+)"/)?.[1]
const bindgen = env.WASM_BINDGEN ?? 'wasm-bindgen'
let installed = ''
try {
	installed = execFileSync(bindgen, ['--version'], { encoding: 'utf8' })
		.split(' ')[1]
		?.trim()
} catch {}
if (installed !== wanted) {
	console.error(
		`build:wasm needs wasm-bindgen ${wanted} (found ${installed || 'none'}).\n` +
			`Install it: cargo install wasm-bindgen-cli --version ${wanted}\n` +
			'or point WASM_BINDGEN at a matching binary.'
	)
	process.exit(1)
}

const run = (cmd, args) => execFileSync(cmd, args, { stdio: 'inherit', env })
run('cargo', [
	'build',
	'-p',
	'waft-web',
	'--target',
	target,
	...(dev ? [] : ['--release']),
])
run(bindgen, [
	'--target',
	'web',
	'--no-typescript',
	'--out-dir',
	'public/wasm',
	join(targetDir, target, dev ? 'debug' : 'release', 'waft_web.wasm'),
])
// Optimize after bindgen so the pass sees only the exports the browser uses.
if (!dev) {
	const wasm = 'public/wasm/waft_web_bg.wasm'
	run(process.execPath, [
		'node_modules/binaryen/bin/wasm-opt',
		// Match rustc --print cfg --target wasm32-unknown-unknown. With
		// --all-features Binaryen can emit modules V8 rejects (#272).
		'--enable-bulk-memory',
		'--enable-multivalue',
		'--enable-mutable-globals',
		'--enable-nontrapping-float-to-int',
		'--enable-reference-types',
		'--enable-sign-ext',
		'-Oz',
		// Inlining shrinks the raw module but costs more after Brotli (#272).
		'--skip-pass',
		'inlining-optimizing',
		wasm,
		'-o',
		wasm,
	])
}
// pnpm bench measures only a release build.
writeFileSync('public/wasm/profile.txt', dev ? 'dev' : 'release')
