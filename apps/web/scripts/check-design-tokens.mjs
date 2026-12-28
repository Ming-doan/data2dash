import { readdirSync, readFileSync } from 'node:fs'
import { dirname, join, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const webRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..')

/** The one file that may hold colour values. */
const TOKENS_FILE = 'src/styles/tokens.css'

const COLOR_NAMES =
  'aqua|black|blue|brown|crimson|cyan|fuchsia|gold|gray|green|grey|indigo|lime|magenta|maroon|navy|olive|orange|pink|purple|red|salmon|silver|teal|tomato|violet|white|yellow'
const PALETTE_NAMES =
  'amber|black|blue|cyan|emerald|fuchsia|gray|green|indigo|lime|neutral|orange|pink|purple|red|rose|sky|slate|stone|teal|violet|white|yellow|zinc'
const CLASS_START = '(?<=^|[\\s"\'`:!])'
const CLASS_END = '(?=$|[\\s"\'`!/])'

const RULES = [
  {
    message: 'Shadows are not used. Separate with a 1px border',
    pattern: new RegExp(
      `box-?shadow|drop-shadow\\(|text-shadow|${CLASS_START}(?:inset-)?(?:shadow|ring)(?:-[\\w[\\]()./-]+)?${CLASS_END}|${CLASS_START}drop-shadow(?:-[\\w[\\]()./-]+)?${CLASS_END}`,
      'i',
    ),
  },
  {
    message: 'Colour outside the tokens',
    pattern: new RegExp(
      `#(?:[0-9a-f]{8}|[0-9a-f]{6}|[0-9a-f]{3,4})\\b|\\b(?:rgba?|hsla?|hwb|oklch|oklab|lch|lab)\\(|(?:color|background|border|fill|stroke|outline)(?:-[a-z]+)*['"]?\\s*:[^;,{}]*(?<![-\\w])(?:${COLOR_NAMES})(?![-\\w])|-\\[(?:${COLOR_NAMES})\\]|${CLASS_START}(?:text|bg|border|fill|stroke|outline|from|via|to|divide)-(?:${PALETTE_NAMES})(?:-\\d+)?${CLASS_END}`,
      'i',
    ),
  },
  {
    message: 'Corner radius must be 0 to 2px (rounded-xs or rounded-sm)',
    pattern: new RegExp(
      `${CLASS_START}rounded(?:-(?:[trblse]{1,2}))?(?:-(?:md|lg|xl|2xl|3xl|4xl|full|\\[[^\\]]+\\]))?${CLASS_END}|border(?:-[a-z]+)*-radius['"]?\\s*:(?!\\s*(?:var\\(|0(?![.\\d])|[12]px))`,
    ),
  },
]

/** The broken rules of one file, as `message: path:line`. */
export function findViolations(path, content) {
  const code = content.replace(/\/\*[\s\S]*?\*\/|(?<=^|\s)\/\/.*$/gm, (comment) =>
    comment.replace(/[^\n]/g, ' '),
  )
  return code.split('\n').flatMap((line, index) =>
    RULES.filter((rule) => !(path === TOKENS_FILE && rule.message.startsWith('Colour')))
      // The tokens file removes the default shadows with `--shadow-*: initial`.
      .filter((rule) => rule.pattern.test(line.replace(/--[\w-]*shadow-\*: initial;/, '')))
      .map((rule) => `${rule.message}: ${path}:${index + 1}`),
  )
}

export function checkDesignTokens(root = webRoot) {
  const files = readdirSync(join(root, 'src'), { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile() && /(?<!\.test)\.(css|ts|tsx)$/.test(entry.name))
    .map((entry) => join(entry.parentPath, entry.name))
    // Texts are words, not styles.
    .filter((file) => !file.includes('/i18n/'))

  return [...files, join(root, 'index.html')].flatMap((file) =>
    findViolations(relative(root, file), readFileSync(file, 'utf8')),
  )
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const errors = checkDesignTokens()
  if (errors.length > 0) {
    console.error('Design token check failed:')
    for (const error of errors) console.error(`  - ${error}`)
    process.exit(1)
  }
  console.log('Design token check passed: no shadows, no colours outside the tokens.')
}
