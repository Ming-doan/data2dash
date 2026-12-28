import { readdirSync, readFileSync, statSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { brotliCompressSync, gzipSync } from 'node:zlib'

const MAX_FIRST_LOAD_GZIP_BYTES = 200 * 1024

const webRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const distDir = join(webRoot, 'dist')
const indexPath = join(distDir, 'index.html')

function toLocalAssetPath(href) {
  if (!href || /^https?:\/\//i.test(href) || href.startsWith('//')) return null
  const clean = href.split(/[?#]/, 1)[0]
  if (!clean) return null
  return clean.startsWith('/') ? clean.slice(1) : clean
}

function collectInitialScripts(html) {
  const entries = new Set()

  for (const match of html.matchAll(/<script\b[^>]*\bsrc=["']([^"']+)["'][^>]*>/gi)) {
    const asset = toLocalAssetPath(match[1])
    if (asset?.endsWith('.js')) entries.add(asset)
  }

  for (const match of html.matchAll(/<link\b[^>]*>/gi)) {
    const tag = match[0]
    if (!/\brel=["']modulepreload["']/i.test(tag)) continue
    const hrefMatch = tag.match(/\bhref=["']([^"']+)["']/i)
    const asset = toLocalAssetPath(hrefMatch?.[1])
    if (asset?.endsWith('.js')) entries.add(asset)
  }

  return entries
}

function collectStaticImports(entryFiles) {
  const visited = new Set()
  const queue = [...entryFiles]

  while (queue.length > 0) {
    const relPath = queue.shift()
    if (!relPath || visited.has(relPath)) continue
    visited.add(relPath)

    const fullPath = join(distDir, relPath)
    const content = readFileSync(fullPath, 'utf8')
    const baseDir = dirname(relPath)

    // Follow minified or unminified static ESM imports, never dynamic import(...) calls.
    const staticImportRe =
      /(?:^|[;,\n{}()])\s*import(?:\s*[\w*{}$]+(?:\s*,\s*[\w*{}$]+)*\s*from\s*|\s*)["'](\.[^"']+\.js)["']/gm
    for (const match of content.matchAll(staticImportRe)) {
      const target = match[1]
      if (!target) continue
      const resolved = resolve('/', baseDir, target).slice(1)
      if (!visited.has(resolved)) {
        queue.push(resolved)
      }
    }
  }

  return [...visited].sort()
}

// The page with every component is for development only. Its code, texts and route must be gone.
const DEV_ONLY_MARKERS = ['dev-ui-page', 'devUi', '/dev/ui']
for (const entry of readdirSync(distDir, { recursive: true, withFileTypes: true })) {
  if (!entry.isFile() || !/\.(js|css|html)$/.test(entry.name)) continue
  const content = readFileSync(join(entry.parentPath, entry.name), 'utf8')
  const found = DEV_ONLY_MARKERS.filter((marker) => content.includes(marker))
  if (found.length > 0) {
    console.error(`Bundle check failed: ${entry.name} contains ${found.join(', ')}.`)
    process.exit(1)
  }
}
console.log('No /dev/ui code in the build.')

const html = readFileSync(indexPath, 'utf8')
const initialEntries = collectInitialScripts(html)
if (initialEntries.size === 0) {
  console.error('Bundle size check failed: no initial JavaScript files found in dist/index.html.')
  process.exit(1)
}

const firstLoadFiles = collectStaticImports(initialEntries)
let totalRaw = 0
let totalGzip = 0
let totalBrotli = 0

console.log('Static first-load JavaScript bundle sizes:')
for (const relPath of firstLoadFiles) {
  const fullPath = join(distDir, relPath)
  const content = readFileSync(fullPath)
  const raw = statSync(fullPath).size
  const gzip = gzipSync(content, { level: 9 }).length
  const brotli = brotliCompressSync(content).length
  totalRaw += raw
  totalGzip += gzip
  totalBrotli += brotli
  console.log(
    `  ${relPath}: raw=${raw} B, gzip=${gzip} B (${(gzip / 1024).toFixed(2)} KB), brotli=${brotli} B`,
  )
}

console.log(
  `Total static first-load JS: raw=${totalRaw} B, gzip=${totalGzip} B (${(totalGzip / 1024).toFixed(2)} KB), brotli=${totalBrotli} B, limit=${MAX_FIRST_LOAD_GZIP_BYTES} B (200 KB)`,
)

if (totalGzip > MAX_FIRST_LOAD_GZIP_BYTES) {
  console.error(
    `Bundle size check failed: ${totalGzip} B compressed exceeds ${MAX_FIRST_LOAD_GZIP_BYTES} B (200 KB).`,
  )
  process.exit(1)
}
