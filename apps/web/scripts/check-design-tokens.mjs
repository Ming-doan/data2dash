import { readdirSync, readFileSync } from 'node:fs'
import { dirname, join, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const webRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..')

/** The one file that may hold colour values. */
const TOKENS_FILE = 'src/styles/tokens.css'

/** Every named colour of CSS. */
const COLOR_NAMES = `aliceblue antiquewhite aqua aquamarine azure beige bisque black blanchedalmond
blue blueviolet brown burlywood cadetblue chartreuse chocolate coral cornflowerblue cornsilk crimson
cyan darkblue darkcyan darkgoldenrod darkgray darkgreen darkgrey darkkhaki darkmagenta
darkolivegreen darkorange darkorchid darkred darksalmon darkseagreen darkslateblue darkslategray
darkslategrey darkturquoise darkviolet deeppink deepskyblue dimgray dimgrey dodgerblue firebrick
floralwhite forestgreen fuchsia gainsboro ghostwhite gold goldenrod gray green greenyellow grey
honeydew hotpink indianred indigo ivory khaki lavender lavenderblush lawngreen lemonchiffon
lightblue lightcoral lightcyan lightgoldenrodyellow lightgray lightgreen lightgrey lightpink
lightsalmon lightseagreen lightskyblue lightslategray lightslategrey lightsteelblue lightyellow lime
limegreen linen magenta maroon mediumaquamarine mediumblue mediumorchid mediumpurple mediumseagreen
mediumslateblue mediumspringgreen mediumturquoise mediumvioletred midnightblue mintcream mistyrose
moccasin navajowhite navy oldlace olive olivedrab orange orangered orchid palegoldenrod palegreen
paleturquoise palevioletred papayawhip peachpuff peru pink plum powderblue purple rebeccapurple red
rosybrown royalblue saddlebrown salmon sandybrown seagreen seashell sienna silver skyblue slateblue
slategray slategrey snow springgreen steelblue tan teal thistle tomato turquoise violet wheat white
whitesmoke yellow yellowgreen`
  .split(/\s+/)
  .join('|')
const PALETTE_NAMES =
  'amber|black|blue|cyan|emerald|fuchsia|gray|green|indigo|lime|neutral|orange|pink|purple|red|rose|sky|slate|stone|teal|violet|white|yellow|zinc'
const CLASS_START = '(?<=^|[\\s"\'`:!])'
const CLASS_END = '(?=$|[\\s"\'`!/])'
const WORD = `(?<![-\\w])(?:${COLOR_NAMES})(?![-\\w])`

/** Values a radius may have. */
const SMALL_RADIUS = /^(?:var\([^)]*\)|0(?:px)?|[12]px|\/|inherit|initial|unset)$/
const RADIUS_VALUE =
  /(?:border(?:-?[a-z]+)*-?radius|--radius(?:-[\w*]+)?)['"]?\s*[:=](?!=)\s*([^;,{}]*)/gi

const largeRadius = (line) =>
  [...line.matchAll(RADIUS_VALUE)].some(([, value]) =>
    value
      .replace(/var\([^)]*\)/g, 'var()')
      .split(/[\s'"`]+/)
      .filter((part) => part && part !== '!important')
      .some((part) => !SMALL_RADIUS.test(part)),
  )

const RULES = [
  {
    message: 'Shadows are not used. Separate with a 1px border',
    pattern: new RegExp(
      `box-?shadow|drop-shadow\\(|text-shadow|--[\\w-]*shadow|${CLASS_START}(?:inset-)?(?:shadow|ring)(?:-[\\w[\\]()./-]+)?${CLASS_END}|${CLASS_START}drop-shadow(?:-[\\w[\\]()./-]+)?${CLASS_END}`,
      'i',
    ),
  },
  {
    message: 'Colour outside the tokens',
    pattern: new RegExp(
      [
        '#(?:[0-9a-f]{8}|[0-9a-f]{6}|[0-9a-f]{3,4})\\b',
        '\\b(?:rgba?|hsla?|hwb|oklch|oklab|lch|lab|color|color-mix)\\(',
        // A style property, in CSS or in a style object.
        `(?:color|background|border|fill|stroke|outline)(?:-?[a-z]+)*['"]?\\s*:[^;,{}]*${WORD}`,
        // An SVG attribute, or a property of `element.style`.
        `\\b(?:fill|stroke|color|stop-color|flood-color|bgcolor)=\\{?\\s*['"](?:${COLOR_NAMES})['"]`,
        `\\.style\\.\\w+\\s*=\\s*['"\`][^'"\`]*${WORD}`,
        `-\\[(?:color:)?(?:${COLOR_NAMES})\\]`,
        `${CLASS_START}(?:text|bg|border|fill|stroke|outline|from|via|to|divide)-(?:${PALETTE_NAMES})(?:-\\d+)?${CLASS_END}`,
      ].join('|'),
      'i',
    ),
  },
  {
    message: 'Corner radius must be 0 to 2px (rounded-xs or rounded-sm)',
    test: (line) =>
      new RegExp(
        `${CLASS_START}rounded(?:-(?:[trblse]{1,2}))?(?:-(?:md|lg|xl|2xl|3xl|4xl|full|\\[[^\\]]+\\]))?${CLASS_END}`,
      ).test(line) || largeRadius(line),
  },
  {
    message: 'A label is not empty, because it is the accessible name',
    pattern: /\blabel=(?:""|''|\{\s*(?:""|''|``)\s*\})/,
  },
]

/** Blanks the comments. A `//` inside a string is not one. */
const withoutComments = (content) =>
  content.replace(
    /("(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|`(?:\\.|[^`\\])*`)|\/\*[\s\S]*?\*\/|(?<=^|\s)\/\/.*$/gm,
    (match, text) => text ?? match.replace(/[^\n]/g, ' '),
  )

/** The broken rules of one file, as `message: path:line`. */
export function findViolations(path, content) {
  return withoutComments(content)
    .split('\n')
    .flatMap((line, index) => {
      // The tokens file removes the defaults with `--shadow-*: initial` and the like.
      const code = line.replace(/--[\w-]*-\*: initial;/, '')
      return RULES.filter((rule) => !(path === TOKENS_FILE && rule.message.startsWith('Colour')))
        .filter((rule) => (rule.test ? rule.test(code) : rule.pattern.test(code)))
        .map((rule) => `${rule.message}: ${path}:${index + 1}`)
    })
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
