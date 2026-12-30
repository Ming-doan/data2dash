export interface PickedSheet {
  id: string
  name: string
}

interface GooglePickerDocument {
  id?: string
  name?: string
}

interface GooglePickerResponse {
  action?: string
  docs?: GooglePickerDocument[]
}

interface GooglePickerInstance {
  setVisible(visible: boolean): void
}

interface GooglePickerBuilder {
  setDeveloperKey(key: string): GooglePickerBuilder
  setOAuthToken(token: string): GooglePickerBuilder
  setOrigin(origin: string): GooglePickerBuilder
  setAppId(appId: string): GooglePickerBuilder
  addView(view: unknown): GooglePickerBuilder
  setCallback(cb: (data: GooglePickerResponse) => void): GooglePickerBuilder
  build(): GooglePickerInstance
}

interface GoogleDocsView {
  setMimeTypes(mimeTypes: string): GoogleDocsView
}

interface GooglePickerApi {
  Action: { PICKED: string; CANCEL: string }
  ViewId: { SPREADSHEETS: string }
  DocsView: new (viewId: string) => GoogleDocsView
  PickerBuilder: new () => GooglePickerBuilder
}

interface GapiGlobal {
  load(api: string, options: { callback: () => void; onerror?: () => void }): void
}

interface GoogleGlobal {
  picker?: GooglePickerApi
}

const GAPI_URL = 'https://apis.google.com/js/api.js'

let pickerReadyPromise: Promise<GooglePickerApi> | undefined

function loadPickerApi(): Promise<GooglePickerApi> {
  const win = window as unknown as { gapi?: GapiGlobal; google?: GoogleGlobal }
  if (win.google?.picker) {
    return Promise.resolve(win.google.picker)
  }
  if (pickerReadyPromise) return pickerReadyPromise

  pickerReadyPromise = new Promise<GooglePickerApi>((resolve, reject) => {
    const loadModule = () => {
      if (!win.gapi) {
        reject(new Error('Google API script did not initialize'))
        return
      }
      win.gapi.load('picker', {
        callback: () => {
          if (win.google?.picker) {
            resolve(win.google.picker)
          } else {
            reject(new Error('Google Picker failed to load'))
          }
        },
        onerror: () => reject(new Error('Google Picker module error')),
      })
    }

    if (win.gapi) {
      loadModule()
      return
    }

    const existing = document.querySelector<HTMLScriptElement>(`script[src="${GAPI_URL}"]`)
    if (existing) {
      existing.addEventListener('load', loadModule, { once: true })
      existing.addEventListener('error', () => reject(new Error('Failed to load Google API')), {
        once: true,
      })
      return
    }

    const script = document.createElement('script')
    script.src = GAPI_URL
    script.async = true
    script.defer = true
    script.addEventListener('load', loadModule, { once: true })
    script.addEventListener(
      'error',
      () => {
        pickerReadyPromise = undefined
        reject(new Error('Failed to load Google API'))
      },
      { once: true },
    )
    document.head.appendChild(script)
  }).catch((error) => {
    pickerReadyPromise = undefined
    throw error
  })

  return pickerReadyPromise
}

export async function pickGoogleSpreadsheet(params: {
  pickerKey: string
  accessToken: string
  appId?: string | null | undefined
}): Promise<PickedSheet | undefined> {
  const pickerApi = await loadPickerApi()
  return new Promise<PickedSheet | undefined>((resolve) => {
    const view = new pickerApi.DocsView(pickerApi.ViewId.SPREADSHEETS)
    view.setMimeTypes('application/vnd.google-apps.spreadsheet')

    const builder = new pickerApi.PickerBuilder()
      .setDeveloperKey(params.pickerKey)
      .setOAuthToken(params.accessToken)
      .setOrigin(window.location.origin)
      .addView(view)
      .setCallback((data) => {
        if (data.action === pickerApi.Action.PICKED) {
          const doc = data.docs?.[0]
          if (doc?.id) {
            resolve({ id: doc.id, name: doc.name ?? doc.id })
            return
          }
          resolve(undefined)
        } else if (data.action === pickerApi.Action.CANCEL) {
          resolve(undefined)
        }
      })

    if (params.appId) {
      builder.setAppId(params.appId)
    }

    builder.build().setVisible(true)
  })
}
