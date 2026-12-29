import type { Connector, Field } from '../api'

export interface FileFields {
  /** Takes the ID of an uploaded file. */
  upload: Field | undefined
  /** Takes a path in the import folder. */
  importPath: Field | undefined
  extensions: readonly string[]
}

export function fileFields(connector: Connector): FileFields {
  const importKey = connector.file_input?.import_field
  return {
    upload: connector.fields.find((field) => field.kind === 'file_path' && field.key !== importKey),
    importPath: connector.fields.find((field) => field.key === importKey),
    extensions: connector.file_input?.extensions ?? [],
  }
}

/** The fields that the user types into. */
export function typedFields(connector: Connector): Field[] {
  const pasteBox = connector.connection_url?.field
  const importKey = connector.file_input?.import_field
  return connector.fields.filter(
    (field) => field.kind !== 'file_path' && field.key !== pasteBox && field.key !== importKey,
  )
}
