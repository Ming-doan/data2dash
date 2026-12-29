import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import ts from 'typescript'

const webRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const repoRoot = resolve(webRoot, '../..')
const srcRoot = join(webRoot, 'src')
const serverSrcRoot = join(repoRoot, 'crates/server/src')
// The keys of the forms of the connectors. A test of the runner keeps the list complete.
const connectorKeyList = join(srcRoot, 'features/sources/i18n/connector-keys.json')
const runnerSrcRoots = ['crates/runner/src', 'crates/worker/src'].map((dir) => join(repoRoot, dir))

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

function walkFiles(dir, predicate, files = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const fullPath = join(dir, entry.name)
    if (entry.isDirectory()) {
      if (entry.name === 'i18n') continue
      walkFiles(fullPath, predicate, files)
      continue
    }
    if (predicate(entry.name)) {
      files.push(fullPath)
    }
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

function collectSourceUsage(files) {
  const used = new Set()
  const dynamicCalls = []
  const hardcodedJsx = []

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

      if (ts.isJsxText(node) && !node.containsOnlyTriviaWhiteSpaces) {
        const trimmed = node.text.trim()
        if (/[\p{L}\p{N}]/u.test(trimmed)) {
          const line = sourceFile.getLineAndCharacterOfPosition(node.getStart()).line + 1
          hardcodedJsx.push(`${relative(webRoot, filePath)}:${line} (${trimmed})`)
        }
      }

      ts.forEachChild(node, visit)
    }

    visit(sourceFile)
  }

  return { used, dynamicCalls, hardcodedJsx }
}

export function extractApiErrorCodesFromRust(content) {
  const codes = []
  const apiErrorRe = /ApiError::new\(\s*(?:[^,()]|\([^)]*\))+,\s*"([a-z0-9_]+)"\s*,?\s*\)/g
  for (const match of content.matchAll(apiErrorRe)) {
    if (match[1]) codes.push(match[1])
  }
  return codes
}

export function collectServerErrorCodes(dir = serverSrcRoot) {
  const rustFiles = walkFiles(dir, (name) => name.endsWith('.rs'))
  const codes = new Set([
    'not_found',
    'method_not_allowed',
    'payload_too_large',
    'invalid_request',
    'internal_error',
  ])
  for (const filePath of rustFiles) {
    const content = readFileSync(filePath, 'utf8')
    for (const code of extractApiErrorCodesFromRust(content)) {
      codes.add(code)
    }
  }
  return codes
}

/** Text keys that the runner or the worker write out, such as warnings and hints of errors. */
export function extractConnectorKeys(content) {
  return [...content.matchAll(/"((?:connectors|warnings)\.[a-z0-9_.]+)"/g)].map((match) => match[1])
}

function collectConnectorKeys() {
  const keys = new Set(JSON.parse(readFileSync(connectorKeyList, 'utf8')))
  for (const dir of runnerSrcRoots) {
    // The connector in memory is only for tests.
    for (const filePath of walkFiles(dir, (name) => name.endsWith('.rs') && name !== 'memory.rs')) {
      for (const key of extractConnectorKeys(readFileSync(filePath, 'utf8'))) keys.add(key)
    }
  }
  // Every warning also says what to do.
  for (const key of [...keys]) {
    if (/(^|\.)warnings\./.test(key)) keys.add(`${key}_action`)
  }
  return keys
}

async function main() {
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

  const sourceFiles = walkFiles(
    srcRoot,
    (name) => /\.(ts|tsx)$/.test(name) && !/\.test\.(ts|tsx)$/.test(name) && name !== 'schema.d.ts',
  )
  const { used, dynamicCalls, hardcodedJsx } = collectSourceUsage(sourceFiles)

  // These are looked up by the key that the runner names.
  for (const key of collectConnectorKeys()) {
    used.add(key)
  }

  for (const location of dynamicCalls) {
    errors.push(`Dynamic translation key is not allowed at ${location}`)
  }

  for (const location of hardcodedJsx) {
    errors.push(`Hardcoded JSX text is not allowed at ${location}`)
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

  for (const code of collectServerErrorCodes()) {
    const key = `errors.${code}`
    if (!en.has(key)) {
      errors.push(`Missing translation for server error code "${code}" (${key})`)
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
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await main()
}
