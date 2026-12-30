/// <reference types="vitest/config" />
import { fileURLToPath, URL } from 'node:url'
import tailwindcss from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'
import { configDefaults } from 'vitest/config'

const host = process.env.TAURI_DEV_HOST

export default defineConfig({
	plugins: [react(), tailwindcss()],
	resolve: {
		alias: { '@': fileURLToPath(new URL('./src', import.meta.url)) },
	},
	// Waft Dev (docs/android.md). A constant, so every other build drops its Developer section.
	define: {
		__WAFT_DEV__: JSON.stringify(!!process.env.WAFT_DEV),
	},
	clearScreen: false,
	server: {
		port: 1420,
		strictPort: true,
		host: host || false,
		hmr: host ? { protocol: 'ws', host, port: 1421 } : undefined,
		watch: { ignored: ['**/src-tauri/**', '**/crates/**'] },
	},
	test: {
		environment: 'jsdom',
		// The site runs its own tests with node:test; e2e/ is Playwright's.
		exclude: [...configDefaults.exclude, 'site/**', 'services/**', 'e2e/**'],
	},
})
