import { describe, expect, it } from 'vitest'
import script from '../../../../../crates/server/src/features/runners/install/data2dash.sh?raw'

const sources = import.meta.glob<string>('./!(*.test).tsx', {
  query: '?raw',
  import: 'default',
  eager: true,
})

describe('the commands that the app shows', () => {
  it('are commands of `data2dash`, as its help lists them', () => {
    const help = script.split("cat <<'EOF'\nUsage: data2dash")[1] ?? ''
    const shown = new Set(
      Object.values(sources)
        .flatMap((source) => [...source.matchAll(/['"]data2dash ([^'"]+)['"]/g)])
        .map((match) => match[1] as string),
    )

    expect([...shown].sort()).toEqual([
      'login',
      'logs',
      'start',
      'status',
      'stop',
      'stop --prune',
      'update',
    ])
    for (const command of shown) {
      expect(help).toMatch(new RegExp(`^  ${command}[ \\n]`, 'm'))
    }
  })
})
