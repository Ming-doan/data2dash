import { resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import solid from '@solidjs/vite-plugin'
import tailwindcss from '@tailwindcss/vite'
import Icons from 'unplugin-icons/vite'
import { loadEnv, type Plugin } from 'vite'
import { defineConfig } from 'vitest/config'

const webRoot = fileURLToPath(new URL('.', import.meta.url))
const repositoryRoot = fileURLToPath(new URL('../..', import.meta.url))

const LANDING_REWRITES: Record<string, string> = {
  '/': '/landing.html',
  '/vi': '/vi.html',
  '/vi/': '/vi.html',
  '/privacy': '/privacy.html',
  '/privacy/': '/privacy.html',
  '/terms': '/terms.html',
  '/terms/': '/terms.html',
  '/vi/privacy': '/vi/privacy.html',
  '/vi/privacy/': '/vi/privacy.html',
  '/vi/terms': '/vi/terms.html',
  '/vi/terms/': '/vi/terms.html',
}

function landingPagesPlugin(): Plugin {
  return {
    name: 'd2d-landing-pages',
    configureServer(server) {
      server.middlewares.use((req, _res, next) => {
        if (req.url) {
          const [pathname, search] = req.url.split('?')
          const target = pathname ? LANDING_REWRITES[pathname] : undefined
          if (target) {
            req.url = search ? `${target}?${search}` : target
          }
        }
        next()
      })
    },
  }
}

export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, repositoryRoot, 'D2D_')
  const publicUrl = new URL(env.D2D_PUBLIC_URL ?? 'http://localhost:8080')
  const platformServer = `http://${env.D2D_LISTEN_ADDR ?? '127.0.0.1:8081'}`

  return {
    plugins: [landingPagesPlugin(), Icons({ compiler: 'solid' }), tailwindcss(), solid()],
    build: {
      rollupOptions: {
        input: {
          index: resolve(webRoot, 'index.html'),
          landing: resolve(webRoot, 'landing.html'),
          vi: resolve(webRoot, 'vi.html'),
          privacy: resolve(webRoot, 'privacy.html'),
          terms: resolve(webRoot, 'terms.html'),
          viPrivacy: resolve(webRoot, 'vi/privacy.html'),
          viTerms: resolve(webRoot, 'vi/terms.html'),
        },
      },
    },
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
