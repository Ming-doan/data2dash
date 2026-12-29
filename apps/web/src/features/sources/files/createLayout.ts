import { createSignal } from 'solid-js'
import type { Preview, ReadOptions, SheetHead } from '../api'
import { createReading } from './createReading'
import { type Draft, draftOf, optionsOf, sheetDraft } from './drafts'

type Encoding = NonNullable<ReadOptions['encoding']> | null

/** What the runner found in the file, and what the user changed about it. */
export function createLayout(projectId: string) {
  const reading = createReading(projectId)
  const [preview, setPreview] = createSignal<Preview>()
  const [drafts, setDrafts] = createSignal<readonly Draft[]>([])
  const [delimiter, setDelimiter] = createSignal<string | null>(null)
  const [encoding, setEncoding] = createSignal<Encoding>(null)
  const [changed, setChanged] = createSignal(false)
  let nextId = 0
  let fileId: string | undefined

  /**
   * Reads the file. With `tables`, only those are read, and the unused ones are kept as they are.
   * Returns whether nothing is left to correct.
   */
  const read = async (options: ReadOptions, used: readonly Draft[]): Promise<boolean> => {
    if (!fileId) return false
    const unused = drafts().filter((draft) => !draft.included)
    const file = await reading.run(fileId, 'previewed', options)
    const found = file?.preview
    if (!found) return false
    const next = found.tables.map((table, index) => {
      const before = used[index]
      return draftOf(before?.id ?? nextId++, table, before)
    })
    setPreview(found)
    setDrafts(used.length > 0 ? [...next, ...unused].sort((a, b) => a.id - b.id) : next)
    setDelimiter(found.delimiter ?? null)
    setEncoding(found.encoding ?? null)
    setChanged(false)
    return found.tables.every((table) => table.columns.every((c) => c.invalid_count === 0))
  }

  const change = (next: readonly Draft[]) => {
    setDrafts(next)
    setChanged(true)
  }

  return {
    reading: reading.state,
    preview,
    drafts,
    delimiter,
    encoding,
    changed,
    options: () => optionsOf(delimiter(), encoding(), drafts()),
    /** Reads a file that was not read before, or again from the start. */
    open(id: string): Promise<boolean> {
      fileId = id
      setPreview(undefined)
      setDrafts([])
      return read({}, [])
    },
    opened: () => fileId,
    /** Another delimiter or encoding finds other tables, so they are detected again. */
    detect(nextDelimiter: string | null, nextEncoding: Encoding) {
      setDelimiter(nextDelimiter)
      setEncoding(nextEncoding)
      setDrafts([])
      return read({ delimiter: nextDelimiter, encoding: nextEncoding }, [])
    },
    /** Reads the tables as the user changed them. */
    apply(): Promise<boolean> {
      const used = drafts().filter((draft) => draft.included)
      return read(optionsOf(delimiter(), encoding(), used), used)
    },
    patch(id: number, patch: Partial<Draft>) {
      change(drafts().map((draft) => (draft.id === id ? { ...draft, ...patch } : draft)))
    },
    add(sheet: SheetHead, fallback: string) {
      change([...drafts(), sheetDraft(nextId++, sheet, fallback)])
    },
    importInto: (id: string) =>
      reading.run(id, 'ready', optionsOf(delimiter(), encoding(), drafts())),
  }
}

export type Layout = ReturnType<typeof createLayout>
