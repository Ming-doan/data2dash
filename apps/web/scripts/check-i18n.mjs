import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import ts from 'typescript'

const webRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const srcRoot = join(webRoot, 'src')

function collectLeafEntries(value, prefix = '', entries = new Map()) {
  if (typeof value === 'string') {
    entries.set(prefix, value)
    return entries
  }
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new Error(`Translation key "${prefix}" must map to a string or plain object`)
  }
  for (const [key, child] of Object.entries(value)) {
    const path = prefix ? `${prefix}.${key}` : key
    collectLeafEntries(child, path, entries)
  }
  return entries
}

function extractPlaceholders(text) {
  const names = new Set()
  for (const match of text.matchAll(/\{\{([^{}]*)\}\}/g)) {
    const name = match[1]?.trim()
    if (name) names.add(name)
  }
  return [...names].sort()
}

function rewriteRelativeImports(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const fullPath = join(dir, entry.name)
    if (entry.isDirectory()) {
      rewriteRelativeImports(fullPath)
      continue
    }
    if (!entry.name.endsWith('.js')) continue
    const content = readFileSync(fullPath, 'utf8')
    const rewritten = content.replace(
      /(\bfrom\s+["'])(\.[^"']+)(["'])/g,
      (full, prefix, specifier, suffix) =>
        specifier.endsWith('.js') ? full : `${prefix}${specifier}.js${suffix}`,
    )
    if (rewritten !== content) {
      writeFileSync(fullPath, rewritten)
    }
  }
}

async function loadDictionaries() {
  const outDir = mkdtempSync(join(tmpdir(), 'd2d-i18n-'))
  try {
    writeFileSync(join(outDir, 'package.json'), JSON.stringify({ type: 'module' }))
    const enPath = join(srcRoot, 'i18n', 'en.ts')
    const viPath = join(srcRoot, 'i18n', 'vi.ts')
    const program = ts.createProgram([enPath, viPath], {
      rootDir: srcRoot,
      outDir,
      module: ts.ModuleKind.ESNext,
      moduleResolution: ts.ModuleResolutionKind.Bundler,
      target: ts.ScriptTarget.ES2024,
      skipLibCheck: true,
    })
    const emitResult = program.emit()
    const diagnostics = ts.getPreEmitDiagnostics(program).concat(emitResult.diagnostics)
    if (diagnostics.length > 0) {
      const formatted = ts.formatDiagnosticsWithColorAndContext(diagnostics, {
        getCurrentDirectory: () => webRoot,
        getCanonicalFileName: (fileName) => fileName,
        getNewLine: () => '\n',
      })
      throw new Error(`Failed to compile translation files:\n${formatted}`)
    }

    rewriteRelativeImports(outDir)
    const { enDict } = await import(join(outDir, 'i18n', 'en.js'))
    const { viDict } = await import(join(outDir, 'i18n', 'vi.js'))
    return {
      en: collectLeafEntries(enDict),
      vi: collectLeafEntries(viDict),
    }
  } finally {
    rmSync(outDir, { recursive: true, force: true })
  }
}

function walkSourceFiles(dir, files = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const fullPath = join(dir, entry.name)
    if (entry.isDirectory()) {
      if (entry.name === 'i18n') continue
      walkSourceFiles(fullPath, files)
      continue
    }
    if (!/\.(ts|tsx)$/.test(entry.name)) continue
    if (/\.test\.(ts|tsx)$/.test(entry.name)) continue
    if (entry.name === 'schema.d.ts') continue
    files.push(fullPath)
  }
  return files
}

function isTranslatorCall(node) {
  if (!ts.isCallExpression(node)) return false
  if (ts.isIdentifier(node.expression)) {
    return node.expression.text === 't'
  }
  if (ts.isPropertyAccessExpression(node.expression)) {
    return node.expression.name.text === 't'
  }
  return false
}

function collectUsedKeys(files) {
  const used = new Set()
  const dynamicCalls = []

  for (const filePath of files) {
    const sourceText = readFileSync(filePath, 'utf8')
    const scriptKind = filePath.endsWith('.tsx') ? ts.ScriptKind.TSX : ts.ScriptKind.TS
    const sourceFile = ts.createSourceFile(
      filePath,
      sourceText,
      ts.ScriptTarget.ES2024,
      true,
      scriptKind,
    )

    const visit = (node) => {
      if (isTranslatorCall(node) && node.arguments.length > 0) {
        const firstArg = node.arguments[0]
        if (
          firstArg &&
          (ts.isStringLiteral(firstArg) || ts.isNoSubstitutionTemplateLiteral(firstArg))
        ) {
          used.add(firstArg.text)
        } else {
          const line = sourceFile.getLineAndCharacterOfPosition(node.getStart()).line + 1
          dynamicCalls.push(`${relative(webRoot, filePath)}:${line}`)
        }
      }
      ts.forEachChild(node, visit)
    }

    visit(sourceFile)
  }

  return { used, dynamicCalls }
}

const errors = []
const { en, vi } = await loadDictionaries()

for (const [key, enText] of en) {
  if (enText.trim().length === 0) {
    errors.push(`Empty English translation for "${key}"`)
  }
  const viText = vi.get(key)
  if (viText === undefined) {
    errors.push(`Missing Vietnamese translation for "${key}"`)
    continue
  }
  if (viText.trim().length === 0) {
    errors.push(`Empty Vietnamese translation for "${key}"`)
  }
  const enPlaceholders = extractPlaceholders(enText)
  const viPlaceholders = extractPlaceholders(viText)
  if (JSON.stringify(enPlaceholders) !== JSON.stringify(viPlaceholders)) {
    errors.push(
      `Placeholder mismatch for "${key}": en=[${enPlaceholders.join(', ')}] vs vi=[${viPlaceholders.join(', ')}]`,
    )
  }
}

for (const key of vi.keys()) {
  if (!en.has(key)) {
    errors.push(`Extra Vietnamese translation not present in English: "${key}"`)
  }
}

const sourceFiles = walkSourceFiles(srcRoot)
const { used, dynamicCalls } = collectUsedKeys(sourceFiles)

for (const location of dynamicCalls) {
  errors.push(`Dynamic translation key is not allowed at ${location}`)
}

for (const key of used) {
  if (!en.has(key)) {
    errors.push(`Missing translation key used in source: "${key}"`)
  }
}

for (const key of en.keys()) {
  if (!used.has(key)) {
    errors.push(`Unused translation key in dictionary: "${key}"`)
  }
}

if (errors.length > 0) {
  console.error('i18n check failed:')
  for (const error of errors) {
    console.error(`  - ${error}`)
  }
  process.exit(1)
}

console.log(`i18n check passed: ${en.size} keys verified across en and vi.`)
