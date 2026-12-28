import { fileURLToPath } from 'node:url'
import solid from '@solidjs/vite-plugin'
import tailwindcss from '@tailwindcss/vite'
import Icons from 'unplugin-icons/vite'
import { loadEnv } from 'vite'
import { defineConfig } from 'vitest/config'

const repositoryRoot = fileURLToPath(new URL('../..', import.meta.url))

export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, repositoryRoot, 'D2D_')
  const publicUrl = new URL(env.D2D_PUBLIC_URL ?? 'http://localhost:8080')
  const platformServer = `http://${env.D2D_LISTEN_ADDR ?? '127.0.0.1:8081'}`

  return {
    plugins: [Icons({ compiler: 'solid' }), tailwindcss(), solid()],
    server: {
      host: publicUrl.hostname,
      port: Number(publicUrl.port || 80),
      // Another port would be another origin, so logins would break.
      strictPort: true,
      proxy: {
        '/api/': { target: platformServer },
        '/ws/': { target: platformServer, ws: true },
      },
    },
    test: {
      environment: 'jsdom',
      setupFiles: ['src/test/setup.ts'],
      // The palette test reads the token values.
      css: { include: [/tokens\.css/] },
      exclude: ['e2e/**', 'node_modules/**'],
    },
  }
})
