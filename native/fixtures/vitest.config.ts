import { fileURLToPath } from 'node:url'
import { defineConfig } from 'vitest/config'

// Isolated config for regenerating the golden fixtures. The generator filename
// does not match Vitest's default test glob on purpose, so `npm test` never
// rewrites fixtures; run this config explicitly:
//   npx vitest run --config native/fixtures/vitest.config.ts
export default defineConfig({
  root: fileURLToPath(new URL('../..', import.meta.url)),
  test: {
    environment: 'jsdom',
    include: ['native/fixtures/generate.fixtures.ts'],
    watch: false,
  },
})
