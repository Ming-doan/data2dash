import { createSignal, onCleanup } from 'solid-js'
import {
  createSource,
  getSelectionChoices,
  getSource,
  refreshSource,
  type Source,
  updateSource,
} from '../api'
import type { Prepared } from './createTest'
import { buildSchemas, type SchemaItem } from './tablesModel'

const POLL_MS = 1_000

export type Catalog =
  | { status: 'reading' }
  | { status: 'ready'; source: Source; schemas: SchemaItem[] }
  | { status: 'failed'; errorCode: string | null }
  | { status: 'request'; error: unknown }

/**
 * The source that the flow saved, and the tables that the runner found in it. The tables of a
 * source can only be listed once it is saved.
 */
export function createSaved(projectId: string, initialId?: string) {
  const [catalog, setCatalog] = createSignal<Catalog>({ status: 'reading' })
  let saved: { id: string; settings: string; config: string } | undefined = initialId
    ? { id: initialId, settings: '', config: '' }
    : undefined
  let reading = 0

  const read = async (id: string) => {
    const mine = ++reading
    setCatalog({ status: 'reading' })
    try {
      for (;;) {
        const source = await getSource(projectId, id)
        if (mine !== reading) return
        if (source.discovery_status === 'failed') {
          setCatalog({ status: 'failed', errorCode: source.discovery_error_code ?? null })
          return
        }
        if (source.discovery_status === 'succeeded') {
          const choices = await getSelectionChoices(projectId, id)
          if (mine !== reading) return
          setCatalog({ status: 'ready', source, schemas: buildSchemas(choices) })
          return
        }
        await new Promise((resolve) => setTimeout(resolve, POLL_MS))
        if (mine !== reading) return
      }
    } catch (error) {
      if (mine === reading) setCatalog({ status: 'request', error })
    }
  }

  onCleanup(() => {
    reading += 1
  })

  return {
    catalog,
    id: () => saved?.id,
    /**
     * Creates the source, or changes the one from before a step back. Returns whether the source
     * now points at other data, so that a choice of tables no longer holds.
     */
    async save(name: string, { kind, config, envelope }: Prepared): Promise<boolean> {
      const settings = JSON.stringify([name, config, envelope?.ciphertext])
      const place = JSON.stringify(config)
      // A new name, or a password typed again, reads the same data.
      const moved = saved !== undefined && saved.config !== place
      if (!saved) {
        const source = await createSource(projectId, {
          name,
          kind,
          config,
          sealed_secret: envelope ?? null,
        })
        saved = { id: source.id, settings, config: place }
      } else if (saved.settings !== settings) {
        await updateSource(projectId, saved.id, { name, config, sealed_secret: envelope ?? null })
        await refreshSource(projectId, saved.id)
        saved = { id: saved.id, settings, config: place }
      } else {
        return false
      }
      void read(saved.id)
      return moved
    },
    /** Reads the database again after it failed, or only asks again after a lost answer. */
    async again(): Promise<void> {
      if (!saved) return
      const failed = catalog().status === 'failed'
      try {
        if (failed) await refreshSource(projectId, saved.id)
      } catch (error) {
        setCatalog({ status: 'request', error })
        return
      }
      void read(saved.id)
    },
  }
}
