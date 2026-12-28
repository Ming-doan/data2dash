import type { AppTranslator } from '../i18n/types'
import type { WsConnectionState } from './ws'

export function translateSocketState(t: AppTranslator, state: WsConnectionState): string {
  switch (state) {
    case 'connected':
      return t('shell.socket.connected')
    case 'connecting':
      return t('shell.socket.connecting')
    case 'reconnecting':
      return t('shell.socket.reconnecting')
    case 'disconnected':
      return t('shell.socket.disconnected')
  }
}
